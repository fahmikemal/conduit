//! Management (feature `management`, enabled by `admin.management`): local accounts,
//! sessions and API tokens, roles, configuration revisions with a change coordinator, and an
//! audit log, all stored in SQLite. See docs/design/management-foundation.md.
//!
//! The proxy never waits on anything here: management runs on the admin service and on
//! blocking worker threads, and a database outage only makes management answer 503.

pub mod api;
pub mod auth;
pub mod cli;
pub mod coordinator;
pub mod crypto;
pub mod fsutil;
pub mod oidc;
pub mod patch;
pub mod redact;
pub mod schema;
pub mod store;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use log::{error, info, warn};
use pingora::server::ShutdownWatch;
use pingora::services::background::BackgroundService;

use crate::config::ManagementSection;
use crate::reload::ReloadCore;
use coordinator::{Coordinator, Refusal, Target};
use store::Store;

pub struct Management {
    pub settings: ManagementSection,
    /// The admin listener speaks TLS (session cookies get `Secure` and the `__Host-` name).
    pub tls: bool,
    pub auth: auth::Auth,
    /// Sign-in through an OpenID Connect provider, when configured.
    pub oidc: Option<Arc<oidc::Oidc>>,
    core: Arc<ReloadCore>,
    coordinator: OnceLock<Arc<Coordinator>>,
    open_error: Mutex<Option<String>>,
}

impl Management {
    pub fn new(settings: ManagementSection, tls: bool, core: Arc<ReloadCore>) -> Arc<Management> {
        Arc::new(Management {
            oidc: settings.oidc.clone().map(|o| Arc::new(oidc::Oidc::new(o))),
            settings,
            tls,
            auth: auth::Auth::default(),
            core,
            coordinator: OnceLock::new(),
            open_error: Mutex::new(None),
        })
    }

    pub fn core(&self) -> &Arc<ReloadCore> {
        &self.core
    }

    /// The coordinator once the database is open; management answers 503 before.
    pub fn ready(&self) -> Result<&Arc<Coordinator>, Refusal> {
        self.coordinator.get().ok_or_else(|| {
            let why = self.open_error.lock().unwrap().clone();
            Refusal::unavailable(match why {
                Some(e) => format!("management storage unavailable: {e}"),
                None => "management is starting".to_string(),
            })
        })
    }

    /// Open the database, finish interrupted operations and start recording direct edits.
    /// Runs after Pingora has forked, so no SQLite handle crosses a fork.
    fn open(&self) -> Result<(), String> {
        let shared = self.core.shared();
        let database = PathBuf::from(&self.settings.database);
        let store = Store::open(&database)?;
        let coordinator = Arc::new(Coordinator {
            db: Arc::new(Mutex::new(store)),
            config_path: shared.config_path.clone(),
            database,
            ownership: self.settings.config_ownership,
            target: Target::Running(self.core.clone()),
            drift: Mutex::new(None),
        });
        {
            // Writer lock first, then the reload gate (the order every writer uses): no
            // change or reload can publish between reading the running text and starting
            // to observe loads.
            let _lock = coordinator.write_lock(Duration::from_secs(60))?;
            let _gate = self.core.lock();
            let text = self
                .core
                .active_text()
                .ok_or("the running configuration text is unknown")?;
            coordinator.reconcile(&text)?;
            self.core.set_observer(coordinator.clone());
        }
        let _ = self.coordinator.set(coordinator);
        Ok(())
    }

    fn prune(&self) {
        let Some(c) = self.coordinator.get() else {
            return;
        };
        let before = store::now() - self.settings.audit_retention.0.as_secs() as i64;
        let mut db =
            c.db.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        match db.prune(before, self.settings.revision_retention) {
            Ok(p) if p != store::Pruned::default() => info!(
                "management retention: {} audit records, {} sessions, {} revision contents removed",
                p.audit, p.sessions, p.revision_contents
            ),
            Ok(_) => {}
            Err(e) => warn!("management retention failed: {e}"),
        }
    }
}

/// Opens the database (retrying while it is unavailable) and applies retention hourly.
pub struct Service {
    pub management: Arc<Management>,
}

#[async_trait]
impl BackgroundService for Service {
    async fn start(&self, mut shutdown: ShutdownWatch) {
        let m = self.management.clone();
        // The console's traffic summary samples counters the proxy keeps anyway.
        if m.settings.console {
            tokio::spawn(crate::summary::run(shutdown.clone()));
        }
        let mut delay = Duration::from_secs(1);
        loop {
            let m2 = m.clone();
            let r = tokio::task::spawn_blocking(move || m2.open())
                .await
                .unwrap_or_else(|e| Err(format!("management start panicked: {e}")));
            match r {
                Ok(()) => {
                    *m.open_error.lock().unwrap() = None;
                    info!("management ready ({})", m.settings.database);
                    break;
                }
                Err(e) => {
                    error!(
                        "management unavailable, retrying in {}s: {e}",
                        delay.as_secs()
                    );
                    *m.open_error.lock().unwrap() = Some(e);
                }
            }
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = tokio::time::sleep(delay) => {}
            }
            delay = (delay * 2).min(Duration::from_secs(60));
        }
        let mut tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = tick.tick() => {
                    let m2 = m.clone();
                    let _ = tokio::task::spawn_blocking(move || m2.prune()).await;
                }
            }
        }
    }
}
