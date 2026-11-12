//! Login, sessions and API tokens.
//!
//! Password checks are bounded: at most [HASH_SLOTS] run at once, a bounded number wait,
//! and repeated failures per username and per client address are slowed down
//! exponentially. Unknown usernames cost the same work as known ones.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::coordinator::Refusal;
use super::crypto;
use super::store::{self, Actor, NewSession, Role, Store};
use crate::config::ManagementSection;

pub const SESSION_COOKIE_TLS: &str = "__Host-conduit_session";
pub const SESSION_COOKIE_PLAIN: &str = "conduit_session";
pub const TOKEN_PREFIX: &str = "cdt_";
const SESSION_PREFIX: &str = "cds_";

/// Password hashes computed at once (each takes ~19 MiB and tens of milliseconds).
pub const HASH_SLOTS: usize = 2;
/// Logins allowed to wait for a slot; more are refused at once.
const MAX_WAITING: usize = 32;

const WINDOW: Duration = Duration::from_secs(15 * 60);
const USER_FREE_FAILURES: u32 = 5;
const IP_FREE_FAILURES: u32 = 20;
const MAX_LOCK: Duration = Duration::from_secs(15 * 60);
const MAX_TRACKED: usize = 10_000;

struct Failures {
    count: u32,
    first: Instant,
    locked_until: Option<Instant>,
}

#[derive(Default)]
struct Throttle {
    entries: HashMap<String, Failures>,
}

impl Throttle {
    fn retry_after(&mut self, key: &str, now: Instant) -> Option<Duration> {
        let e = self.entries.get(key)?;
        if now.duration_since(e.first) > WINDOW && e.locked_until.is_none_or(|t| t <= now) {
            self.entries.remove(key);
            return None;
        }
        e.locked_until.filter(|&t| t > now).map(|t| t - now)
    }

    fn fail(&mut self, key: String, free: u32, now: Instant) {
        if self.entries.len() >= MAX_TRACKED && !self.entries.contains_key(&key) {
            self.entries.retain(|_, e| {
                now.duration_since(e.first) <= WINDOW || e.locked_until.is_some_and(|t| t > now)
            });
            if self.entries.len() >= MAX_TRACKED {
                // Still full: forget the oldest window rather than growing without bound.
                if let Some(oldest) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, e)| e.first)
                    .map(|(k, _)| k.clone())
                {
                    self.entries.remove(&oldest);
                }
            }
        }
        let e = self.entries.entry(key).or_insert(Failures {
            count: 0,
            first: now,
            locked_until: None,
        });
        if now.duration_since(e.first) > WINDOW {
            *e = Failures {
                count: 0,
                first: now,
                locked_until: None,
            };
        }
        e.count += 1;
        if e.count >= free {
            let exp = (e.count - free).min(20);
            let lock = Duration::from_secs(1u64 << exp).min(MAX_LOCK);
            e.locked_until = Some(now + lock);
        }
    }

    fn succeed(&mut self, key: &str) {
        self.entries.remove(key);
    }
}

pub struct Auth {
    throttle: Mutex<Throttle>,
    hashing: tokio::sync::Semaphore,
    waiting: AtomicUsize,
}

impl Default for Auth {
    fn default() -> Self {
        Auth {
            throttle: Mutex::new(Throttle::default()),
            hashing: tokio::sync::Semaphore::new(HASH_SLOTS),
            waiting: AtomicUsize::new(0),
        }
    }
}

/// An authenticated caller.
#[derive(Clone, Debug)]
pub struct Identity {
    pub actor: Actor,
    pub role: Role,
    pub username: Option<String>,
    pub session: Option<SessionRef>,
    pub expires_at: Option<i64>,
    /// An account of the OpenID Connect provider (no password here, role from its claims).
    pub sso: bool,
}

#[derive(Clone, Debug)]
pub struct SessionRef {
    pub id: i64,
    pub csrf_sha256: String,
    /// The token to send in `X-CSRF-Token` (derived, see [csrf_for]).
    pub csrf_token: String,
}

/// Credentials found on a request.
pub enum Credential {
    None,
    Session(String),
    Bearer(String),
    /// Something that is not a valid credential (a malformed Authorization header).
    Invalid,
}

#[derive(Serialize)]
pub struct LoginOk {
    #[serde(skip)]
    pub token: String,
    pub csrf_token: String,
    pub username: String,
    pub role: Role,
    pub expires_at: i64,
}

fn unauthorized(msg: &str) -> Refusal {
    Refusal::new(401, "unauthorized", msg)
}

