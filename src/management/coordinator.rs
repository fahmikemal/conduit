//! The change coordinator: every configuration change made through management (API or
//! CLI) is checked against the revision it was based on, applied once per idempotency key,
//! journalled through explicit states and written durably. Direct file edits are recorded
//! as external revisions (shared ownership) or kept out (exclusive ownership).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use log::{info, warn};
use serde::Serialize;
use serde_json::json;

use super::crypto::{hex, sha256_hex};
use super::fsutil::{WriteLock, lock_path, replace_file};
use super::redact;
use super::store::{
    self, Actor, Audit, NewOperation, OpState, OpUpdate, Operation, Revision, Store,
};
use crate::config::{self, ConfigOwnership};
use crate::reload::{self, ConfigObserver, ReloadCore};
use crate::runtime;

/// Longest a writer waits for another one to finish.
const LOCK_WAIT: Duration = Duration::from_secs(10);
/// Largest configuration document accepted.
pub const MAX_DOCUMENT: usize = 1 << 20;

/// A refusal with an HTTP-like status, a stable code and a message for operators.
#[derive(Debug, Clone, Serialize)]
pub struct Refusal {
    #[serde(skip)]
    pub status: u16,
    pub code: &'static str,
    pub message: String,
    /// Extra structured data (conflicts carry the latest revision and a diff).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<serde_json::Value>,
}

impl Refusal {
    pub fn new(status: u16, code: &'static str, message: impl Into<String>) -> Refusal {
        Refusal {
            status,
            code,
            message: message.into(),
            detail: None,
        }
    }

    pub fn with(mut self, detail: serde_json::Value) -> Refusal {
        self.detail = Some(detail);
        self
    }

    pub fn unavailable(e: impl Into<String>) -> Refusal {
        Refusal::new(503, "unavailable", e)
    }
}

impl From<String> for Refusal {
    fn from(e: String) -> Refusal {
        Refusal::unavailable(e)
    }
}

/// Where a change is applied.
pub enum Target {
    /// Inside the running conduit: compiled against its runtime and published at once.
    Running(Arc<ReloadCore>),
    /// From the CLI: written, then the running process (if any) is told to load it.
    Offline { pid_file: Option<PathBuf> },
}

pub struct Coordinator {
    pub db: Arc<Mutex<Store>>,
    pub config_path: PathBuf,
    pub database: PathBuf,
    pub ownership: ConfigOwnership,
    pub target: Target,
    /// The last direct edit that was not applied (exclusive ownership or invalid YAML).
    pub drift: Mutex<Option<Drift>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Drift {
    pub sha256: Option<String>,
    pub error: String,
    pub at: i64,
}

pub struct ChangeRequest<'a> {
    pub actor: &'a Actor,
    pub client_ip: &'a str,
    pub idempotency_key: &'a str,
    pub base_revision: i64,
    /// The full YAML; it may keep `<redacted:N>` placeholders of the base revision.
    pub document: &'a str,
    /// `apply` or `rollback`.
    pub kind: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ChangeResult {
    pub operation: Operation,
    /// The operation was found by its idempotency key and not run again.
    pub replayed: bool,
}

#[derive(Debug, Serialize)]
pub struct Validation {
    pub base_revision: i64,
    pub candidate_sha256: String,
    pub changed: bool,
    pub diff: String,
    pub secrets_changed: bool,
    pub warnings: Vec<String>,
    pub pending_restart: Vec<String>,
}

/// Crash-recovery tests stop the process at a journal transition (debug builds only).
fn failpoint(name: &str) {
    #[cfg(debug_assertions)]
    if std::env::var("CONDUIT_FAILPOINT").is_ok_and(|v| v == name) {
        eprintln!("failpoint {name}: aborting");
        std::process::abort();
    }
    #[cfg(not(debug_assertions))]
    let _ = name;
}

pub fn valid_idempotency_key(key: &str) -> Result<(), Refusal> {
    if key.is_empty() || key.len() > 128 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Refusal::new(
            400,
            "bad_idempotency_key",
            "Idempotency-Key must be 1 to 128 visible ASCII characters",
        ));
    }
    Ok(())
}

