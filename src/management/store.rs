//! Management storage: one SQLite file with numbered migrations (`PRAGMA user_version`).
//!
//! The database holds accounts, sessions, API tokens, configuration revisions (with their
//! YAML, so it is as sensitive as the configuration file), operations and the audit log.
//! It is opened in WAL mode with full fsync, foreign keys and secure delete.

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::Serialize;

pub type Result<T> = std::result::Result<T, String>;

fn db<E: std::fmt::Display>(e: E) -> String {
    format!("management database: {e}")
}

/// Each entry upgrades the schema by one version, in its own transaction.
const MIGRATIONS: &[&str] = &[
    // 1: initial schema.
    r#"
    CREATE TABLE users (
        id INTEGER PRIMARY KEY,
        username TEXT NOT NULL UNIQUE,
        role TEXT NOT NULL CHECK (role IN ('admin', 'viewer')),
        password_hash TEXT NOT NULL,
        disabled INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1)),
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        password_changed_at INTEGER NOT NULL
    ) STRICT;

    CREATE TABLE sessions (
        id INTEGER PRIMARY KEY,
        user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
        token_sha256 TEXT NOT NULL UNIQUE,
        csrf_sha256 TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        last_seen_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        revoked_at INTEGER,
        client_ip TEXT NOT NULL,
        user_agent TEXT NOT NULL
    ) STRICT;
    CREATE INDEX sessions_user ON sessions(user_id);
    CREATE INDEX sessions_expiry ON sessions(expires_at);

    CREATE TABLE api_tokens (
        id INTEGER PRIMARY KEY,
        name TEXT NOT NULL,
        role TEXT NOT NULL CHECK (role IN ('admin', 'viewer')),
        token_sha256 TEXT NOT NULL UNIQUE,
        created_by TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        expires_at INTEGER,
        last_used_at INTEGER,
        revoked_at INTEGER
    ) STRICT;

    CREATE TABLE operations (
        id INTEGER PRIMARY KEY,
        actor_key TEXT NOT NULL,
        idempotency_key TEXT NOT NULL,
        request_sha256 TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('apply', 'rollback')),
        actor TEXT NOT NULL,
        base_revision INTEGER NOT NULL,
        candidate_sha256 TEXT NOT NULL,
        state TEXT NOT NULL CHECK (state IN
            ('prepared', 'persisted', 'applying', 'active', 'failed', 'rolled_back')),
        result_revision INTEGER,
        error TEXT,
        warnings TEXT NOT NULL DEFAULT '[]',
        pending_restart TEXT NOT NULL DEFAULT '[]',
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        UNIQUE (actor_key, idempotency_key)
    ) STRICT;
    CREATE INDEX operations_state ON operations(state);

    CREATE TABLE revisions (
        id INTEGER PRIMARY KEY,
        sha256 TEXT NOT NULL,
        source TEXT NOT NULL CHECK (source IN ('startup', 'api', 'cli', 'external', 'rollback')),
        actor TEXT NOT NULL,
        operation_id INTEGER REFERENCES operations(id),
        created_at INTEGER NOT NULL,
        size INTEGER NOT NULL,
        content TEXT
    ) STRICT;
    CREATE INDEX revisions_sha ON revisions(sha256);

    CREATE TABLE audit (
        id INTEGER PRIMARY KEY,
        at INTEGER NOT NULL,
        actor_kind TEXT NOT NULL,
        actor_id INTEGER,
        actor_name TEXT NOT NULL,
        action TEXT NOT NULL,
        target TEXT NOT NULL DEFAULT '',
        outcome TEXT NOT NULL CHECK (outcome IN ('ok', 'denied', 'failed')),
        client_ip TEXT NOT NULL DEFAULT '',
        detail TEXT NOT NULL DEFAULT '{}'
    ) STRICT;
    CREATE INDEX audit_at ON audit(at);
    "#,
    // 2: accounts signed in through an OpenID Connect provider, bound to issuer + subject.
    // They have no password ('!' never verifies) and take their role from the provider.
    r#"
    ALTER TABLE users ADD COLUMN kind TEXT NOT NULL DEFAULT 'local'
        CHECK (kind IN ('local', 'oidc'));
    CREATE TABLE oidc_identities (
        user_id INTEGER PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
        issuer TEXT NOT NULL,
        subject TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        last_login_at INTEGER NOT NULL,
        UNIQUE (issuer, subject)
    ) STRICT;
    "#,
    // 3: audit export. An exporter's progress is the last id it sent, so ids must never
    // come back: with plain rowids, a table retention had emptied would start over at 1,
    // below that progress, and every later record would be skipped. AUTOINCREMENT keeps
    // them rising; the table is rebuilt to get it.
    r#"
    CREATE TABLE audit_new (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        at INTEGER NOT NULL,
        actor_kind TEXT NOT NULL,
        actor_id INTEGER,
        actor_name TEXT NOT NULL,
        action TEXT NOT NULL,
        target TEXT NOT NULL DEFAULT '',
        outcome TEXT NOT NULL CHECK (outcome IN ('ok', 'denied', 'failed')),
        client_ip TEXT NOT NULL DEFAULT '',
        detail TEXT NOT NULL DEFAULT '{}'
    ) STRICT;
    INSERT INTO audit_new (id, at, actor_kind, actor_id, actor_name, action, target, outcome,
                           client_ip, detail)
        SELECT id, at, actor_kind, actor_id, actor_name, action, target, outcome, client_ip,
               detail
        FROM audit;
    DROP TABLE audit;
    ALTER TABLE audit_new RENAME TO audit;
    CREATE INDEX audit_at ON audit(at);
    CREATE TABLE audit_export (
        sink TEXT PRIMARY KEY,
        last_id INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    ) STRICT;
    "#,
];

pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Viewer,
    Admin,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Viewer => "viewer",
            Role::Admin => "admin",
        }
    }

    pub fn parse(s: &str) -> Result<Role> {
        match s {
            "viewer" => Ok(Role::Viewer),
            "admin" => Ok(Role::Admin),
            _ => Err(format!("unknown role {s:?} (admin or viewer)")),
        }
    }
}

/// Who did something, as recorded in operations, revisions and the audit log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Actor {
    /// `user`, `token`, `cli` or `system`.
    pub kind: &'static str,
    pub id: Option<i64>,
    pub name: String,
}

impl Actor {
    pub fn system() -> Actor {
        Actor {
            kind: "system",
            id: None,
            name: "conduit".into(),
        }
    }

    pub fn cli() -> Actor {
        let name = std::env::var("SUDO_USER")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| format!("uid:{}", unsafe { libc::getuid() }));
        Actor {
            kind: "cli",
            id: None,
            name,
        }
    }

    /// Scope of idempotency keys: one actor cannot replay another's operation.
    pub fn key(&self) -> String {
        match self.id {
            Some(id) => format!("{}:{id}", self.kind),
            None => format!("{}:{}", self.kind, self.name),
        }
    }

    pub fn label(&self) -> String {
        format!("{}:{}", self.kind, self.name)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub role: Role,
    #[serde(skip)]
    pub password_hash: String,
    pub disabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub password_changed_at: i64,
    /// `local` (password) or `oidc` (an identity provider's account).
    pub kind: String,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub id: i64,
    pub user_id: i64,
    pub csrf_sha256: String,
    pub created_at: i64,
    pub last_seen_at: i64,
    pub expires_at: i64,
    pub revoked_at: Option<i64>,
}

