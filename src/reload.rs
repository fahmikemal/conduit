//! Background service: starts the access log writer, then rebuilds the runtime on SIGHUP or
//! when the config, a certificate or a served file changes on disk (e.g. a certbot renewal).
//! A bad config is reported and the running one is kept. Upstream pools whose definition did
//! not change are carried over, so health and ejection state survive the reload.
//!
//! Every load and publication goes through [ReloadCore], whose gate serializes the watcher,
//! SIGHUP, ACME and the management API: two configurations are never compiled against the
//! same running one at once, and the last publication is always the last decision.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use log::{error, info, warn};
use pingora::server::ShutdownWatch;
use pingora::services::background::BackgroundService;
use tokio::signal::unix::{SignalKind, signal};

use crate::config::{self, Config};
use crate::metrics;
use crate::proxy::{ReloadStatus, Shared};
use crate::runtime::{self, Built, Runtime};

type Stamp = Option<(SystemTime, u64, u64)>;

fn stamp(path: &PathBuf) -> Stamp {
    // metadata() follows symlinks, so a certbot renewal (new symlink target) shows up.
    std::fs::metadata(path).ok().map(|m| {
        (
            m.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            m.ino(),
            m.len(),
        )
    })
}

fn snapshot(paths: &[PathBuf]) -> Vec<(PathBuf, Stamp)> {
    paths.iter().map(|p| (p.clone(), stamp(p))).collect()
}

pub fn sha256(text: &str) -> [u8; 32] {
    openssl::sha::sha256(text.as_bytes())
}

/// Told about configuration loads from disk, so management can record them as revisions
/// and, with exclusive ownership, refuse direct edits.
pub trait ConfigObserver: Send + Sync {
    /// The file on disk differs from the running configuration. `Err` keeps the running
    /// configuration (the reason is reported like a failed reload).
    fn external_candidate(&self, sha: &[u8; 32]) -> Result<(), String>;
    /// A configuration from disk is now running.
    fn loaded(&self, sha: &[u8; 32], text: &str, why: &str);
    /// A configuration from disk could not be loaded; the running one stays.
    fn load_failed(&self, sha: Option<&[u8; 32]>, error: &str, why: &str);
}

/// What a successful publication changed.
#[derive(Debug, Default, Clone)]
pub struct Applied {
    pub warnings: Vec<String>,
    /// Settings that differ from the running process and apply only after a restart.
    pub pending_restart: Vec<String>,
}

pub struct ReloadCore {
    shared: Arc<Shared>,
    stamps: Mutex<Vec<(PathBuf, Stamp)>>,
    gate: Mutex<()>,
    /// The text of the running configuration. With exclusive ownership a refused direct
    /// edit leaves the file different from it, and certificate rotations rebuild from this.
    active_text: Mutex<Option<String>>,
    observer: OnceLock<Arc<dyn ConfigObserver>>,
}

/// The gate held: a candidate checked under it is compiled against the runtime that is
/// still running when it is published.
pub struct Gate<'a> {
    core: &'a ReloadCore,
    _guard: MutexGuard<'a, ()>,
}

impl ReloadCore {
    pub fn new(shared: Arc<Shared>, startup_text: Option<String>) -> Arc<ReloadCore> {
        let stamps = snapshot(&shared.runtime.load().watched);
        Arc::new(ReloadCore {
            shared,
            stamps: Mutex::new(stamps),
            gate: Mutex::new(()),
            active_text: Mutex::new(startup_text),
            observer: OnceLock::new(),
        })
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    pub fn set_observer(&self, observer: Arc<dyn ConfigObserver>) {
        let _ = self.observer.set(observer);
    }

    pub fn active_text(&self) -> Option<String> {
        self.active_text.lock().unwrap().clone()
    }

    pub fn lock(&self) -> Gate<'_> {
        Gate {
            core: self,
            _guard: self
                .gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        }
    }

    fn changed(&self) -> bool {
        self.stamps
            .lock()
            .unwrap()
            .iter()
            .any(|(path, old)| stamp(path) != *old)
    }

    /// Load the configuration file again (SIGHUP, a changed file, a new ACME certificate).
    pub fn reload(&self, why: &str) {
        self.lock().reload_from_disk(why);
    }
}