/// A unified diff of the redacted texts, and whether any secret value differs.
pub fn diff(old: &str, new: &str, old_label: &str, new_label: &str) -> (String, bool) {
    let redacted = |t: &str| redact::redact(t).map(|(r, _)| r).unwrap_or_default();
    let (a, b) = (redacted(old), redacted(new));
    let text = similar::TextDiff::from_lines(&a, &b)
        .unified_diff()
        .context_radius(3)
        .header(old_label, new_label)
        .to_string();
    let values = |t: &str| -> Vec<String> {
        redact::find_secrets(t)
            .map(|s| s.into_iter().map(|s| s.value).collect())
            .unwrap_or_default()
    };
    (text, values(old) != values(new))
}

fn file_text(path: &Path) -> Result<String, Refusal> {
    std::fs::read_to_string(path)
        .map_err(|e| Refusal::unavailable(format!("cannot read {}: {e}", path.display())))
}

impl Coordinator {
    fn db(&self) -> std::sync::MutexGuard<'_, Store> {
        self.db
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The cross-process writer lock, taken before the reload gate (always in this order).
    pub fn write_lock(&self, wait: Duration) -> Result<WriteLock, String> {
        WriteLock::acquire(&lock_path(&self.database), wait)
    }

    fn lock(&self) -> Result<WriteLock, Refusal> {
        WriteLock::acquire(&lock_path(&self.database), LOCK_WAIT)
            .map_err(|e| Refusal::new(409, "busy", e))
    }

    fn audit(&self, a: &Audit) {
        if let Err(e) = self.db().audit(a) {
            warn!("audit record not written: {e}");
        }
    }

    /// The newest revision, which every change must be based on.
    pub fn latest(&self) -> Result<Revision, Refusal> {
        self.db()
            .latest_revision()?
            .ok_or_else(|| Refusal::unavailable("no configuration revision recorded yet"))
    }

    /// Check a candidate without writing anything.
    pub fn validate(&self, base_revision: i64, document: &str) -> Result<Validation, Refusal> {
        let latest = self.latest()?;
        let text = self.candidate_text(&latest, base_revision, document)?;
        let (cfg, built) = self.compile(&text)?;
        let base = latest.content.as_deref().unwrap_or_default();
        let (diff, secrets_changed) =
            diff(base, &text, &format!("revision {}", latest.id), "candidate");
        Ok(Validation {
            base_revision: latest.id,
            candidate_sha256: sha256_hex(text.as_bytes()),
            changed: text != base,
            diff,
            secrets_changed,
            warnings: built.warnings,
            pending_restart: self.pending_restart(&cfg),
        })
    }

    fn pending_restart(&self, cfg: &config::Config) -> Vec<String> {
        match &self.target {
            Target::Running(core) => {
                reload::pending_restart(cfg, core.shared(), &core.shared().runtime.load())
            }
            Target::Offline { .. } => Vec::new(),
        }
    }

    /// The candidate's full text: base revision checked, placeholders restored.
    fn candidate_text(
        &self,
        latest: &Revision,
        base_revision: i64,
        document: &str,
    ) -> Result<String, Refusal> {
        if document.len() > MAX_DOCUMENT {
            return Err(Refusal::new(
                413,
                "too_large",
                "configuration document over 1 MiB",
            ));
        }
        if base_revision != latest.id {
            return Err(self.conflict(latest, document, base_revision));
        }
        let base = latest.content.as_deref().ok_or_else(|| {
            Refusal::unavailable("the latest revision has no stored configuration")
        })?;
        redact::restore(document, base).map_err(|e| Refusal::new(422, "invalid_placeholder", e))
    }

    fn conflict(&self, latest: &Revision, document: &str, base: i64) -> Refusal {
        let latest_text = latest.content.as_deref().unwrap_or_default();
        let candidate = redact::restore(document, latest_text).unwrap_or_else(|_| document.into());
        let (d, _) = diff(
            latest_text,
            &candidate,
            &format!("revision {} (latest)", latest.id),
            "your candidate",
        );
        Refusal::new(
            409,
            "conflict",
            format!(
                "the configuration changed since revision {base}: revision {} is the latest; \
                 review it and submit again based on it",
                latest.id
            ),
        )
        .with(json!({
            "latest_revision": latest.id,
            "latest_sha256": latest.sha256,
            "diff_from_latest": d,
        }))
    }