/// Resolve a credential against the database. `Ok(None)` is an anonymous caller; an expired,
/// revoked or unknown credential is refused rather than treated as anonymous.
pub fn identify(
    db: &Store,
    settings: &ManagementSection,
    cred: &Credential,
) -> Result<Option<Identity>, Refusal> {
    let now = store::now();
    match cred {
        Credential::None => Ok(None),
        Credential::Invalid => Err(unauthorized("malformed credentials")),
        Credential::Session(token) => {
            if !token.starts_with(SESSION_PREFIX) || token.len() > 128 {
                return Err(unauthorized("invalid session"));
            }
            let s = db
                .session_by_token(&crypto::sha256_hex(token.as_bytes()))?
                .ok_or_else(|| unauthorized("invalid session"))?;
            let idle = settings.session_idle_timeout.0.as_secs() as i64;
            if s.revoked_at.is_some() || s.expires_at <= now || now - s.last_seen_at > idle {
                return Err(unauthorized("session expired"));
            }
            let user = db
                .user(s.user_id)?
                .filter(|u| !u.disabled)
                .ok_or_else(|| unauthorized("session expired"))?;
            db.touch_session(s.id, s.last_seen_at)?;
            Ok(Some(Identity {
                actor: Actor {
                    kind: "user",
                    id: Some(user.id),
                    name: user.username.clone(),
                },
                role: user.role,
                sso: user.kind == "oidc",
                username: Some(user.username),
                session: Some(SessionRef {
                    id: s.id,
                    csrf_sha256: s.csrf_sha256,
                    csrf_token: csrf_for(token),
                }),
                expires_at: Some(s.expires_at.min(s.last_seen_at.max(now) + idle)),
            }))
        }
        Credential::Bearer(token) => {
            if !token.starts_with(TOKEN_PREFIX) || token.len() > 128 {
                return Err(unauthorized("invalid token"));
            }
            let t = db
                .token_by_hash(&crypto::sha256_hex(token.as_bytes()))?
                .ok_or_else(|| unauthorized("invalid token"))?;
            if t.revoked_at.is_some() || t.expires_at.is_some_and(|e| e <= now) {
                return Err(unauthorized("token expired or revoked"));
            }
            db.touch_token(t.id, t.last_used_at)?;
            Ok(Some(Identity {
                actor: Actor {
                    kind: "token",
                    id: Some(t.id),
                    name: t.name.clone(),
                },
                role: t.role,
                username: None,
                session: None,
                expires_at: t.expires_at,
                sso: false,
            }))
        }
    }
}

/// The CSRF token of a session, derived from its secret token: the console can ask for it
/// again after a reload (it is never stored in the browser), and only a request that carries
/// the session cookie can learn it.
pub fn csrf_for(session_token: &str) -> String {
    use base64::Engine;
    let mut input = b"conduit-csrf\0".to_vec();
    input.extend_from_slice(session_token.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(openssl::sha::sha256(&input))
}

/// Whether the request's `X-CSRF-Token` belongs to its session.
pub fn csrf_ok(session: &SessionRef, header: Option<&str>) -> bool {
    header.is_some_and(|h| {
        crypto::ct_eq(
            crypto::sha256_hex(h.as_bytes()).as_bytes(),
            session.csrf_sha256.as_bytes(),
        )
    })
}

pub struct LoginAttempt<'a> {
    pub username: &'a str,
    pub password: &'a str,
    pub client_ip: &'a str,
    pub user_agent: &'a str,
}

pub enum LoginError {
    Refused(Refusal),
    /// Wrong username or password (one answer for both).
    BadCredentials {
        username: String,
    },
    Throttled(Duration),
}

impl Auth {
    fn throttled(&self, username: &str, ip: &str) -> Option<Duration> {
        let now = Instant::now();
        let mut t = self.throttle.lock().unwrap();
        let a = t.retry_after(&format!("u:{username}"), now);
        let b = t.retry_after(&format!("ip:{ip}"), now);
        a.max(b)
    }

    fn record(&self, username: &str, ip: &str, ok: bool) {
        let now = Instant::now();
        let mut t = self.throttle.lock().unwrap();
        if ok {
            t.succeed(&format!("u:{username}"));
        } else {
            t.fail(format!("u:{username}"), USER_FREE_FAILURES, now);
            t.fail(format!("ip:{ip}"), IP_FREE_FAILURES, now);
        }
    }