/// Settings that `runtime::build` does not apply: they need a restart or graceful upgrade.
pub fn pending_restart(cfg: &Config, shared: &Shared, current: &Runtime) -> Vec<String> {
    let mut out = Vec::new();
    if cfg.server != shared.server {
        out.push("server".to_string());
    }
    if cfg.listen != shared.listen {
        out.push("listen".to_string());
    }
    if cfg.admin != shared.admin {
        out.push("admin".to_string());
    }
    if cfg.access_log != shared.access_log_settings {
        out.push("access_log".to_string());
    }
    if cfg.cache.lock_timeout != current.cache.lock_timeout {
        out.push("cache.lock_timeout".to_string());
    }
    if crate::streams::listeners(&cfg.streams) != shared.stream_listeners {
        out.push("streams (ids, protocols, listen)".to_string());
    }
    out
}

impl Gate<'_> {
    pub fn current(&self) -> Arc<Runtime> {
        self.core.shared.runtime.load_full()
    }

    /// Parse and compile a candidate against the running runtime without publishing it.
    pub fn compile(&self, text: &str) -> Result<(Config, Built), String> {
        let cfg = config::parse(text)?;
        config::check_admin(&cfg.admin)?;
        let current = self.current();
        let mut built = runtime::build(
            &cfg,
            Some(self.core.shared.config_path.clone()),
            Some(&current),
        )?;
        built.runtime.config_sha256 = sha256(text);
        Ok((cfg, built))
    }

    /// Publish a configuration whose text the caller has just written to the config file.
    /// The file's new stamp is recorded so the watcher does not load it a second time.
    pub fn publish_written(&self, cfg: &Config, built: Built, text: &str, why: &str) -> Applied {
        let current = self.current();
        let paths = built.runtime.watched.clone();
        let applied = Applied {
            warnings: built.warnings.clone(),
            pending_restart: pending_restart(cfg, &self.core.shared, &current),
        };
        self.publish(built, &current, text, why);
        *self.core.stamps.lock().unwrap() = snapshot(&paths);
        applied
    }

    fn publish(&self, built: Built, current: &Runtime, text: &str, why: &str) {
        let shared = &self.core.shared;
        for w in &built.warnings {
            warn!("{w}");
        }
        for gone in current
            .sites
            .iter()
            .filter(|old| !built.runtime.sites.iter().any(|s| s.id == old.id))
        {
            metrics::forget_site(&gone.id);
        }
        crate::cache::apply(&built.runtime.cache);
        let caching: Vec<&str> = built
            .runtime
            .sites
            .iter()
            .filter(|s| s.cache.is_some())
            .map(|s| &*s.id)
            .collect();
        let dropped = crate::cache::retain_sites(&caching);
        if dropped > 0 {
            info!("dropped {dropped} cached responses of sites that no longer cache");
        }
        let hosts = built.runtime.router.len();
        let pools = built.runtime.pools.len();
        let kept = built
            .runtime
            .pools
            .iter()
            .filter(|(name, p)| current.pools.get(*name).is_some_and(|o| Arc::ptr_eq(o, p)))
            .count();
        shared.certs.store(Arc::new(built.certs));
        pingora::protocols::http::set_server_header(built.runtime.server_header.clone());
        for swap in built.tls_swaps {
            swap.apply();
        }
        shared.runtime.store(Arc::new(built.runtime));
        *self.core.active_text.lock().unwrap() = Some(text.to_string());
        record(shared, None);
        shared.acme_wake.notify_one();
        info!(
            "reloaded after {why}: {hosts} host names, {pools} upstream pools ({kept} kept their state)"
        );
    }

    fn reload_from_disk(&self, why: &str) {
        let core = self.core;
        let path = &core.shared.config_path;
        // Stamps from before anything is read. A file replaced while the load reads it (a
        // renewal swapping the key right after the certificate) then still differs from
        // what is recorded, and the next tick loads it again. Stamping after the load
        // would record the new file next to the old content and never look at it again.
        let before: HashMap<PathBuf, Stamp> = {
            let mut paths: Vec<PathBuf> = core
                .stamps
                .lock()
                .unwrap()
                .iter()
                .map(|(p, _)| p.clone())
                .collect();
            if !paths.contains(path) {
                paths.push(path.clone());
            }
            snapshot(&paths).into_iter().collect()
        };
        // Files the new configuration adds are stamped now; they were not watched before.
        let recorded = |paths: &[PathBuf]| -> Vec<(PathBuf, Stamp)> {
            paths
                .iter()
                .map(|p| {
                    (
                        p.clone(),
                        before.get(p).copied().unwrap_or_else(|| stamp(p)),
                    )
                })
                .collect()
        };
        let observer = core.observer.get();
        let current = self.current();
        let mut file_sha = None;
        let result = config::load_text(path).and_then(|(cfg, text)| {
            let sha = sha256(&text);
            file_sha = Some(sha);
            // The text that is compiled: the file, unless the observer refuses a direct edit
            // and the running configuration is rebuilt instead (certificates still rotate).
            let (cfg, text, refused) = match observer {
                Some(o) if sha != current.config_sha256 => match o.external_candidate(&sha) {
                    Ok(()) => (cfg, text, None),
                    Err(reason) => match core.active_text() {
                        Some(active) => (config::parse(&active)?, active, Some(reason)),
                        None => return Err(reason),
                    },
                },
                _ => (cfg, text, None),
            };
            let s = &core.shared;
            if !pending_restart(&cfg, s, &current).is_empty() {
                warn!(
                    "server, listen, admin, access_log, cache.lock_timeout or a stream's \
                     listeners changed; that part applies after a restart or graceful upgrade"
                );
            }
            let mut built = runtime::build(&cfg, Some(path.clone()), Some(&current))?;
            built.runtime.config_sha256 = sha256(&text);
            Ok((built, text, refused))
        });
        match result {
            Ok((built, text, refused)) => {
                let paths = built.runtime.watched.clone();
                let sha = built.runtime.config_sha256;
                self.publish(built, &current, &text, why);
                *core.stamps.lock().unwrap() = recorded(&paths);
                if let Some(o) = observer {
                    match &refused {
                        None => o.loaded(&sha, &text, why),
                        Some(reason) => {
                            o.load_failed(file_sha.as_ref(), reason, why);
                            warn!("{reason}; kept the running configuration");
                            crate::notify::emit(crate::notify::Event::ReloadFailed {
                                error: reason.clone(),
                            });
                            record(&core.shared, Some(reason.clone()));
                        }
                    }
                }
            }
            Err(e) => {
                // Remember the files as they were read so the same broken state is not
                // retried every tick, while a fix written meanwhile still triggers a reload.
                let paths: Vec<PathBuf> = before.keys().cloned().collect();
                *core.stamps.lock().unwrap() = recorded(&paths);
                error!("reload after {why} failed, keeping the running config: {e}");
                crate::notify::emit(crate::notify::Event::ReloadFailed {
                    error: format!("reload after {why} failed: {e}"),
                });
                if let Some(o) = observer {
                    o.load_failed(file_sha.as_ref(), &e, why);
                }
                record(&core.shared, Some(e));
            }
        }
    }
}