    fn compile(&self, text: &str) -> Result<(config::Config, runtime::Built), Refusal> {
        let invalid = |e: String| Refusal::new(422, "invalid_configuration", e);
        match &self.target {
            Target::Running(core) => core.lock().compile(text).map_err(invalid),
            Target::Offline { .. } => {
                let cfg = config::parse(text).map_err(invalid)?;
                config::check_admin(&cfg.admin).map_err(invalid)?;
                let built =
                    runtime::build(&cfg, Some(self.config_path.clone()), None).map_err(invalid)?;
                Ok((cfg, built))
            }
        }
    }

    /// Apply or roll back. Safe to retry with the same idempotency key.
    pub fn change(&self, req: &ChangeRequest) -> Result<ChangeResult, Refusal> {
        valid_idempotency_key(req.idempotency_key)?;
        let request_sha =
            sha256_hex(format!("{}\n{}\n{}", req.kind, req.base_revision, req.document).as_bytes());
        if let Some(op) = self.replay(req, &request_sha)? {
            return Ok(op);
        }
        let _lock = self.lock()?;
        // Checked again under the lock: a retry may have been in flight.
        if let Some(op) = self.replay(req, &request_sha)? {
            return Ok(op);
        }
        let gate = match &self.target {
            Target::Running(core) => Some(core.lock()),
            Target::Offline { .. } => None,
        };
        let latest = self.latest()?;
        let refuse = |r: Refusal| {
            self.audit(&Audit {
                actor: req.actor,
                action: if req.kind == "rollback" {
                    "config.rollback"
                } else {
                    "config.apply"
                },
                target: &format!("revision:{}", req.base_revision),
                outcome: if r.status == 409 { "denied" } else { "failed" },
                client_ip: req.client_ip,
                detail: json!({ "code": r.code, "message": r.message }),
            });
            r
        };
        let text = self
            .candidate_text(&latest, req.base_revision, req.document)
            .map_err(refuse)?;
        // The file must still hold the latest revision: an edit made behind management's
        // back is not overwritten.
        let on_disk = file_text(&self.config_path).map_err(refuse)?;
        let disk_sha = sha256_hex(on_disk.as_bytes());
        if disk_sha != latest.sha256 {
            return Err(refuse(
                Refusal::new(
                    409,
                    "file_changed",
                    format!(
                        "{} was changed outside management since revision {}; it is recorded \
                     as a new revision once loaded (or imported with `conduit manage config \
                     apply`). Review it and submit again",
                        self.config_path.display(),
                        latest.id
                    ),
                )
                .with(json!({ "latest_revision": latest.id, "file_sha256": disk_sha })),
            ));
        }
        let candidate_sha = sha256_hex(text.as_bytes());
        let (cfg, built) = match &gate {
            Some(g) => g
                .compile(&text)
                .map_err(|e| Refusal::new(422, "invalid_configuration", e)),
            None => self.compile(&text),
        }
        .map_err(refuse)?;
        let op_id = self.db().write(|tx| {
            store::insert_operation(
                tx,
                &NewOperation {
                    actor: req.actor,
                    idempotency_key: req.idempotency_key,
                    request_sha256: &request_sha,
                    kind: req.kind,
                    base_revision: latest.id,
                    candidate_sha256: &candidate_sha,
                },
            )
        })?;
        let action = if req.kind == "rollback" {
            "config.rollback"
        } else {
            "config.apply"
        };
        let fail = |error: String| -> Refusal {
            let _ = self.db().write(|tx| {
                store::update_operation(
                    tx,
                    op_id,
                    &OpUpdate {
                        state: OpState::Failed,
                        result_revision: None,
                        error: Some(&error),
                        warnings: &[],
                        pending_restart: &[],
                    },
                )?;
                store::audit_tx(
                    tx,
                    &Audit {
                        actor: req.actor,
                        action,
                        target: &format!("operation:{op_id}"),
                        outcome: "failed",
                        client_ip: req.client_ip,
                        detail: json!({ "error": error }),
                    },
                )
            });
            Refusal::new(500, "apply_failed", error)
        };
        if candidate_sha == latest.sha256 {
            // Nothing to write: the operation completes on the current revision.
            self.finish(
                op_id,
                OpState::Active,
                Some(latest.id),
                &[],
                &[],
                req,
                action,
                json!({ "unchanged": true }),
            )?;
            return self.result(op_id, false);
        }
        failpoint("before_write");
        replace_file(&self.config_path, text.as_bytes()).map_err(fail)?;
        failpoint("after_write");
        let source = match (&self.target, req.kind) {
            (_, "rollback") => "rollback",
            (Target::Running(_), _) => "api",
            (Target::Offline { .. }, _) => "cli",
        };
        let revision = self
            .db()
            .write(|tx| {
                let id = store::insert_revision(
                    tx,
                    &candidate_sha,
                    source,
                    &req.actor.label(),
                    Some(op_id),
                    &text,
                )?;
                store::update_operation(
                    tx,
                    op_id,
                    &OpUpdate {
                        state: OpState::Persisted,
                        result_revision: Some(id),
                        error: None,
                        warnings: &built.warnings,
                        pending_restart: &[],
                    },
                )?;
                Ok(id)
            })
            .map_err(|e| fail(format!("{e} (the file was written; restart reconciles it)")))?;
        failpoint("after_persist");
        match gate {
            Some(g) => {
                let applied = g.publish_written(
                    &cfg,
                    built,
                    &text,
                    &format!("{action} by {}", req.actor.label()),
                );
                self.finish(
                    op_id,
                    OpState::Active,
                    Some(revision),
                    &applied.warnings,
                    &applied.pending_restart,
                    req,
                    action,
                    json!({
                        "base_revision": latest.id,
                        "revision": revision,
                        "sha256": candidate_sha,
                        "pending_restart": applied.pending_restart,
                    }),
                )?;
                info!(
                    "{action} by {}: revision {revision} active",
                    req.actor.label()
                );
            }
            None => {
                self.audit(&Audit {
                    actor: req.actor,
                    action,
                    target: &format!("operation:{op_id}"),
                    outcome: "ok",
                    client_ip: req.client_ip,
                    detail: json!({
                        "base_revision": latest.id,
                        "revision": revision,
                        "sha256": candidate_sha,
                        "state": "persisted",
                    }),
                });
                if let Target::Offline { pid_file } = &self.target {
                    signal_running(pid_file.as_deref());
                }
            }
        }
        self.result(op_id, false)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        op_id: i64,
        state: OpState,
        revision: Option<i64>,
        warnings: &[String],
        pending: &[String],
        req: &ChangeRequest,
        action: &str,
        detail: serde_json::Value,
    ) -> Result<(), Refusal> {
        self.db().write(|tx| {
            store::update_operation(
                tx,
                op_id,
                &OpUpdate {
                    state,
                    result_revision: revision,
                    error: None,
                    warnings,
                    pending_restart: pending,
                },
            )?;
            store::audit_tx(
                tx,
                &Audit {
                    actor: req.actor,
                    action,
                    target: &format!("operation:{op_id}"),
                    outcome: "ok",
                    client_ip: req.client_ip,
                    detail,
                },
            )
        })?;
        Ok(())
    }

