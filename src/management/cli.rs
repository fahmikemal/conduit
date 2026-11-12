//! `conduit manage …`: accounts, tokens, configuration changes, audit and backups from the
//! shell. It works on the management database directly (run it as the service user), and
//! configuration changes go through the same coordinator, lock and checks as the API.

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::Subcommand;
use serde_json::json;

use super::coordinator::{ChangeRequest, Coordinator, Refusal, Target};
use super::crypto;
use super::store::{self, Actor, Audit, Role, Store};
use crate::config;
use crate::units::Dur;

#[derive(Subcommand, Debug)]
pub enum ManageCmd {
    /// Local accounts
    #[command(subcommand)]
    User(UserCmd),
    /// API tokens for automation
    #[command(subcommand)]
    Token(TokenCmd),
    /// Configuration revisions
    #[command(subcommand)]
    Config(ConfigCmd),
    /// Audit log
    #[command(subcommand)]
    Audit(AuditCmd),
    /// Write a consistent copy of the management database (safe while conduit runs)
    Backup { destination: PathBuf },
}

#[derive(Subcommand, Debug)]
pub enum UserCmd {
    /// Create an account (the first one must be an admin)
    Add {
        name: String,
        #[arg(long, default_value = "viewer")]
        role: String,
        /// Read the password from the first line of standard input
        #[arg(long)]
        password_stdin: bool,
    },
    List,
    SetRole {
        name: String,
        role: String,
    },
    Disable {
        name: String,
    },
    Enable {
        name: String,
    },
    /// Set a new password; every session of the account ends
    Passwd {
        name: String,
        #[arg(long)]
        password_stdin: bool,
    },
    RevokeSessions {
        name: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum TokenCmd {
    /// Create a token; it is printed once
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        role: String,
        /// e.g. 90d; no expiry when omitted
        #[arg(long)]
        expires: Option<String>,
    },
    List,
    Revoke {
        id: i64,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// Latest revision, running configuration and file fingerprint
    Status,
    History {
        #[arg(long, default_value_t = 20)]
        limit: i64,
    },
    /// Apply a YAML file as the new configuration
    Apply {
        file: PathBuf,
        /// The revision the file was edited from (see `config status`)
        #[arg(long)]
        base_revision: i64,
        /// Retry-safe key; a random one when omitted
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Change single fields, keeping the rest of the file as written (comments included),
    /// e.g. --set 'sites[id=app].hsts=max-age=63072000' --remove 'upstreams.web.sni'.
    /// Values are JSON when they parse as JSON (2, true, ["a","b"]), text otherwise.
    Edit {
        #[arg(long = "set", value_name = "PATH=VALUE")]
        set: Vec<String>,
        #[arg(long = "append", value_name = "PATH=VALUE")]
        append: Vec<String>,
        #[arg(long = "remove", value_name = "PATH")]
        remove: Vec<String>,
        /// The revision the edits are based on; the latest when omitted
        #[arg(long)]
        base_revision: Option<i64>,
        /// Show the validated change without applying it
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// Make an older revision's configuration the new one
    Rollback {
        revision: i64,
        #[arg(long)]
        base_revision: i64,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum AuditCmd {
    List {
        #[arg(long, default_value_t = 50)]
        limit: i64,
    },
}

struct Ctx {
    config_path: PathBuf,
    database: PathBuf,
    settings: config::ManagementSection,
    pid_file: String,
}

fn ctx(config_path: &Path) -> Result<Ctx, String> {
    let cfg = config::load(config_path)?;
    let settings = cfg
        .admin
        .management
        .clone()
        .ok_or("admin.management is not configured in this file")?;
    config::check_admin(&cfg.admin)?;
    Ok(Ctx {
        config_path: config_path.to_path_buf(),
        database: PathBuf::from(&settings.database),
        settings,
        pid_file: cfg.server.pid_file,
    })
}

/// Read a password without echo from the terminal (asked twice), or one line from stdin.
fn read_password(from_stdin: bool) -> Result<String, String> {
    if from_stdin || !std::io::stdin().is_terminal() {
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| format!("cannot read password: {e}"))?;
        return Ok(line.trim_end_matches(['\n', '\r']).to_string());
    }
    let first = prompt_hidden("Password: ")?;
    let second = prompt_hidden("Repeat password: ")?;
    if first != second {
        return Err("the passwords differ".into());
    }
    Ok(first)
}

fn prompt_hidden(prompt: &str) -> Result<String, String> {
    use std::os::fd::AsRawFd;
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|e| format!("no terminal for the password prompt ({e}); use --password-stdin"))?;
    let fd = tty.as_raw_fd();
    // SAFETY: termios calls on a descriptor we own; the old mode is restored below.
    let mut old: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(fd, &mut old) } != 0 {
        return Err("cannot read the terminal mode".into());
    }
    let mut quiet = old;
    quiet.c_lflag &= !libc::ECHO;
    quiet.c_lflag |= libc::ECHONL;
    unsafe { libc::tcsetattr(fd, libc::TCSANOW, &quiet) };
    let mut w = &tty;
    let _ = w.write_all(prompt.as_bytes());
    let _ = w.flush();
    let mut line = String::new();
    let r = std::io::BufReader::new(&tty).read_line(&mut line);
    unsafe { libc::tcsetattr(fd, libc::TCSANOW, &old) };
    r.map_err(|e| format!("cannot read password: {e}"))?;
    Ok(line.trim_end_matches(['\n', '\r']).to_string())
}

fn time(t: i64) -> String {
    crate::timefmt::rfc3339(t.max(0) as u64)
}

fn user_id(db: &Store, name: &str) -> Result<store::User, String> {
    let name = store::valid_username(name)?;
    db.user_by_name(&name)?
        .ok_or_else(|| format!("no user {name:?}"))
}

fn refusal(r: Refusal) -> String {
    match r.detail {
        Some(d) => format!(
            "{} ({}): {}\n{}",
            r.message,
            r.code,
            r.status,
            serde_json::to_string_pretty(&d).unwrap_or_default()
        ),
        None => format!("{} ({})", r.message, r.code),
    }
}

pub fn run(config_path: &Path, cmd: ManageCmd) -> Result<(), String> {
    let c = ctx(config_path)?;
    let actor = Actor::cli();
    match cmd {
        ManageCmd::User(u) => user(&c, &actor, u),
        ManageCmd::Token(t) => token(&c, &actor, t),
        ManageCmd::Config(cc) => configure(&c, &actor, cc),
        ManageCmd::Audit(AuditCmd::List { limit }) => {
            let db = Store::open(&c.database)?;
            for a in db.audit_records(None, limit.clamp(1, 10_000))? {
                println!(
                    "{} {:>6} {:<7} {}:{} {} {} {} {}",
                    time(a.at),
                    a.id,
                    a.outcome,
                    a.actor_kind,
                    a.actor_name,
                    a.action,
                    a.target,
                    a.client_ip,
                    a.detail
                );
            }
            Ok(())
        }
        ManageCmd::Backup { destination } => {
            let mut db = Store::open(&c.database)?;
            db.backup(&destination)?;
            db.audit(&Audit {
                actor: &actor,
                action: "backup",
                target: &destination.display().to_string(),
                outcome: "ok",
                client_ip: "",
                detail: json!({}),
            })?;
            println!("backup written to {} (mode 0600)", destination.display());
            Ok(())
        }
    }
}

fn audit_ok(
    db: &mut Store,
    actor: &Actor,
    action: &str,
    target: &str,
    detail: serde_json::Value,
) -> Result<(), String> {
    db.audit(&Audit {
        actor,
        action,
        target,
        outcome: "ok",
        client_ip: "",
        detail,
    })
}

fn user(c: &Ctx, actor: &Actor, cmd: UserCmd) -> Result<(), String> {
    let mut db = Store::open(&c.database)?;
    match cmd {
        UserCmd::Add {
            name,
            role,
            password_stdin,
        } => {
            let name = store::valid_username(&name)?;
            let role = Role::parse(&role)?;
            if db.active_admin_count()? == 0 && role != Role::Admin {
                return Err("the first account must be an admin (--role admin)".into());
            }
            let password = read_password(password_stdin)?;
            crypto::check_password_policy(&password)?;
            let phc = crypto::hash_password(&password)?;
            db.write(|tx| {
                store::insert_user(tx, &name, role, &phc)?;
                store::audit_tx(
                    tx,
                    &Audit {
                        actor,
                        action: "user.create",
                        target: &format!("user:{name}"),
                        outcome: "ok",
                        client_ip: "",
                        detail: json!({ "role": role }),
                    },
                )
            })?;
            println!("user {name} created ({})", role.as_str());
        }
        UserCmd::List => {
            for u in db.users()? {
                println!(
                    "{:<32} {:<6} {:<8} sessions:{} password changed {}",
                    u.username,
                    u.role.as_str(),
                    if u.disabled { "disabled" } else { "enabled" },
                    db.active_sessions(u.id)?,
                    time(u.password_changed_at)
                );
            }
        }
        UserCmd::SetRole { name, role } => {
            let u = user_id(&db, &name)?;
            let role = Role::parse(&role)?;
            db.write(|tx| store::set_user_role(tx, u.id, role))?;
            audit_ok(
                &mut db,
                actor,
                "user.update",
                &format!("user:{}", u.username),
                json!({ "role": role }),
            )?;
            println!("{} is now {} (sessions ended)", u.username, role.as_str());
        }
        UserCmd::Disable { name } => {
            let u = user_id(&db, &name)?;
            db.write(|tx| store::set_user_disabled(tx, u.id, true))?;
            audit_ok(
                &mut db,
                actor,
                "user.update",
                &format!("user:{}", u.username),
                json!({ "disabled": true }),
            )?;
            println!("{} disabled (sessions ended)", u.username);
        }
        UserCmd::Enable { name } => {
            let u = user_id(&db, &name)?;
            db.write(|tx| store::set_user_disabled(tx, u.id, false))?;
            audit_ok(
                &mut db,
                actor,
                "user.update",
                &format!("user:{}", u.username),
                json!({ "disabled": false }),
            )?;
            println!("{} enabled", u.username);
        }
        UserCmd::Passwd {
            name,
            password_stdin,
        } => {
            let u = user_id(&db, &name)?;
            let password = read_password(password_stdin)?;
            crypto::check_password_policy(&password)?;
            let phc = crypto::hash_password(&password)?;
            db.write(|tx| store::set_user_password(tx, u.id, &phc, None))?;
            audit_ok(
                &mut db,
                actor,
                "user.update",
                &format!("user:{}", u.username),
                json!({ "password_reset": true }),
            )?;
            println!("password of {} changed (sessions ended)", u.username);
        }
        UserCmd::RevokeSessions { name } => {
            let u = user_id(&db, &name)?;
            db.write(|tx| store::revoke_user_sessions(tx, u.id))?;
            audit_ok(
                &mut db,
                actor,
                "user.update",
                &format!("user:{}", u.username),
                json!({ "sessions_revoked": true }),
            )?;
            println!("sessions of {} ended", u.username);
        }
    }
    Ok(())
}

fn token(c: &Ctx, actor: &Actor, cmd: TokenCmd) -> Result<(), String> {
    let mut db = Store::open(&c.database)?;
    match cmd {
        TokenCmd::Create {
            name,
            role,
            expires,
        } => {
            let role = Role::parse(&role)?;
            let name = name.trim().to_string();
            if name.is_empty() || name.len() > 64 {
                return Err("token name must be 1 to 64 characters".into());
            }
            let expires_at = expires
                .map(|e| crate::units::parse_duration(&e).map(Dur))
                .transpose()?
                .map(|d| store::now() + d.0.as_secs() as i64);
            let token = crypto::new_token(super::auth::TOKEN_PREFIX);
            let sha = crypto::sha256_hex(token.as_bytes());
            let id = db.write(|tx| {
                let id = store::insert_token(tx, &name, role, &sha, &actor.label(), expires_at)?;
                store::audit_tx(
                    tx,
                    &Audit {
                        actor,
                        action: "token.create",
                        target: &format!("token:{id}"),
                        outcome: "ok",
                        client_ip: "",
                        detail: json!({ "name": name, "role": role, "expires_at": expires_at }),
                    },
                )?;
                Ok(id)
            })?;
            eprintln!(
                "token {id} ({name}, {}) — shown once, store it now:",
                role.as_str()
            );
            println!("{token}");
        }
        TokenCmd::List => {
            for t in db.tokens()? {
                let state = if t.revoked_at.is_some() {
                    "revoked".to_string()
                } else if t.expires_at.is_some_and(|e| e <= store::now()) {
                    "expired".to_string()
                } else {
                    t.expires_at
                        .map_or("no expiry".into(), |e| format!("expires {}", time(e)))
                };
                println!(
                    "{:>4} {:<24} {:<6} {} last used {}",
                    t.id,
                    t.name,
                    t.role.as_str(),
                    state,
                    t.last_used_at.map_or("never".into(), time)
                );
            }
        }
        TokenCmd::Revoke { id } => {
            if !db.write(|tx| store::revoke_token(tx, id))? {
                return Err(format!("no active token {id}"));
            }
            audit_ok(
                &mut db,
                actor,
                "token.revoke",
                &format!("token:{id}"),
                json!({}),
            )?;
            println!("token {id} revoked");
        }
    }
    Ok(())
}

fn coordinator(c: &Ctx) -> Result<Coordinator, String> {
    let store = Store::open(&c.database)?;
    let coord = Coordinator {
        db: Arc::new(Mutex::new(store)),
        config_path: c.config_path.clone(),
        database: c.database.clone(),
        ownership: c.settings.config_ownership,
        target: Target::Offline {
            pid_file: Some(PathBuf::from(&c.pid_file)),
        },
        drift: Mutex::new(None),
    };
    // A database that never saw a running conduit has no revision yet: the file is it.
    let _lock = coord.write_lock(Duration::from_secs(30))?;
    let empty = coord.db.lock().unwrap().latest_revision()?.is_none();
    if empty {
        let text = std::fs::read_to_string(&c.config_path)
            .map_err(|e| format!("cannot read {}: {e}", c.config_path.display()))?;
        coord.reconcile(&text)?;
    }
    Ok(coord)
}

fn configure(c: &Ctx, actor: &Actor, cmd: ConfigCmd) -> Result<(), String> {
    let coord = coordinator(c)?;
    match cmd {
        ConfigCmd::Status => {
            let latest = coord.latest().map_err(refusal)?;
            let file = std::fs::read(&c.config_path)
                .map(|b| crypto::sha256_hex(&b))
                .unwrap_or_default();
            println!(
                "latest revision  {} ({}, {} by {})",
                latest.id,
                time(latest.created_at),
                latest.source,
                latest.actor
            );
            println!("latest sha256    {}", latest.sha256);
            println!(
                "file sha256      {file}{}",
                if file == latest.sha256 {
                    ""
                } else {
                    "  (differs: changed outside management)"
                }
            );
            println!("ownership        {:?}", c.settings.config_ownership);
        }
        ConfigCmd::History { limit } => {
            let db = coord.db.lock().unwrap();
            for r in db.revisions(None, limit.clamp(1, 1000))? {
                println!(
                    "{:>6} {} {:<8} {:<24} {} {}",
                    r.id,
                    time(r.created_at),
                    r.source,
                    r.actor,
                    &r.sha256[..12],
                    if r.content_available {
                        ""
                    } else {
                        "(content expired)"
                    }
                );
            }
        }
        ConfigCmd::Apply {
            file,
            base_revision,
            idempotency_key,
        } => {
            let document = std::fs::read_to_string(&file)
                .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
            let key = idempotency_key.unwrap_or_else(|| crypto::new_token("cli-"));
            let r = coord
                .change(&ChangeRequest {
                    actor,
                    client_ip: "",
                    idempotency_key: &key,
                    base_revision,
                    document: &document,
                    kind: "apply",
                })
                .map_err(refusal)?;
            report(&coord, r.operation.id, r.replayed)?;
        }
        ConfigCmd::Edit {
            set,
            append,
            remove,
            base_revision,
            dry_run,
            idempotency_key,
        } => {
            use super::patch::Op;
            let pair = |s: &str| -> Result<(String, serde_json::Value), String> {
                // The path ends at the first `=` outside `[k=v]` selectors.
                let mut depth = 0i32;
                let eq = s
                    .char_indices()
                    .find(|&(_, c)| {
                        match c {
                            '[' => depth += 1,
                            ']' => depth -= 1,
                            _ => {}
                        }
                        c == '=' && depth == 0
                    })
                    .map(|(i, _)| i)
                    .filter(|&i| i > 0)
                    .ok_or_else(|| format!("{s:?}: expected PATH=VALUE"))?;
                let raw = &s[eq + 1..];
                let value = serde_json::from_str(raw)
                    .unwrap_or_else(|_| serde_json::Value::String(raw.to_string()));
                Ok((s[..eq].to_string(), value))
            };
            let mut ops = Vec::new();
            for s in &set {
                let (path, value) = pair(s)?;
                ops.push(Op::Set { path, value });
            }
            for s in &append {
                let (path, value) = pair(s)?;
                ops.push(Op::Append { path, value });
            }
            for path in remove {
                ops.push(Op::Remove { path });
            }
            let latest = coord.latest().map_err(refusal)?;
            let base = base_revision.unwrap_or(latest.id);
            let text = latest
                .content
                .clone()
                .ok_or("the latest revision has no stored configuration")?;
            let document = super::patch::apply(&text, &ops)?;
            let v = coord.validate(base, &document).map_err(refusal)?;
            if !v.changed {
                println!("no change: revision {} already says this", latest.id);
                return Ok(());
            }
            print!("{}", v.diff);
            for w in &v.warnings {
                println!("warning: {w}");
            }
            if !v.pending_restart.is_empty() {
                println!("after a restart: {}", v.pending_restart.join(", "));
            }
            if dry_run {
                println!("(dry run: nothing applied)");
                return Ok(());
            }
            let key = idempotency_key.unwrap_or_else(|| crypto::new_token("cli-"));
            let r = coord
                .change(&ChangeRequest {
                    actor,
                    client_ip: "",
                    idempotency_key: &key,
                    base_revision: base,
                    document: &document,
                    kind: "apply",
                })
                .map_err(refusal)?;
            report(&coord, r.operation.id, r.replayed)?;
        }
        ConfigCmd::Rollback {
            revision,
            base_revision,
            idempotency_key,
        } => {
            let key = idempotency_key.unwrap_or_else(|| crypto::new_token("cli-"));
            let r = coord
                .rollback(actor, "", &key, revision, base_revision)
                .map_err(refusal)?;
            report(&coord, r.operation.id, r.replayed)?;
        }
    }
    Ok(())
}

/// Wait (briefly) for the running conduit to load the change, then print the outcome.
fn report(coord: &Coordinator, op_id: i64, replayed: bool) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let op = coord
            .db
            .lock()
            .unwrap()
            .operation(op_id)?
            .ok_or("operation vanished")?;
        if op.state.is_final() || Instant::now() >= deadline {
            let rev = op.result_revision.map_or("-".into(), |r| r.to_string());
            println!(
                "operation {} {}: {} (revision {rev}){}",
                op.id,
                if replayed { "(replayed)" } else { "" },
                op.state.as_str(),
                op.error.map(|e| format!(": {e}")).unwrap_or_default()
            );
            for w in &op.warnings {
                println!("  warning: {w}");
            }
            if op.state.as_str() == "persisted" {
                println!(
                    "  written; no running conduit loaded it yet (it applies on its next reload \
                     or start)"
                );
            }
            return if op.state.as_str() == "failed" {
                Err("the change failed".into())
            } else {
                Ok(())
            };
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}