    /// Wait for a hashing slot, or refuse when too many logins are already waiting.
    pub async fn slot(&self) -> Result<tokio::sync::SemaphorePermit<'_>, Refusal> {
        if self.waiting.fetch_add(1, Ordering::AcqRel) >= MAX_WAITING {
            self.waiting.fetch_sub(1, Ordering::AcqRel);
            return Err(Refusal::new(
                503,
                "busy",
                "too many logins in progress; retry shortly",
            ));
        }
        let permit = tokio::time::timeout(Duration::from_secs(10), self.hashing.acquire()).await;
        self.waiting.fetch_sub(1, Ordering::AcqRel);
        match permit {
            Ok(Ok(p)) => Ok(p),
            _ => Err(Refusal::new(
                503,
                "busy",
                "too many logins in progress; retry shortly",
            )),
        }
    }

    /// Check a password and open a session. Runs blocking work (hashing, SQLite); the
    /// database is locked only around its reads and writes, never during hashing.
    pub fn login(
        &self,
        db: &Mutex<Store>,
        settings: &ManagementSection,
        a: &LoginAttempt,
    ) -> Result<LoginOk, LoginError> {
        let username = store::valid_username(a.username).unwrap_or_else(|_| a.username.to_string());
        if let Some(wait) = self.throttled(&username, a.client_ip) {
            return Err(LoginError::Throttled(wait));
        }
        if a.password.len() > crypto::MAX_PASSWORD || a.username.len() > 64 {
            crypto::dummy_verify("");
            self.record(&username, a.client_ip, false);
            return Err(LoginError::BadCredentials { username });
        }
        let lock = || db.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let user = lock()
            .user_by_name(&username)
            .map_err(|e| LoginError::Refused(e.into()))?;
        let Some(user) = user else {
            crypto::dummy_verify(a.password);
            self.record(&username, a.client_ip, false);
            return Err(LoginError::BadCredentials { username });
        };
        let ok = crypto::verify_password(a.password, &user.password_hash).unwrap_or(false);
        if !ok || user.disabled {
            self.record(&username, a.client_ip, false);
            return Err(LoginError::BadCredentials { username });
        }
        self.record(&username, a.client_ip, true);
        let rehash = crypto::needs_rehash(&user.password_hash)
            .then(|| crypto::hash_password(a.password).ok())
            .flatten();
        let (token, csrf, expires_at, _) = lock()
            .write(|tx| {
                if let Some(phc) = &rehash {
                    store::upgrade_password_hash(tx, user.id, phc)?;
                }
                open_session(
                    tx,
                    user.id,
                    settings.session_lifetime.0.as_secs() as i64,
                    a.client_ip,
                    a.user_agent,
                )
            })
            .map_err(|e| LoginError::Refused(e.into()))?;
        Ok(LoginOk {
            token,
            csrf_token: csrf,
            username: user.username,
            role: user.role,
            expires_at,
        })
    }
}

/// A new browser session: the secret token (for the cookie), its CSRF token, expiry and id.
pub fn open_session(
    tx: &rusqlite::Transaction,
    user_id: i64,
    lifetime_secs: i64,
    client_ip: &str,
    user_agent: &str,
) -> Result<(String, String, i64, i64), String> {
    let token = crypto::new_token(SESSION_PREFIX);
    let csrf = csrf_for(&token);
    let expires_at = store::now() + lifetime_secs;
    let id = store::insert_session(
        tx,
        &NewSession {
            user_id,
            token_sha256: &crypto::sha256_hex(token.as_bytes()),
            csrf_sha256: &crypto::sha256_hex(csrf.as_bytes()),
            expires_at,
            client_ip,
            user_agent: &user_agent.chars().take(256).collect::<String>(),
        },
    )?;
    Ok((token, csrf, expires_at, id))
}