    fn result(&self, op_id: i64, replayed: bool) -> Result<ChangeResult, Refusal> {
        let operation = self
            .db()
            .operation(op_id)?
            .ok_or_else(|| Refusal::unavailable("operation vanished"))?;
        Ok(ChangeResult {
            operation,
            replayed,
        })
    }

    fn replay(
        &self,
        req: &ChangeRequest,
        request_sha: &str,
    ) -> Result<Option<ChangeResult>, Refusal> {
        let found = self
            .db()
            .write(|tx| store::operation_by_key_tx(tx, req.actor, req.idempotency_key))?;
        match found {
            None => Ok(None),
            Some(op) if op.request_sha256 == request_sha => Ok(Some(ChangeResult {
                operation: op,
                replayed: true,
            })),
            Some(_) => Err(Refusal::new(
                422,
                "idempotency_key_reused",
                "this Idempotency-Key was already used for a different request",
            )),
        }
    }

    /// Roll back to an older revision: a new, version-checked change whose candidate is
    /// that revision's stored YAML.
    pub fn rollback(
        &self,
        actor: &Actor,
        client_ip: &str,
        idempotency_key: &str,
        target: i64,
        base_revision: i64,
    ) -> Result<ChangeResult, Refusal> {
        let rev = self
            .db()
            .revision(target)?
            .ok_or_else(|| Refusal::new(404, "not_found", format!("no revision {target}")))?;
        let content = rev.content.ok_or_else(|| {
            Refusal::new(
                410,
                "content_expired",
                format!("revision {target} no longer has its configuration (retention)"),
            )
        })?;
        self.change(&ChangeRequest {
            actor,
            client_ip,
            idempotency_key,
            base_revision,
            document: &content,
            kind: "rollback",
        })
    }