/// A live session as its owner sees it.
#[derive(Clone, Debug, Serialize)]
pub struct SessionInfo {
    pub id: i64,
    pub created_at: i64,
    pub last_seen_at: i64,
    /// When it ends unless used again (the earlier of the absolute and the idle limit).
    pub expires_at: i64,
    pub client_ip: String,
    pub user_agent: String,
    /// Whether this is the session making the request.
    pub current: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ApiToken {
    pub id: i64,
    pub name: String,
    pub role: Role,
    pub created_by: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
    pub last_used_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Revision {
    pub id: i64,
    pub sha256: String,
    pub source: String,
    pub actor: String,
    pub operation_id: Option<i64>,
    pub created_at: i64,
    pub size: i64,
    /// Whether the YAML is still stored (older ones are cleared by retention).
    pub content_available: bool,
    #[serde(skip)]
    pub content: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpState {
    Prepared,
    Persisted,
    Applying,
    Active,
    Failed,
    RolledBack,
}

impl OpState {
    pub fn as_str(self) -> &'static str {
        match self {
            OpState::Prepared => "prepared",
            OpState::Persisted => "persisted",
            OpState::Applying => "applying",
            OpState::Active => "active",
            OpState::Failed => "failed",
            OpState::RolledBack => "rolled_back",
        }
    }

    fn parse(s: &str) -> OpState {
        match s {
            "prepared" => OpState::Prepared,
            "persisted" => OpState::Persisted,
            "applying" => OpState::Applying,
            "active" => OpState::Active,
            "rolled_back" => OpState::RolledBack,
            _ => OpState::Failed,
        }
    }

    pub fn is_final(self) -> bool {
        matches!(
            self,
            OpState::Active | OpState::Failed | OpState::RolledBack
        )
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Operation {
    pub id: i64,
    pub kind: String,
    pub actor: String,
    #[serde(skip)]
    pub request_sha256: String,
    pub base_revision: i64,
    pub candidate_sha256: String,
    pub state: OpState,
    pub result_revision: Option<i64>,
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub pending_restart: Vec<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct AuditRecord {
    pub id: i64,
    pub at: i64,
    pub actor_kind: String,
    pub actor_id: Option<i64>,
    pub actor_name: String,
    pub action: String,
    pub target: String,
    pub outcome: String,
    pub client_ip: String,
    pub detail: serde_json::Value,
}

/// One audit entry to write.
pub struct Audit<'a> {
    pub actor: &'a Actor,
    pub action: &'a str,
    pub target: &'a str,
    /// `ok`, `denied` or `failed`.
    pub outcome: &'a str,
    pub client_ip: &'a str,
    /// Must never carry secrets.
    pub detail: serde_json::Value,
}

pub struct Store {
    conn: Connection,
}

/// Create the file owner-only before SQLite does (SQLite would use the umask).
fn create_private(path: &Path) -> Result<()> {
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(format!("cannot create {}: {e}", path.display())),
    }
}

fn tighten(path: &Path) -> Result<()> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.permissions().mode() & 0o077 != 0 {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot restrict {} to its owner: {e}", path.display()))?;
        log::warn!(
            "{} was readable by other users; restricted it to its owner",
            path.display()
        );
    }
    Ok(())
}

impl Store {
    /// Open (creating it when missing) and migrate the database.
    pub fn open(path: &Path) -> Result<Store> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(dir) = parent
            && !dir.is_dir()
        {
            return Err(format!(
                "management database directory {} does not exist",
                dir.display()
            ));
        }
        create_private(path)?;
        tighten(path)?;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(db)?;
        Self::init(conn)
    }

    #[cfg(test)]
    pub fn memory() -> Store {
        Self::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn init(conn: Connection) -> Result<Store> {
        conn.busy_timeout(Duration::from_secs(5)).map_err(db)?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             PRAGMA foreign_keys = ON;
             PRAGMA secure_delete = ON;",
        )
        .map_err(db)?;
        let mut store = Store { conn };
        store.migrate()?;
        Ok(store)
    }

    pub fn schema_version(&self) -> Result<i64> {
        self.conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(db)
    }

    fn migrate(&mut self) -> Result<()> {
        let version = self.schema_version()?;
        if version > SCHEMA_VERSION {
            return Err(format!(
                "management database schema {version} is newer than this conduit supports \
                 ({SCHEMA_VERSION}); refusing to downgrade it"
            ));
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            let next = i as i64 + 1;
            let tx = self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)
                .map_err(db)?;
            // Another process may have migrated while this one waited for the lock.
            let current: i64 = tx
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .map_err(db)?;
            if current >= next {
                continue;
            }
            tx.execute_batch(sql).map_err(db)?;
            tx.pragma_update(None, "user_version", next).map_err(db)?;
            tx.commit().map_err(db)?;
            log::info!("management database migrated to schema {next}");
        }
        Ok(())
    }

    /// Run `f` in an immediate (write-locked) transaction.
    pub fn write<T>(&mut self, f: impl FnOnce(&rusqlite::Transaction) -> Result<T>) -> Result<T> {
        let tx = self
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db)?;
        let out = f(&tx)?;
        tx.commit().map_err(db)?;
        Ok(out)
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// A consistent copy of the database (safe while other processes write).
    pub fn backup(&self, dest: &Path) -> Result<()> {
        if dest.exists() {
            return Err(format!("{} already exists", dest.display()));
        }
        create_private(dest)?;
        // VACUUM INTO refuses an existing file, even an empty one.
        std::fs::remove_file(dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        let dest_str = dest.to_str().ok_or("backup path must be UTF-8")?;
        let old = unsafe { libc::umask(0o077) };
        let r = self.conn.execute("VACUUM INTO ?1", [dest_str]);
        unsafe { libc::umask(old) };
        r.map_err(db)?;
        tighten(dest)
    }
}

// ---- users ----

pub fn valid_username(name: &str) -> Result<String> {
    let lower = name.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.len() > 64 {
        return Err("username must be 1 to 64 characters".into());
    }
    if !lower
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@'))
    {
        return Err("username may contain letters, digits, '.', '_', '-' and '@'".into());
    }
    Ok(lower)
}

fn user_row(r: &rusqlite::Row) -> rusqlite::Result<User> {
    let role: String = r.get(2)?;
    Ok(User {
        id: r.get(0)?,
        username: r.get(1)?,
        role: Role::parse(&role).unwrap_or(Role::Viewer),
        password_hash: r.get(3)?,
        disabled: r.get::<_, i64>(4)? != 0,
        created_at: r.get(5)?,
        updated_at: r.get(6)?,
        password_changed_at: r.get(7)?,
        kind: r.get(8)?,
    })
}

const USER_COLS: &str = "id, username, role, password_hash, disabled, created_at, updated_at, \
                         password_changed_at, kind";

/// The password hash of an account that cannot sign in with a password.
pub const NO_PASSWORD: &str = "!";

impl Store {
    pub fn user_count(&self) -> Result<i64> {
        self.conn
            .query_row("SELECT count(*) FROM users", [], |r| r.get(0))
            .map_err(db)
    }