/// Note the outcome of a configuration load for `/status` and the metrics.
pub fn record(shared: &Shared, error: Option<String>) {
    let now = SystemTime::now();
    let ok = error.is_none();
    metrics::RELOADS
        .with_label_values(&[if ok { "success" } else { "failure" }])
        .inc();
    if ok {
        metrics::LAST_RELOAD.set(
            now.duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64),
        );
    }
    *shared.last_reload.lock().unwrap() = ReloadStatus { at: now, ok, error };
}

pub struct Reloader {
    core: Arc<ReloadCore>,
    interval: Duration,
}

impl Reloader {
    pub fn new(core: Arc<ReloadCore>, interval: Duration) -> Reloader {
        Reloader { core, interval }
    }
}

#[async_trait]
impl BackgroundService for Reloader {
    async fn start(&self, mut shutdown: ShutdownWatch) {
        let shared = self.core.shared.clone();
        shared.access_log.start();
        let mut hup = match signal(SignalKind::hangup()) {
            Ok(s) => Some(s),
            Err(e) => {
                error!("cannot listen for SIGHUP: {e}");
                None
            }
        };
        let mut tick = tokio::time::interval(self.interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        loop {
            // Loads compile certificates and pools: run them off this runtime's thread so a
            // management apply waiting on the gate does not stall the signal handling.
            let reload = |why: &'static str| {
                let core = self.core.clone();
                async move {
                    let _ = tokio::task::spawn_blocking(move || core.reload(why)).await;
                }
            };
            tokio::select! {
                _ = shutdown.changed() => {
                    shared.access_log.flush(Duration::from_secs(2));
                    return;
                }
                Some(()) = async {
                    match hup.as_mut() {
                        Some(h) => h.recv().await,
                        None => std::future::pending().await,
                    }
                } => reload("SIGHUP").await,
                _ = shared.reload_now.notified() => reload("a new ACME certificate").await,
                _ = tick.tick() => {
                    if self.core.changed() {
                        reload("a file change").await;
                    }
                }
            }
        }
    }
}