    /// At start (after the process loaded `running_sha`/`running_text`): finish what a crash
    /// interrupted and make sure the running configuration is a revision.
    /// The caller holds the write lock (see [Coordinator::write_lock]).
    pub fn reconcile(&self, running_text: &str) -> Result<(), String> {
        let running_sha = sha256_hex(running_text.as_bytes());
        let file_sha = std::fs::read(&self.config_path)
            .map(|b| sha256_hex(&b))
            .unwrap_or_default();
        let mut db = self.db();
        let actor = Actor::system();
        for op in db.unfinished_operations()? {
            let applied = op.candidate_sha256 == running_sha;
            if !applied && op.state != OpState::Prepared && op.candidate_sha256 == file_sha {
                // Written after this process read the file: the watcher loads it next.
                continue;
            }
            db.write(|tx| {
                let mut revision = op.result_revision;
                if applied && revision.is_none() {
                    // The file was written but the revision not recorded before the crash.
                    let source = if op.kind == "rollback" {
                        "rollback"
                    } else {
                        "api"
                    };
                    revision = Some(store::insert_revision(
                        tx,
                        &running_sha,
                        source,
                        &op.actor,
                        Some(op.id),
                        running_text,
                    )?);
                }
                let error = (!applied).then_some(
                    "interrupted before the configuration was applied; it is not running",
                );
                store::update_operation(
                    tx,
                    op.id,
                    &OpUpdate {
                        state: if applied {
                            OpState::Active
                        } else {
                            OpState::Failed
                        },
                        result_revision: revision,
                        error,
                        warnings: &op.warnings,
                        pending_restart: &op.pending_restart,
                    },
                )?;
                store::audit_tx(
                    tx,
                    &Audit {
                        actor: &actor,
                        action: "config.reconcile",
                        target: &format!("operation:{}", op.id),
                        outcome: if applied { "ok" } else { "failed" },
                        client_ip: "",
                        detail: json!({ "previous_state": op.state, "applied": applied }),
                    },
                )
            })?;
            warn!(
                "operation {} was interrupted in state {:?}; marked {}",
                op.id,
                op.state,
                if applied { "active" } else { "failed" }
            );
        }
        let latest = db.latest_revision()?;
        if latest.as_ref().map(|r| r.sha256.as_str()) != Some(running_sha.as_str()) {
            let source = if latest.is_none() {
                "startup"
            } else {
                "external"
            };
            let id = db.write(|tx| {
                let id = store::insert_revision(
                    tx,
                    &running_sha,
                    source,
                    &actor.label(),
                    None,
                    running_text,
                )?;
                store::audit_tx(
                    tx,
                    &Audit {
                        actor: &actor,
                        action: "config.loaded",
                        target: &format!("revision:{id}"),
                        outcome: "ok",
                        client_ip: "",
                        detail: json!({ "source": source, "sha256": running_sha, "at": "startup" }),
                    },
                )?;
                Ok(id)
            })?;
            if source == "external" && self.ownership == ConfigOwnership::Exclusive {
                warn!(
                    "the configuration loaded at start differs from the last managed revision \
                     (exclusive ownership); recorded it as revision {id}"
                );
            }
        }
        Ok(())
    }