    pub fn active_admin_count(&self) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT count(*) FROM users WHERE role = 'admin' AND disabled = 0",
                [],
                |r| r.get(0),
            )
            .map_err(db)
    }

    pub fn user_by_name(&self, username: &str) -> Result<Option<User>> {
        self.conn
            .query_row(
                &format!("SELECT {USER_COLS} FROM users WHERE username = ?1"),
                [username],
                user_row,
            )
            .optional()
            .map_err(db)
    }

    pub fn user(&self, id: i64) -> Result<Option<User>> {
        self.conn
            .query_row(
                &format!("SELECT {USER_COLS} FROM users WHERE id = ?1"),
                [id],
                user_row,
            )
            .optional()
            .map_err(db)
    }

    /// The account bound to a provider's identity.
    pub fn oidc_user(&self, issuer: &str, subject: &str) -> Result<Option<User>> {
        let cols = USER_COLS
            .split(", ")
            .map(|c| format!("u.{}", c.trim()))
            .collect::<Vec<_>>()
            .join(", ");
        self.conn
            .query_row(
                &format!(
                    "SELECT {cols} FROM users u JOIN oidc_identities i ON i.user_id = u.id
                     WHERE i.issuer = ?1 AND i.subject = ?2"
                ),
                [issuer, subject],
                user_row,
            )
            .optional()
            .map_err(db)
    }

    pub fn users(&self) -> Result<Vec<User>> {
        let mut st = self
            .conn
            .prepare(&format!("SELECT {USER_COLS} FROM users ORDER BY username"))
            .map_err(db)?;
        st.query_map([], user_row)
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }
}

pub fn insert_user(
    tx: &rusqlite::Transaction,
    username: &str,
    role: Role,
    phc: &str,
) -> Result<i64> {
    let t = now();
    tx.execute(
        "INSERT INTO users (username, role, password_hash, created_at, updated_at, password_changed_at)
         VALUES (?1, ?2, ?3, ?4, ?4, ?4)",
        params![username, role.as_str(), phc, t],
    )
    .map_err(|e| match e {
        rusqlite::Error::SqliteFailure(f, _)
            if f.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            format!("user {username:?} already exists")
        }
        e => db(e),
    })?;
    Ok(tx.last_insert_rowid())
}

/// The account bound to a provider's identity, inside a transaction.
pub fn oidc_user_id_tx(
    tx: &rusqlite::Transaction,
    issuer: &str,
    subject: &str,
) -> Result<Option<i64>> {
    tx.query_row(
        "SELECT user_id FROM oidc_identities WHERE issuer = ?1 AND subject = ?2",
        [issuer, subject],
        |r| r.get(0),
    )
    .optional()
    .map_err(db)
}

/// Sign-in through a provider: the account bound to `issuer` + `subject`, created on first
/// sign-in with a free name derived from `name`, its role set to `role` (the provider's
/// claims decide it at every sign-in). Returns the user id.
pub fn upsert_oidc_user(
    tx: &rusqlite::Transaction,
    issuer: &str,
    subject: &str,
    name: &str,
    role: Role,
) -> Result<i64> {
    let t = now();
    let found: Option<i64> = tx
        .query_row(
            "SELECT user_id FROM oidc_identities WHERE issuer = ?1 AND subject = ?2",
            [issuer, subject],
            |r| r.get(0),
        )
        .optional()
        .map_err(db)?;
    if let Some(id) = found {
        tx.execute(
            "UPDATE users SET role = ?2, updated_at = ?3 WHERE id = ?1 AND role != ?2",
            params![id, role.as_str(), t],
        )
        .map_err(db)?;
        tx.execute(
            "UPDATE oidc_identities SET last_login_at = ?2 WHERE user_id = ?1",
            params![id, t],
        )
        .map_err(db)?;
        return Ok(id);
    }
    // A name is only a label: never take over an existing account that happens to have it.
    let base: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@') {
                c
            } else {
                '-'
            }
        })
        .take(56)
        .collect();
    let base = if base.trim_matches('-').is_empty() {
        "sso-user".to_string()
    } else {
        base
    };
    for n in 1..1000 {
        let candidate = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let taken: bool = tx
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM users WHERE username = ?1)",
                [&candidate],
                |r| r.get(0),
            )
            .map_err(db)?;
        if taken {
            continue;
        }
        tx.execute(
            "INSERT INTO users (username, role, password_hash, created_at, updated_at,
                                password_changed_at, kind)
             VALUES (?1, ?2, ?3, ?4, ?4, ?4, 'oidc')",
            params![candidate, role.as_str(), NO_PASSWORD, t],
        )
        .map_err(db)?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO oidc_identities (user_id, issuer, subject, created_at, last_login_at)
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![id, issuer, subject, t],
        )
        .map_err(db)?;
        return Ok(id);
    }
    Err(format!("no free account name for {name:?}"))
}

/// Refuse a change that would leave no enabled administrator.
pub fn keep_an_admin(tx: &rusqlite::Transaction, user_id: i64) -> Result<()> {
    let others: i64 = tx
        .query_row(
            "SELECT count(*) FROM users WHERE role = 'admin' AND disabled = 0 AND id != ?1",
            [user_id],
            |r| r.get(0),
        )
        .map_err(db)?;
    if others == 0 {
        return Err("this is the last enabled administrator".into());
    }
    Ok(())
}

pub fn set_user_role(tx: &rusqlite::Transaction, id: i64, role: Role) -> Result<()> {
    if role != Role::Admin {
        keep_an_admin(tx, id)?;
    }
    let n = tx
        .execute(
            "UPDATE users SET role = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, role.as_str(), now()],
        )
        .map_err(db)?;
    if n == 0 {
        return Err("no such user".into());
    }
    revoke_user_sessions(tx, id)
}

pub fn set_user_disabled(tx: &rusqlite::Transaction, id: i64, disabled: bool) -> Result<()> {
    if disabled {
        keep_an_admin(tx, id)?;
    }
    let n = tx
        .execute(
            "UPDATE users SET disabled = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, disabled as i64, now()],
        )
        .map_err(db)?;
    if n == 0 {
        return Err("no such user".into());
    }
    if disabled {
        revoke_user_sessions(tx, id)?;
    }
    Ok(())
}

/// Replace a password; every session of the user ends unless `keep_session` names one.
pub fn set_user_password(
    tx: &rusqlite::Transaction,
    id: i64,
    phc: &str,
    keep_session: Option<i64>,
) -> Result<()> {
    let t = now();
    let n = tx
        .execute(
            "UPDATE users SET password_hash = ?2, updated_at = ?3, password_changed_at = ?3
             WHERE id = ?1",
            params![id, phc, t],
        )
        .map_err(db)?;
    if n == 0 {
        return Err("no such user".into());
    }
    tx.execute(
        "UPDATE sessions SET revoked_at = ?2
         WHERE user_id = ?1 AND revoked_at IS NULL AND id IS NOT ?3",
        params![id, t, keep_session],
    )
    .map_err(db)?;
    Ok(())
}