/// Parse `Cookie:` for the session cookie.
pub fn session_cookie(header: &str, name: &str) -> Option<String> {
    header.split(';').find_map(|kv| {
        let (k, v) = kv.trim().split_once('=')?;
        (k == name).then(|| v.trim().to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_locks_after_free_failures_and_resets_on_success() {
        let mut t = Throttle::default();
        let now = Instant::now();
        for _ in 0..4 {
            t.fail("u:a".into(), 5, now);
            assert!(t.retry_after("u:a", now).is_none());
        }
        t.fail("u:a".into(), 5, now);
        assert_eq!(t.retry_after("u:a", now), Some(Duration::from_secs(1)));
        t.fail("u:a".into(), 5, now);
        assert_eq!(t.retry_after("u:a", now), Some(Duration::from_secs(2)));
        for _ in 0..30 {
            t.fail("u:a".into(), 5, now);
        }
        assert_eq!(t.retry_after("u:a", now), Some(MAX_LOCK));
        t.succeed("u:a");
        assert!(t.retry_after("u:a", now).is_none());
    }

    #[test]
    fn throttle_is_bounded() {
        let mut t = Throttle::default();
        let now = Instant::now();
        for i in 0..MAX_TRACKED + 100 {
            t.fail(format!("ip:{i}"), 20, now);
        }
        assert!(t.entries.len() <= MAX_TRACKED);
    }

    #[test]
    fn cookies() {
        assert_eq!(
            session_cookie("a=1; conduit_session=cds_x; b=2", "conduit_session").as_deref(),
            Some("cds_x")
        );
        assert_eq!(
            session_cookie("xconduit_session=1", "conduit_session"),
            None
        );
    }

    fn setup() -> (Mutex<Store>, ManagementSection) {
        let mut db = Store::memory();
        let phc = crypto::hash_password("correct horse battery").unwrap();
        db.write(|tx| store::insert_user(tx, "alice", Role::Admin, &phc))
            .unwrap();
        (Mutex::new(db), ManagementSection::default())
    }

    fn attempt<'a>(user: &'a str, pw: &'a str) -> LoginAttempt<'a> {
        LoginAttempt {
            username: user,
            password: pw,
            client_ip: "192.0.2.1",
            user_agent: "test",
        }
    }

    #[test]
    fn login_session_and_csrf() {
        let (db, settings) = setup();
        let auth = Auth::default();
        let ok = match auth.login(&db, &settings, &attempt("Alice", "correct horse battery")) {
            Ok(ok) => ok,
            Err(_) => panic!("login failed"),
        };
        assert_eq!(ok.username, "alice");
        let id = identify(
            &db.lock().unwrap(),
            &settings,
            &Credential::Session(ok.token.clone()),
        )
        .unwrap()
        .unwrap();
        assert_eq!(id.role, Role::Admin);
        let s = id.session.unwrap();
        assert!(csrf_ok(&s, Some(&ok.csrf_token)));
        assert!(!csrf_ok(&s, Some("nope")));
        assert!(!csrf_ok(&s, None));
        assert!(
            identify(
                &db.lock().unwrap(),
                &settings,
                &Credential::Session("cds_forged".into())
            )
            .is_err()
        );
        db.lock()
            .unwrap()
            .write(|tx| store::revoke_session(tx, s.id))
            .unwrap();
        assert!(
            identify(
                &db.lock().unwrap(),
                &settings,
                &Credential::Session(ok.token)
            )
            .is_err()
        );
    }

    #[test]
    fn wrong_and_unknown_users_look_the_same_and_throttle() {
        let (db, settings) = setup();
        let auth = Auth::default();
        for (u, p) in [
            ("alice", "wrong password!"),
            ("nobody", "whatever password"),
        ] {
            match auth.login(&db, &settings, &attempt(u, p)) {
                Err(LoginError::BadCredentials { .. }) => {}
                _ => panic!("expected bad credentials for {u}"),
            }
        }
        for _ in 0..5 {
            let _ = auth.login(&db, &settings, &attempt("alice", "wrong password!"));
        }
        assert!(matches!(
            auth.login(&db, &settings, &attempt("alice", "correct horse battery")),
            Err(LoginError::Throttled(_))
        ));
    }

    #[test]
    fn disabled_users_cannot_log_in_or_use_sessions() {
        let (db, settings) = setup();
        let auth = Auth::default();
        let Ok(ok) = auth.login(&db, &settings, &attempt("alice", "correct horse battery")) else {
            panic!()
        };
        let phc = crypto::hash_password("another password").unwrap();
        db.lock()
            .unwrap()
            .write(|tx| store::insert_user(tx, "bob", Role::Admin, &phc))
            .unwrap();
        db.lock()
            .unwrap()
            .write(|tx| store::set_user_disabled(tx, 1, true))
            .unwrap();
        assert!(
            identify(
                &db.lock().unwrap(),
                &settings,
                &Credential::Session(ok.token)
            )
            .is_err()
        );
        assert!(matches!(
            auth.login(&db, &settings, &attempt("alice", "correct horse battery")),
            Err(LoginError::BadCredentials { .. })
        ));
    }

    #[test]
    fn tokens() {
        let (db, settings) = setup();
        let tok = crypto::new_token(TOKEN_PREFIX);
        let sha = crypto::sha256_hex(tok.as_bytes());
        let id = db
            .lock()
            .unwrap()
            .write(|tx| store::insert_token(tx, "ci", Role::Viewer, &sha, "user:alice", None))
            .unwrap();
        let who = identify(
            &db.lock().unwrap(),
            &settings,
            &Credential::Bearer(tok.clone()),
        )
        .unwrap()
        .unwrap();
        assert_eq!((who.actor.kind, who.role), ("token", Role::Viewer));
        db.lock()
            .unwrap()
            .write(|tx| store::revoke_token(tx, id))
            .unwrap();
        assert!(identify(&db.lock().unwrap(), &settings, &Credential::Bearer(tok)).is_err());
        let expired = crypto::new_token(TOKEN_PREFIX);
        let sha = crypto::sha256_hex(expired.as_bytes());
        db.lock()
            .unwrap()
            .write(|tx| store::insert_token(tx, "old", Role::Admin, &sha, "x", Some(1)))
            .unwrap();
        assert!(identify(&db.lock().unwrap(), &settings, &Credential::Bearer(expired)).is_err());
    }
}