    fn mark_cli_op_active(&self, sha: &str) -> bool {
        let mut db = self.db();
        let Ok(ops) = db.unfinished_operations() else {
            return false;
        };
        let mut found = false;
        for op in ops.into_iter().filter(|o| o.candidate_sha256 == sha) {
            found = true;
            let _ = db.write(|tx| {
                store::update_operation(
                    tx,
                    op.id,
                    &OpUpdate {
                        state: OpState::Active,
                        result_revision: op.result_revision,
                        error: None,
                        warnings: &op.warnings,
                        pending_restart: &op.pending_restart,
                    },
                )
            });
        }
        found
    }

    fn expected_sha(&self, sha: &str) -> bool {
        let db = self.db();
        db.latest_revision()
            .ok()
            .flatten()
            .is_some_and(|r| r.sha256 == sha)
            || db
                .unfinished_operations()
                .is_ok_and(|ops| ops.iter().any(|o| o.candidate_sha256 == sha))
    }
}

impl ConfigObserver for Coordinator {
    fn external_candidate(&self, sha: &[u8; 32]) -> Result<(), String> {
        if self.ownership == ConfigOwnership::Shared || self.expected_sha(&hex(sha)) {
            return Ok(());
        }
        Err(format!(
            "{} was edited directly; with exclusive ownership it is not applied (import it \
             with `conduit manage config apply`)",
            self.config_path.display()
        ))
    }

    fn loaded(&self, sha: &[u8; 32], text: &str, why: &str) {
        let sha = hex(sha);
        *self.drift.lock().unwrap() = None;
        if self.mark_cli_op_active(&sha) {
            return;
        }
        let actor = Actor::system();
        // Checked inside the write transaction: during a graceful upgrade both processes
        // see the same edit, and only one may record it.
        let r = self.db().write(|tx| {
            if store::latest_revision_tx(tx)?.is_some_and(|r| r.sha256 == sha) {
                return Ok(None);
            }
            let id = store::insert_revision(tx, &sha, "external", "file:direct-edit", None, text)?;
            store::audit_tx(
                tx,
                &Audit {
                    actor: &actor,
                    action: "config.external",
                    target: &format!("revision:{id}"),
                    outcome: "ok",
                    client_ip: "",
                    detail: json!({ "sha256": sha, "trigger": why }),
                },
            )?;
            Ok(Some(id))
        });
        match r {
            Ok(None) => {}
            Ok(Some(id)) => info!("direct configuration edit recorded as revision {id}"),
            Err(e) => warn!("direct configuration edit not recorded: {e}"),
        }
    }

    fn load_failed(&self, sha: Option<&[u8; 32]>, error: &str, why: &str) {
        let sha = sha.map(|s| hex(s));
        *self.drift.lock().unwrap() = Some(Drift {
            sha256: sha.clone(),
            error: error.to_string(),
            at: store::now(),
        });
        let actor = Actor::system();
        self.audit(&Audit {
            actor: &actor,
            action: "config.external",
            target: "file",
            outcome: "failed",
            client_ip: "",
            detail: json!({ "sha256": sha, "error": error, "trigger": why }),
        });
    }
}

/// Tell a running conduit to load the file (CLI changes). A stale pid file must not make us
/// signal an unrelated process, so the target's command line has to name conduit.
fn signal_running(pid_file: Option<&Path>) {
    let Some(pid) = pid_file
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| s.trim().parse::<i32>().ok())
        .filter(|&p| p > 1)
    else {
        return;
    };
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    if !String::from_utf8_lossy(&cmdline).contains("conduit") {
        return;
    }
    // SAFETY: plain signal delivery.
    unsafe {
        libc::kill(pid, libc::SIGHUP);
    }
}