/// Store a rehash with stronger parameters without touching sessions.
pub fn upgrade_password_hash(tx: &rusqlite::Transaction, id: i64, phc: &str) -> Result<()> {
    tx.execute(
        "UPDATE users SET password_hash = ?2 WHERE id = ?1",
        params![id, phc],
    )
    .map_err(db)?;
    Ok(())
}

// ---- sessions ----

pub struct NewSession<'a> {
    pub user_id: i64,
    pub token_sha256: &'a str,
    pub csrf_sha256: &'a str,
    pub expires_at: i64,
    pub client_ip: &'a str,
    pub user_agent: &'a str,
}

pub fn insert_session(tx: &rusqlite::Transaction, s: &NewSession) -> Result<i64> {
    let t = now();
    tx.execute(
        "INSERT INTO sessions (user_id, token_sha256, csrf_sha256, created_at, last_seen_at,
                               expires_at, client_ip, user_agent)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7)",
        params![
            s.user_id,
            s.token_sha256,
            s.csrf_sha256,
            t,
            s.expires_at,
            s.client_ip,
            s.user_agent
        ],
    )
    .map_err(db)?;
    Ok(tx.last_insert_rowid())
}

pub fn revoke_session(tx: &rusqlite::Transaction, id: i64) -> Result<()> {
    tx.execute(
        "UPDATE sessions SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
        params![id, now()],
    )
    .map_err(db)?;
    Ok(())
}

/// Revoke one of `user_id`'s sessions; `false` when it is not theirs or already ended.
pub fn revoke_own_session(tx: &rusqlite::Transaction, user_id: i64, id: i64) -> Result<bool> {
    let n = tx
        .execute(
            "UPDATE sessions SET revoked_at = ?3
             WHERE id = ?1 AND user_id = ?2 AND revoked_at IS NULL",
            params![id, user_id, now()],
        )
        .map_err(db)?;
    Ok(n > 0)
}

pub fn revoke_user_sessions(tx: &rusqlite::Transaction, user_id: i64) -> Result<()> {
    tx.execute(
        "UPDATE sessions SET revoked_at = ?2 WHERE user_id = ?1 AND revoked_at IS NULL",
        params![user_id, now()],
    )
    .map_err(db)?;
    Ok(())
}

impl Store {
    pub fn session_by_token(&self, token_sha256: &str) -> Result<Option<Session>> {
        self.conn
            .query_row(
                "SELECT id, user_id, csrf_sha256, created_at, last_seen_at, expires_at, revoked_at
                 FROM sessions WHERE token_sha256 = ?1",
                [token_sha256],
                |r| {
                    Ok(Session {
                        id: r.get(0)?,
                        user_id: r.get(1)?,
                        csrf_sha256: r.get(2)?,
                        created_at: r.get(3)?,
                        last_seen_at: r.get(4)?,
                        expires_at: r.get(5)?,
                        revoked_at: r.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(db)
    }

    /// Record use of a session, at most once a minute (fewer writes for busy dashboards).
    pub fn touch_session(&self, id: i64, last_seen: i64) -> Result<()> {
        let t = now();
        if t - last_seen < 60 {
            return Ok(());
        }
        self.conn
            .execute(
                "UPDATE sessions SET last_seen_at = ?2 WHERE id = ?1",
                params![id, t],
            )
            .map_err(db)?;
        Ok(())
    }

    /// A user's live sessions (not revoked, not expired, not idle past `idle` seconds),
    /// newest first.
    pub fn live_sessions(&self, user_id: i64, idle: i64) -> Result<Vec<SessionInfo>> {
        let t = now();
        let mut st = self
            .conn
            .prepare(
                "SELECT id, created_at, last_seen_at, min(expires_at, last_seen_at + ?3),
                        client_ip, user_agent
                 FROM sessions
                 WHERE user_id = ?1 AND revoked_at IS NULL AND expires_at > ?2
                       AND last_seen_at + ?3 > ?2
                 ORDER BY id DESC LIMIT 100",
            )
            .map_err(db)?;
        st.query_map(params![user_id, t, idle], |r| {
            Ok(SessionInfo {
                id: r.get(0)?,
                created_at: r.get(1)?,
                last_seen_at: r.get(2)?,
                expires_at: r.get(3)?,
                client_ip: r.get(4)?,
                user_agent: r.get(5)?,
                current: false,
            })
        })
        .map_err(db)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db)
    }

    /// Per user: live sessions and the start of the newest session (the last sign-in).
    pub fn user_activity(&self, idle: i64) -> Result<HashMap<i64, (i64, Option<i64>)>> {
        let t = now();
        let mut st = self
            .conn
            .prepare(
                "SELECT user_id,
                        sum(revoked_at IS NULL AND expires_at > ?1 AND last_seen_at + ?2 > ?1),
                        max(created_at)
                 FROM sessions GROUP BY user_id",
            )
            .map_err(db)?;
        st.query_map(params![t, idle], |r| {
            Ok((r.get(0)?, (r.get(1)?, r.get(2)?)))
        })
        .map_err(db)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db)
    }

    pub fn active_sessions(&self, user_id: i64) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT count(*) FROM sessions
                 WHERE user_id = ?1 AND revoked_at IS NULL AND expires_at > ?2",
                params![user_id, now()],
                |r| r.get(0),
            )
            .map_err(db)
    }
}

// ---- API tokens ----

fn token_row(r: &rusqlite::Row) -> rusqlite::Result<ApiToken> {
    let role: String = r.get(2)?;
    Ok(ApiToken {
        id: r.get(0)?,
        name: r.get(1)?,
        role: Role::parse(&role).unwrap_or(Role::Viewer),
        created_by: r.get(3)?,
        created_at: r.get(4)?,
        expires_at: r.get(5)?,
        last_used_at: r.get(6)?,
        revoked_at: r.get(7)?,
    })
}

const TOKEN_COLS: &str =
    "id, name, role, created_by, created_at, expires_at, last_used_at, revoked_at";

pub fn insert_token(
    tx: &rusqlite::Transaction,
    name: &str,
    role: Role,
    token_sha256: &str,
    created_by: &str,
    expires_at: Option<i64>,
) -> Result<i64> {
    tx.execute(
        "INSERT INTO api_tokens (name, role, token_sha256, created_by, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            name,
            role.as_str(),
            token_sha256,
            created_by,
            now(),
            expires_at
        ],
    )
    .map_err(db)?;
    Ok(tx.last_insert_rowid())
}

pub fn revoke_token(tx: &rusqlite::Transaction, id: i64) -> Result<bool> {
    let n = tx
        .execute(
            "UPDATE api_tokens SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
            params![id, now()],
        )
        .map_err(db)?;
    Ok(n > 0)
}

impl Store {
    pub fn token_by_hash(&self, token_sha256: &str) -> Result<Option<ApiToken>> {
        self.conn
            .query_row(
                &format!("SELECT {TOKEN_COLS} FROM api_tokens WHERE token_sha256 = ?1"),
                [token_sha256],
                token_row,
            )
            .optional()
            .map_err(db)
    }

    pub fn token(&self, id: i64) -> Result<Option<ApiToken>> {
        self.conn
            .query_row(
                &format!("SELECT {TOKEN_COLS} FROM api_tokens WHERE id = ?1"),
                [id],
                token_row,
            )
            .optional()
            .map_err(db)
    }

    pub fn tokens(&self) -> Result<Vec<ApiToken>> {
        let mut st = self
            .conn
            .prepare(&format!("SELECT {TOKEN_COLS} FROM api_tokens ORDER BY id"))
            .map_err(db)?;
        st.query_map([], token_row)
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }

    pub fn touch_token(&self, id: i64, last_used: Option<i64>) -> Result<()> {
        let t = now();
        if last_used.is_some_and(|l| t - l < 60) {
            return Ok(());
        }
        self.conn
            .execute(
                "UPDATE api_tokens SET last_used_at = ?2 WHERE id = ?1",
                params![id, t],
            )
            .map_err(db)?;
        Ok(())
    }
}

// ---- revisions ----

fn revision_row(r: &rusqlite::Row) -> rusqlite::Result<Revision> {
    let content: Option<String> = r.get(7)?;
    Ok(Revision {
        id: r.get(0)?,
        sha256: r.get(1)?,
        source: r.get(2)?,
        actor: r.get(3)?,
        operation_id: r.get(4)?,
        created_at: r.get(5)?,
        size: r.get(6)?,
        content_available: content.is_some(),
        content,
    })
}

const REV_COLS: &str = "id, sha256, source, actor, operation_id, created_at, size, content";
const REV_META: &str = "id, sha256, source, actor, operation_id, created_at, size,
                        CASE WHEN content IS NULL THEN NULL ELSE '' END";

pub fn insert_revision(
    tx: &rusqlite::Transaction,
    sha256: &str,
    source: &str,
    actor: &str,
    operation_id: Option<i64>,
    content: &str,
) -> Result<i64> {
    tx.execute(
        "INSERT INTO revisions (sha256, source, actor, operation_id, created_at, size, content)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            sha256,
            source,
            actor,
            operation_id,
            now(),
            content.len() as i64,
            content
        ],
    )
    .map_err(db)?;
    Ok(tx.last_insert_rowid())
}

pub fn latest_revision_tx(tx: &rusqlite::Transaction) -> Result<Option<Revision>> {
    tx.query_row(
        &format!("SELECT {REV_COLS} FROM revisions ORDER BY id DESC LIMIT 1"),
        [],
        revision_row,
    )
    .optional()
    .map_err(db)
}

impl Store {
    pub fn latest_revision(&self) -> Result<Option<Revision>> {
        self.conn
            .query_row(
                &format!("SELECT {REV_COLS} FROM revisions ORDER BY id DESC LIMIT 1"),
                [],
                revision_row,
            )
            .optional()
            .map_err(db)
    }

    pub fn revision(&self, id: i64) -> Result<Option<Revision>> {
        self.conn
            .query_row(
                &format!("SELECT {REV_COLS} FROM revisions WHERE id = ?1"),
                [id],
                revision_row,
            )
            .optional()
            .map_err(db)
    }

    /// The newest revision with this fingerprint.
    pub fn revision_by_sha(&self, sha256: &str) -> Result<Option<Revision>> {
        self.conn
            .query_row(
                &format!(
                    "SELECT {REV_META} FROM revisions WHERE sha256 = ?1 ORDER BY id DESC LIMIT 1"
                ),
                [sha256],
                revision_row,
            )
            .optional()
            .map_err(db)
    }

    pub fn revisions(&self, before: Option<i64>, limit: i64) -> Result<Vec<Revision>> {
        let mut st = self
            .conn
            .prepare(&format!(
                "SELECT {REV_META} FROM revisions WHERE id < ?1 ORDER BY id DESC LIMIT ?2"
            ))
            .map_err(db)?;
        st.query_map(params![before.unwrap_or(i64::MAX), limit], revision_row)
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }
}

// ---- operations ----

fn op_row(r: &rusqlite::Row) -> rusqlite::Result<Operation> {
    let state: String = r.get(6)?;
    let warnings: String = r.get(9)?;
    let pending: String = r.get(10)?;
    Ok(Operation {
        id: r.get(0)?,
        kind: r.get(1)?,
        actor: r.get(2)?,
        request_sha256: r.get(3)?,
        base_revision: r.get(4)?,
        candidate_sha256: r.get(5)?,
        state: OpState::parse(&state),
        result_revision: r.get(7)?,
        error: r.get(8)?,
        warnings: serde_json::from_str(&warnings).unwrap_or_default(),
        pending_restart: serde_json::from_str(&pending).unwrap_or_default(),
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
    })
}

const OP_COLS: &str = "id, kind, actor, request_sha256, base_revision, candidate_sha256, state,
                       result_revision, error, warnings, pending_restart, created_at, updated_at";

pub struct NewOperation<'a> {
    pub actor: &'a Actor,
    pub idempotency_key: &'a str,
    pub request_sha256: &'a str,
    pub kind: &'a str,
    pub base_revision: i64,
    pub candidate_sha256: &'a str,
}

pub fn insert_operation(tx: &rusqlite::Transaction, op: &NewOperation) -> Result<i64> {
    let t = now();
    tx.execute(
        "INSERT INTO operations (actor_key, idempotency_key, request_sha256, kind, actor,
                                 base_revision, candidate_sha256, state, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'prepared', ?8, ?8)",
        params![
            op.actor.key(),
            op.idempotency_key,
            op.request_sha256,
            op.kind,
            op.actor.label(),
            op.base_revision,
            op.candidate_sha256,
            t
        ],
    )
    .map_err(db)?;
    Ok(tx.last_insert_rowid())
}

pub fn operation_by_key_tx(
    tx: &rusqlite::Transaction,
    actor: &Actor,
    key: &str,
) -> Result<Option<Operation>> {
    tx.query_row(
        &format!("SELECT {OP_COLS} FROM operations WHERE actor_key = ?1 AND idempotency_key = ?2"),
        params![actor.key(), key],
        op_row,
    )
    .optional()
    .map_err(db)
}

pub struct OpUpdate<'a> {
    pub state: OpState,
    pub result_revision: Option<i64>,
    pub error: Option<&'a str>,
    pub warnings: &'a [String],
    pub pending_restart: &'a [String],
}

pub fn update_operation(tx: &rusqlite::Transaction, id: i64, u: &OpUpdate) -> Result<()> {
    tx.execute(
        "UPDATE operations SET state = ?2, result_revision = coalesce(?3, result_revision),
                error = ?4, warnings = ?5, pending_restart = ?6, updated_at = ?7
         WHERE id = ?1",
        params![
            id,
            u.state.as_str(),
            u.result_revision,
            u.error,
            serde_json::to_string(u.warnings).unwrap_or_else(|_| "[]".into()),
            serde_json::to_string(u.pending_restart).unwrap_or_else(|_| "[]".into()),
            now()
        ],
    )
    .map_err(db)?;
    Ok(())
}

impl Store {
    pub fn operation(&self, id: i64) -> Result<Option<Operation>> {
        self.conn
            .query_row(
                &format!("SELECT {OP_COLS} FROM operations WHERE id = ?1"),
                [id],
                op_row,
            )
            .optional()
            .map_err(db)
    }

    /// Operations a crash may have interrupted.
    pub fn unfinished_operations(&self) -> Result<Vec<Operation>> {
        let mut st = self
            .conn
            .prepare(&format!(
                "SELECT {OP_COLS} FROM operations
                 WHERE state IN ('prepared', 'persisted', 'applying') ORDER BY id"
            ))
            .map_err(db)?;
        st.query_map([], op_row)
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }
}

// ---- audit ----

pub fn audit_tx(tx: &rusqlite::Transaction, a: &Audit) -> Result<()> {
    tx.execute(
        "INSERT INTO audit (at, actor_kind, actor_id, actor_name, action, target, outcome,
                            client_ip, detail)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            now(),
            a.actor.kind,
            a.actor.id,
            a.actor.name,
            a.action,
            a.target,
            a.outcome,
            a.client_ip,
            a.detail.to_string()
        ],
    )
    .map_err(db)?;
    Ok(())
}

impl Store {
    pub fn audit(&mut self, a: &Audit) -> Result<()> {
        self.write(|tx| audit_tx(tx, a))
    }

    pub fn audit_records(&self, before: Option<i64>, limit: i64) -> Result<Vec<AuditRecord>> {
        self.audit_query(&AuditFilter::default(), before, limit)
    }

    /// Audit records matching `f`, newest first, older than `before`.
    pub fn audit_query(
        &self,
        f: &AuditFilter,
        before: Option<i64>,
        limit: i64,
    ) -> Result<Vec<AuditRecord>> {
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        // Each call binds one value and returns its numbered placeholder.
        let mut bind = |v: rusqlite::types::Value| {
            args.push(v);
            format!("?{}", args.len())
        };
        let mut sql = format!(
            "SELECT id, at, actor_kind, actor_id, actor_name, action, target, outcome,
                    client_ip, detail
             FROM audit WHERE id < {}",
            bind(before.unwrap_or(i64::MAX).into())
        );
        if let Some(a) = &f.actor {
            sql += &format!(" AND actor_name = {}", bind(a.clone().into()));
        }
        if let Some(a) = &f.action {
            // `config` matches `config.apply`; `config.apply` matches itself.
            let exact = bind(a.clone().into());
            let len = bind((a.len() as i64 + 1).into());
            let family = bind(format!("{a}.").into());
            sql += &format!(" AND (action = {exact} OR substr(action, 1, {len}) = {family})");
        }
        match f.outcome.as_deref() {
            None => {}
            Some("not_ok") => sql += " AND outcome != 'ok'",
            Some(o) => sql += &format!(" AND outcome = {}", bind(o.to_string().into())),
        }
        if let Some(s) = f.since {
            sql += &format!(" AND at >= {}", bind(s.into()));
        }
        if let Some(q) = &f.text {
            let escaped = q
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let p = bind(format!("%{escaped}%").into());
            sql += &format!(
                " AND (action LIKE {p} ESCAPE '\\' OR target LIKE {p} ESCAPE '\\'
                       OR actor_name LIKE {p} ESCAPE '\\' OR client_ip LIKE {p} ESCAPE '\\')"
            );
        }
        sql += &format!(" ORDER BY id DESC LIMIT {}", bind(limit.into()));
        let mut st = self.conn.prepare(&sql).map_err(db)?;
        st.query_map(rusqlite::params_from_iter(args), audit_row)
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }

    /// Up to `limit` records after id `after`, oldest first (for audit export).
    pub fn audit_after(&self, after: i64, limit: i64) -> Result<Vec<AuditRecord>> {
        let mut st = self
            .conn
            .prepare_cached(
                "SELECT id, at, actor_kind, actor_id, actor_name, action, target, outcome,
                        client_ip, detail
                 FROM audit WHERE id > ?1 ORDER BY id LIMIT ?2",
            )
            .map_err(db)?;
        st.query_map(params![after, limit], audit_row)
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }

    /// How many records come after id `after`.
    pub fn audit_count_after(&self, after: i64) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT count(*) FROM audit WHERE id > ?1",
                params![after],
                |r| r.get(0),
            )
            .map_err(db)
    }

    /// The last audit id export destination `sink` has delivered (0: none yet).
    pub fn export_cursor(&self, sink: &str) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT last_id FROM audit_export WHERE sink = ?1",
                params![sink],
                |r| r.get(0),
            )
            .optional()
            .map(|v| v.unwrap_or(0))
            .map_err(db)
    }

    /// Record that `sink` has delivered every record up to `last_id`. Never moves back: two
    /// processes overlapping in a graceful upgrade may both send, and the further one wins.
    pub fn set_export_cursor(&mut self, sink: &str, last_id: i64) -> Result<()> {
        self.write(|tx| {
            tx.execute(
                "INSERT INTO audit_export (sink, last_id, updated_at) VALUES (?1, ?2, ?3)
                 ON CONFLICT (sink) DO UPDATE SET
                     last_id = max(last_id, excluded.last_id), updated_at = excluded.updated_at",
                params![sink, last_id, now()],
            )
            .map_err(db)?;
            Ok(())
        })
    }

    /// The distinct actor names in the audit log (for the console's filter), at most 200.
    pub fn audit_actors(&self) -> Result<Vec<String>> {
        let mut st = self
            .conn
            .prepare("SELECT DISTINCT actor_name FROM audit ORDER BY actor_name LIMIT 200")
            .map_err(db)?;
        st.query_map([], |r| r.get(0))
            .map_err(db)?
            .collect::<rusqlite::Result<_>>()
            .map_err(db)
    }
}

fn audit_row(r: &rusqlite::Row) -> rusqlite::Result<AuditRecord> {
    let detail: String = r.get(9)?;
    Ok(AuditRecord {
        id: r.get(0)?,
        at: r.get(1)?,
        actor_kind: r.get(2)?,
        actor_id: r.get(3)?,
        actor_name: r.get(4)?,
        action: r.get(5)?,
        target: r.get(6)?,
        outcome: r.get(7)?,
        client_ip: r.get(8)?,
        detail: serde_json::from_str(&detail).unwrap_or(serde_json::Value::Null),
    })
}

/// Narrows [Store::audit_query]; every field is optional.
#[derive(Debug, Default)]
pub struct AuditFilter {
    pub actor: Option<String>,
    /// An action (`config.apply`) or its family (`config`).
    pub action: Option<String>,
    /// `ok`, `denied`, `failed`, or `not_ok` for both of the last two.
    pub outcome: Option<String>,
    /// Unix seconds.
    pub since: Option<i64>,
    /// Substring of the action, target, actor or address.
    pub text: Option<String>,
}

// ---- retention ----

/// What one retention pass removed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pruned {
    pub audit: usize,
    pub sessions: usize,
    pub revision_contents: usize,
}

impl Store {
    /// Delete old audit rows and ended sessions, and clear YAML of old revisions, each in
    /// bounded batches so one pass never holds the write lock for long.
    pub fn prune(&mut self, audit_before: i64, keep_revisions: u32) -> Result<Pruned> {
        const BATCH: i64 = 5000;
        let mut out = Pruned::default();
        loop {
            let n = self.write(|tx| {
                tx.execute(
                    "DELETE FROM audit WHERE id IN
                     (SELECT id FROM audit WHERE at < ?1 ORDER BY id LIMIT ?2)",
                    params![audit_before, BATCH],
                )
                .map_err(db)
            })?;
            out.audit += n;
            if (n as i64) < BATCH {
                break;
            }
        }
        // Ended sessions are kept a day for the audit trail's sake, then removed.
        let cutoff = now() - 86_400;
        out.sessions = self.write(|tx| {
            tx.execute(
                "DELETE FROM sessions WHERE expires_at < ?1 OR revoked_at < ?1",
                [cutoff],
            )
            .map_err(db)
        })?;
        // The newest `keep_revisions` keep their YAML. The running configuration is the
        // newest revision (one is recorded once the file is written, and at startup when the
        // file changed), so it is always among them. Older revisions with the same text are
        // not kept for it: a configuration that goes back and forth would otherwise keep half
        // of all revisions forever.
        out.revision_contents = self.write(|tx| {
            tx.execute(
                "UPDATE revisions SET content = NULL
                 WHERE content IS NOT NULL
                   AND id <= (SELECT coalesce(max(id), 0) FROM revisions) - ?1",
                [keep_revisions.max(1) as i64],
            )
            .map_err(db)
        })?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admin(store: &mut Store, name: &str) -> i64 {
        store
            .write(|tx| insert_user(tx, name, Role::Admin, "$argon2id$x"))
            .unwrap()
    }

    #[test]
    fn audit_filters_combine_and_escape() {
        let mut s = Store::memory();
        let actor = |name: &str| Actor {
            kind: "user",
            id: Some(1),
            name: name.into(),
        };
        let rows = [
            ("alice", "config.apply", "rev 14", "ok", "10.0.0.5"),
            ("alice", "auth.login", "", "failed", "10.0.0.5"),
            ("bob", "config.apply", "", "denied", "10.0.0.9"),
            ("bob", "configx.thing", "100%_off", "ok", "10.0.0.9"),
        ];
        for (who, action, target, outcome, ip) in rows {
            s.audit(&Audit {
                actor: &actor(who),
                action,
                target,
                outcome,
                client_ip: ip,
                detail: serde_json::json!({}),
            })
            .unwrap();
        }
        let q = |f: AuditFilter| -> Vec<String> {
            s.audit_query(&f, None, 50)
                .unwrap()
                .into_iter()
                .map(|r| format!("{}:{}", r.actor_name, r.action))
                .collect()
        };
        let family = q(AuditFilter {
            action: Some("config".into()),
            ..Default::default()
        });
        // `config` is a family: `configx.thing` is not in it.
        assert_eq!(family, ["bob:config.apply", "alice:config.apply"]);
        let failed = q(AuditFilter {
            outcome: Some("not_ok".into()),
            actor: Some("bob".into()),
            ..Default::default()
        });
        assert_eq!(failed, ["bob:config.apply"]);
        // `%` and `_` are literal in the search text.
        let text = q(AuditFilter {
            text: Some("0%_".into()),
            ..Default::default()
        });
        assert_eq!(text, ["bob:configx.thing"]);
        let none = q(AuditFilter {
            text: Some("_".into()),
            since: Some(now() + 10),
            ..Default::default()
        });
        assert!(none.is_empty());
        let all = s.audit_query(&AuditFilter::default(), None, 50).unwrap();
        let older = s
            .audit_query(&AuditFilter::default(), Some(all[1].id), 50)
            .unwrap();
        assert_eq!(older.len(), 2);
        assert_eq!(s.audit_actors().unwrap(), ["alice", "bob"]);
    }

    #[test]
    fn live_sessions_and_activity() {
        let mut s = Store::memory();
        let a = admin(&mut s, "alice");
        let b = admin(&mut s, "bob");
        let t = now();
        let mk = |s: &mut Store, user: i64, token: &str, expires: i64| {
            s.write(|tx| {
                insert_session(
                    tx,
                    &NewSession {
                        user_id: user,
                        token_sha256: token,
                        csrf_sha256: "c",
                        expires_at: expires,
                        client_ip: "10.0.0.5",
                        user_agent: "test",
                    },
                )
            })
            .unwrap()
        };
        let s1 = mk(&mut s, a, "t1", t + 3600);
        let s2 = mk(&mut s, a, "t2", t + 3600);
        mk(&mut s, a, "t3", t - 1);
        let live = s.live_sessions(a, 600).unwrap();
        assert_eq!(live.iter().map(|x| x.id).collect::<Vec<_>>(), [s2, s1]);
        assert!(live.iter().all(|x| x.expires_at <= t + 601));
        // Not bob's to revoke; then alice's own.
        assert!(!s.write(|tx| revoke_own_session(tx, b, s1)).unwrap());
        assert!(s.write(|tx| revoke_own_session(tx, a, s1)).unwrap());
        assert!(!s.write(|tx| revoke_own_session(tx, a, s1)).unwrap());
        let act = s.user_activity(600).unwrap();
        assert_eq!(act[&a].0, 1);
        assert!(act[&a].1.is_some());
        assert!(!act.contains_key(&b));
    }

    #[test]
    fn migrates_once() {
        let s = Store::memory();
        assert_eq!(s.schema_version().unwrap(), SCHEMA_VERSION);
    }

    #[test]
    fn refuses_newer_schema() {
        let dir = std::env::temp_dir().join(format!("conduit-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("m.db");
        let _ = std::fs::remove_file(&path);
        {
            let s = Store::open(&path).unwrap();
            s.conn.pragma_update(None, "user_version", 99).unwrap();
        }
        let e = Store::open(&path).err().unwrap();
        assert!(e.contains("newer"), "{e}");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn usernames() {
        assert_eq!(valid_username(" Alice ").unwrap(), "alice");
        assert!(valid_username("").is_err());
        assert!(valid_username("a b").is_err());
        assert!(valid_username(&"a".repeat(65)).is_err());
        assert_eq!(
            valid_username("ops@corp.example").unwrap(),
            "ops@corp.example"
        );
    }

    #[test]
    fn duplicate_user_and_last_admin() {
        let mut s = Store::memory();
        let a = admin(&mut s, "alice");
        let e = s
            .write(|tx| insert_user(tx, "alice", Role::Viewer, "x"))
            .unwrap_err();
        assert!(e.contains("already exists"), "{e}");
        assert!(s.write(|tx| set_user_role(tx, a, Role::Viewer)).is_err());
        assert!(s.write(|tx| set_user_disabled(tx, a, true)).is_err());
        let b = admin(&mut s, "bob");
        s.write(|tx| set_user_disabled(tx, a, true)).unwrap();
        assert!(s.write(|tx| set_user_role(tx, b, Role::Viewer)).is_err());
        assert_eq!(s.active_admin_count().unwrap(), 1);
    }

    #[test]
    fn sessions_end_with_role_change_and_password() {
        let mut s = Store::memory();
        let a = admin(&mut s, "alice");
        let _b = admin(&mut s, "bob");
        let mk = |s: &mut Store, tok: &str| {
            s.write(|tx| {
                insert_session(
                    tx,
                    &NewSession {
                        user_id: a,
                        token_sha256: tok,
                        csrf_sha256: "c",
                        expires_at: now() + 3600,
                        client_ip: "127.0.0.1",
                        user_agent: "t",
                    },
                )
            })
            .unwrap()
        };
        let s1 = mk(&mut s, "t1");
        let s2 = mk(&mut s, "t2");
        assert_eq!(s.active_sessions(a).unwrap(), 2);
        s.write(|tx| set_user_password(tx, a, "new", Some(s1)))
            .unwrap();
        assert!(
            s.session_by_token("t1")
                .unwrap()
                .unwrap()
                .revoked_at
                .is_none()
        );
        assert!(
            s.session_by_token("t2")
                .unwrap()
                .unwrap()
                .revoked_at
                .is_some()
        );
        let _ = s2;
        s.write(|tx| set_user_role(tx, a, Role::Viewer)).unwrap();
        assert!(
            s.session_by_token("t1")
                .unwrap()
                .unwrap()
                .revoked_at
                .is_some()
        );
    }

    #[test]
    fn idempotency_keys_are_per_actor() {
        let mut s = Store::memory();
        let alice = Actor {
            kind: "user",
            id: Some(1),
            name: "alice".into(),
        };
        let bob = Actor {
            kind: "user",
            id: Some(2),
            name: "bob".into(),
        };
        fn op(a: &Actor) -> NewOperation<'_> {
            NewOperation {
                actor: a,
                idempotency_key: "k1",
                request_sha256: "r",
                kind: "apply",
                base_revision: 1,
                candidate_sha256: "c",
            }
        }
        s.write(|tx| insert_operation(tx, &op(&alice))).unwrap();
        s.write(|tx| insert_operation(tx, &op(&bob))).unwrap();
        assert!(s.write(|tx| insert_operation(tx, &op(&alice))).is_err());
        let found = s
            .write(|tx| operation_by_key_tx(tx, &alice, "k1"))
            .unwrap()
            .unwrap();
        assert_eq!(found.state, OpState::Prepared);
        assert_eq!(s.unfinished_operations().unwrap().len(), 2);
    }

    #[test]
    fn retention_keeps_newest_and_running_revision() {
        let mut s = Store::memory();
        for i in 0..30 {
            let sha = if i == 29 { "running" } else { "old" };
            s.write(|tx| insert_revision(tx, sha, "api", "user:a", None, &format!("v{i}")))
                .unwrap();
        }
        let p = s.prune(0, 10).unwrap();
        assert_eq!(p.revision_contents, 20);
        assert!(s.revision(30).unwrap().unwrap().content.is_some());
        assert!(s.revision(21).unwrap().unwrap().content.is_some());
        assert!(s.revision(20).unwrap().unwrap().content.is_none());
        let latest = s.revisions(None, 5).unwrap();
        assert_eq!(latest.len(), 5);
        assert!(latest[0].content_available);
    }

    #[test]
    fn retention_is_bounded_when_a_configuration_comes_back() {
        // Two configurations in turn (an edit and its rollback), as in the 24-hour soak:
        // only the newest `keep` revisions keep their text, whichever is running.
        let mut s = Store::memory();
        for i in 0..100 {
            let sha = if i % 2 == 0 { "a" } else { "b" };
            s.write(|tx| insert_revision(tx, sha, "api", "user:a", None, sha))
                .unwrap();
            if i % 7 == 6 {
                s.prune(0, 10).unwrap();
                let kept: i64 = s
                    .conn()
                    .query_row(
                        "SELECT count(*) FROM revisions WHERE content IS NOT NULL",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(kept, (i + 1).min(10), "after {} revisions", i + 1);
            }
        }
        assert!(s.revision(100).unwrap().unwrap().content.is_some());
    }

    #[test]
    fn audit_round_trip_and_prune() {
        let mut s = Store::memory();
        let actor = Actor::system();
        s.audit(&Audit {
            actor: &actor,
            action: "test",
            target: "x",
            outcome: "ok",
            client_ip: "",
            detail: serde_json::json!({"n": 1}),
        })
        .unwrap();
        let r = s.audit_records(None, 10).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].detail["n"], 1);
        assert_eq!(s.prune(now() + 10, 10).unwrap().audit, 1);
    }

    fn note(s: &mut Store, action: &str) {
        s.audit(&Audit {
            actor: &Actor {
                kind: "system",
                id: None,
                name: "conduit".into(),
            },
            action,
            target: "",
            outcome: "ok",
            client_ip: "",
            detail: serde_json::json!({}),
        })
        .unwrap();
    }

    #[test]
    fn audit_ids_keep_rising_after_retention_empties_the_table() {
        // A schema 2 database whose audit table retention has just emptied.
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..2] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 2).unwrap();
        let mut s = Store { conn };
        for a in ["a.one", "a.two", "a.three"] {
            note(&mut s, a);
        }
        let mut s = Store::init(s.conn).unwrap();
        assert_eq!(s.schema_version().unwrap(), 3);
        let kept = s.audit_after(0, 10).unwrap();
        assert_eq!(kept.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(kept[1].action, "a.two");
        s.set_export_cursor("siem", 3).unwrap();
        assert_eq!(s.prune(now() + 10, 10).unwrap().audit, 3);
        note(&mut s, "b.one");
        let next = s.audit_after(s.export_cursor("siem").unwrap(), 10).unwrap();
        assert_eq!(next.len(), 1, "a record after the mark is never skipped");
        assert_eq!(next[0].id, 4);
        assert_eq!(s.audit_count_after(3).unwrap(), 1);
    }

    #[test]
    fn export_cursor_never_moves_back() {
        let mut s = Store::memory();
        assert_eq!(s.export_cursor("siem").unwrap(), 0);
        s.set_export_cursor("siem", 40).unwrap();
        s.set_export_cursor("siem", 25).unwrap();
        assert_eq!(s.export_cursor("siem").unwrap(), 40);
        s.set_export_cursor("siem", 41).unwrap();
        assert_eq!(s.export_cursor("siem").unwrap(), 41);
        assert_eq!(s.export_cursor("archive").unwrap(), 0);
        for i in 0..5 {
            note(&mut s, &format!("x.{i}"));
        }
        let page = s.audit_after(2, 2).unwrap();
        assert_eq!(page.iter().map(|r| r.id).collect::<Vec<_>>(), [3, 4]);
    }
}
