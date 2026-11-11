//! The management HTTP API under `/api/v1` on the admin listener, and the guard that
//! protects the older operator endpoints once management is on.
//!
//! Every request is authorized on the backend. Browser sessions must send their CSRF token
//! on state-changing requests, and a present `Origin` must be the admin listener itself.

use std::sync::Arc;
use std::time::Duration;

use http::{HeaderValue, Method, Response, StatusCode, header};
use pingora::protocols::http::ServerSession;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::Management;
use super::auth::{self, Credential, Identity, LoginAttempt, LoginError};
use super::coordinator::{ChangeRequest, Coordinator, MAX_DOCUMENT, Refusal};
use super::crypto;
use super::redact;
use super::store::{self, Actor, Audit, Role};
use crate::config::MonitoringAccess;
use crate::units::Dur;

const SMALL_BODY: usize = 16 << 10;
const DOCUMENT_BODY: usize = MAX_DOCUMENT + (MAX_DOCUMENT / 2);
const MAX_PAGE: i64 = 500;

pub type Reply = Response<Vec<u8>>;

fn base(status: u16) -> http::response::Builder {
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR))
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::X_FRAME_OPTIONS, "DENY")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; frame-ancestors 'none'",
        )
}

pub fn json_reply(status: u16, value: &Value) -> Reply {
    let mut body = serde_json::to_vec_pretty(value).unwrap_or_default();
    body.push(b'\n');
    base(status)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::CONTENT_LENGTH, body.len())
        .body(body)
        .expect("valid response")
}

pub fn refusal(r: &Refusal) -> Reply {
    let mut v = json!({ "error": { "code": r.code, "message": r.message } });
    if let Some(d) = &r.detail {
        v["error"]["detail"] = d.clone();
    }
    let mut reply = json_reply(r.status, &v);
    if r.status == 401 {
        reply.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            HeaderValue::from_static("Bearer realm=\"conduit\""),
        );
    }
    reply
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| Refusal::unavailable(format!("internal error: {e}")))?
}

fn client_ip(session: &ServerSession) -> String {
    session
        .client_addr()
        .and_then(|a| a.as_inet())
        .map(|a| a.ip().to_string())
        .unwrap_or_default()
}

fn header_str<'a>(session: &'a ServerSession, name: &str) -> Option<&'a str> {
    session
        .req_header()
        .headers
        .get(name)
        .and_then(|v| v.to_str().ok())
}

fn cookie_name(m: &Management) -> &'static str {
    if m.tls {
        auth::SESSION_COOKIE_TLS
    } else {
        auth::SESSION_COOKIE_PLAIN
    }
}

fn credential(m: &Management, session: &ServerSession) -> Credential {
    let headers = &session.req_header().headers;
    if let Some(v) = headers.get(header::AUTHORIZATION) {
        return match v.to_str().ok().and_then(|s| s.strip_prefix("Bearer ")) {
            Some(t) if !t.trim().is_empty() => Credential::Bearer(t.trim().to_string()),
            _ => Credential::Invalid,
        };
    }
    let name = cookie_name(m);
    for v in headers.get_all(header::COOKIE) {
        if let Some(t) = v.to_str().ok().and_then(|c| auth::session_cookie(c, name)) {
            return Credential::Session(t);
        }
    }
    Credential::None
}

async fn read_body(session: &mut ServerSession, limit: usize) -> Result<Vec<u8>, Refusal> {
    let too_large = || Refusal::new(413, "too_large", format!("request body over {limit} bytes"));
    if let Some(n) = header_str(session, "content-length").and_then(|v| v.parse::<usize>().ok())
        && n > limit
    {
        session.set_keepalive(None);
        return Err(too_large());
    }
    let mut body = Vec::new();
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(30), session.read_request_body())
            .await
            .map_err(|_| Refusal::new(408, "timeout", "request body too slow"))?
            .map_err(|e| Refusal::new(400, "bad_request", format!("request body: {e}")))?;
        let Some(chunk) = chunk else {
            return Ok(body);
        };
        if body.len() + chunk.len() > limit {
            session.set_keepalive(None);
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
}

fn parse_json<T: DeserializeOwned>(body: &[u8]) -> Result<T, Refusal> {
    serde_json::from_slice(body)
        .map_err(|e| Refusal::new(400, "bad_request", format!("invalid JSON body: {e}")))
}

/// `Origin`, when sent, must be this listener: a page elsewhere cannot drive the API.
fn same_origin(m: &Management, session: &ServerSession) -> Result<(), Refusal> {
    let Some(origin) = header_str(session, "origin") else {
        return Ok(());
    };
    let host = session
        .req_header()
        .headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let scheme = if m.tls { "https" } else { "http" };
    if host.is_empty() || !origin.eq_ignore_ascii_case(&format!("{scheme}://{host}")) {
        return Err(Refusal::new(
            403,
            "cross_origin",
            "cross-origin request refused",
        ));
    }
    Ok(())
}

fn need_json(session: &ServerSession) -> Result<(), Refusal> {
    let ok = header_str(session, "content-type").is_some_and(|ct| {
        ct.split(';')
            .next()
            .is_some_and(|t| t.trim().eq_ignore_ascii_case("application/json"))
    });
    if ok {
        Ok(())
    } else {
        Err(Refusal::new(
            415,
            "unsupported_media_type",
            "send the body as application/json",
        ))
    }
}

fn state_changing(method: &Method) -> bool {
    !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// The `Host` header must name this listener by address, `localhost` or an allowed name:
/// a hostile page that rebinds its own name to this address is refused before anything.
pub fn host_allowed(m: &Management, session: &ServerSession) -> Result<(), Refusal> {
    let host = session
        .req_header()
        .headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| session.req_header().uri.host())
        .unwrap_or_default();
    // Strip the port; an IPv6 literal keeps its brackets until here.
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    };
    let ok = !name.is_empty()
        && (name.parse::<std::net::IpAddr>().is_ok()
            || name.eq_ignore_ascii_case("localhost")
            || m.settings
                .allowed_hosts
                .iter()
                .any(|h| h.eq_ignore_ascii_case(name)));
    if ok {
        Ok(())
    } else {
        Err(Refusal::new(
            421,
            "host_not_allowed",
            "this Host is not allowed for management (see admin.management.allowed_hosts)",
        ))
    }
}

/// The caller, refused when the credentials are bad, the role is too low, or a browser
/// session sends a state-changing request without its CSRF token.
async fn authorize(
    m: &Arc<Management>,
    session: &ServerSession,
    need: Role,
) -> Result<Identity, Refusal> {
    let c = m.ready()?.clone();
    let cred = credential(m, session);
    let settings = m.settings.clone();
    let id = blocking(move || {
        let db =
            c.db.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        auth::identify(&db, &settings, &cred)
    })
    .await?
    .ok_or_else(|| Refusal::new(401, "unauthorized", "log in or send an API token"))?;
    if state_changing(&session.req_header().method) {
        same_origin(m, session)?;
        if let Some(s) = &id.session
            && !auth::csrf_ok(s, header_str(session, "x-csrf-token"))
        {
            return Err(Refusal::new(403, "csrf", "missing or wrong X-CSRF-Token"));
        }
    }
    if id.role < need {
        return Err(Refusal::new(
            403,
            "forbidden",
            format!("this needs the {} role", need.as_str()),
        ));
    }
    Ok(id)
}

/// Guard for `/metrics`, `/healthz`, `/status` and `/cache/purge` once management is on.
/// `None`: go ahead; `Some`: the refusal to send.
pub async fn guard_legacy(
    m: &Arc<Management>,
    session: &ServerSession,
) -> Option<(Reply, Option<Identity>)> {
    let path = session.req_header().uri.path();
    let need = match path {
        "/metrics" | "/healthz" if m.settings.monitoring == MonitoringAccess::Open => return None,
        "/metrics" | "/healthz" | "/status" | "/cache/purge"
            if host_allowed(m, session).is_err() =>
        {
            return host_allowed(m, session).err().map(|r| (refusal(&r), None));
        }
        "/metrics" | "/healthz" | "/status" => Role::Viewer,
        "/cache/purge" => Role::Admin,
        _ => return None,
    };
    match authorize(m, session, need).await {
        Ok(id) => {
            if path == "/cache/purge" {
                // Allowed; the caller audits the outcome.
                return Some((Response::new(Vec::new()), Some(id)));
            }
            None
        }
        Err(r) => Some((refusal(&r), None)),
    }
}

pub async fn audit_purge(
    m: &Arc<Management>,
    id: &Identity,
    ip: String,
    query: String,
    status: u16,
) {
    let Ok(c) = m.ready() else { return };
    let c = c.clone();
    let actor = id.actor.clone();
    let _ = blocking(move || {
        c.db.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .audit(&Audit {
                actor: &actor,
                action: "cache.purge",
                target: &query,
                outcome: if status < 300 { "ok" } else { "failed" },
                client_ip: &ip,
                detail: json!({ "status": status }),
            })
            .map_err(Refusal::from)
    })
    .await;
}

fn query_param(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == name).then(|| v.to_string())
    })
}

fn page(query: &str) -> Result<(Option<i64>, i64), Refusal> {
    let num = |name: &str| -> Result<Option<i64>, Refusal> {
        query_param(query, name)
            .map(|v| {
                v.parse::<i64>().map_err(|_| {
                    Refusal::new(400, "bad_request", format!("{name} must be a number"))
                })
            })
            .transpose()
    };
    let limit = num("limit")?.unwrap_or(50).clamp(1, MAX_PAGE);
    Ok((num("before")?, limit))
}

fn id_segment(s: &str) -> Result<i64, Refusal> {
    s.parse::<i64>()
        .ok()
        .filter(|&n| n > 0)
        .ok_or_else(|| Refusal::new(404, "not_found", "no such resource"))
}

fn identity_json(id: &Identity) -> Value {
    json!({
        "authenticated": true,
        "kind": id.actor.kind,
        "name": id.actor.name,
        "role": id.role,
        "expires_at": id.expires_at,
        "session": id.session.is_some(),
    })
}

/// Handle `/api/v1/…`.
pub async fn handle(m: &Arc<Management>, session: &mut ServerSession) -> Reply {
    if let Err(r) = host_allowed(m, session) {
        session.set_keepalive(None);
        return refusal(&r);
    }
    match route(m, session).await {
        Ok(r) => r,
        Err(r) => refusal(&r),
    }
}

async fn route(m: &Arc<Management>, session: &mut ServerSession) -> Result<Reply, Refusal> {
    let method = session.req_header().method.clone();
    let path = session.req_header().uri.path().to_string();
    let query = session.req_header().uri.query().unwrap_or("").to_string();
    let rest = path.strip_prefix("/api/v1").unwrap_or("");
    let segs: Vec<&str> = rest.trim_start_matches('/').split('/').collect();
    let ip = client_ip(session);
    let not_allowed = || Refusal::new(405, "method_not_allowed", "method not allowed here");
    match (segs.as_slice(), &method) {
        (["auth", "session"], &Method::GET) => auth_session(m, session).await,
        (["auth", "login"], &Method::POST) => login(m, session, ip).await,
        (["auth", "logout"], &Method::POST) => logout(m, session, ip).await,
        (["auth", "password"], &Method::POST) => change_password(m, session, ip).await,
        (["config"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            config_state(m).await
        }
        (["config", "validate"], &Method::POST) => {
            authorize(m, session, Role::Viewer).await?;
            need_json(session)?;
            let body: DocumentBody = parse_json(&read_body(session, DOCUMENT_BODY).await?)?;
            // Compiling a candidate loads certificates and builds pools: bounded like logins.
            let _slot = m.auth.slot().await?;
            let c = m.ready()?.clone();
            let v = blocking(move || c.validate(body.base_revision, &body.document)).await?;
            Ok(json_reply(200, &json!(v)))
        }
        (["config", "apply"], &Method::POST) => {
            let id = authorize(m, session, Role::Admin).await?;
            need_json(session)?;
            let key = idempotency_key(session)?;
            let body: DocumentBody = parse_json(&read_body(session, DOCUMENT_BODY).await?)?;
            let _slot = m.auth.slot().await?;
            let c = m.ready()?.clone();
            let r = blocking(move || {
                c.change(&ChangeRequest {
                    actor: &id.actor,
                    client_ip: &ip,
                    idempotency_key: &key,
                    base_revision: body.base_revision,
                    document: &body.document,
                    kind: "apply",
                })
            })
            .await?;
            Ok(json_reply(200, &json!(r)))
        }
        (["revisions"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let (before, limit) = page(&query)?;
            let c = m.ready()?.clone();
            let list =
                blocking(move || lock(&c).revisions(before, limit).map_err(Refusal::from)).await?;
            Ok(json_reply(200, &json!({ "revisions": list })))
        }
        (["revisions", id], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let id = id_segment(id)?;
            let c = m.ready()?.clone();
            blocking(move || revision(&c, id)).await
        }
        (["revisions", id, "rollback"], &Method::POST) => {
            let who = authorize(m, session, Role::Admin).await?;
            need_json(session)?;
            let target = id_segment(id)?;
            let key = idempotency_key(session)?;
            let body: BaseBody = parse_json(&read_body(session, SMALL_BODY).await?)?;
            let _slot = m.auth.slot().await?;
            let c = m.ready()?.clone();
            let r = blocking(move || c.rollback(&who.actor, &ip, &key, target, body.base_revision))
                .await?;
            Ok(json_reply(200, &json!(r)))
        }
        (["operations", id], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let id = id_segment(id)?;
            let c = m.ready()?.clone();
            let op = blocking(move || lock(&c).operation(id).map_err(Refusal::from)).await?;
            match op {
                Some(op) => Ok(json_reply(200, &json!(op))),
                None => Err(Refusal::new(404, "not_found", "no such operation")),
            }
        }
        (["users"], &Method::GET) => {
            authorize(m, session, Role::Admin).await?;
            let c = m.ready()?.clone();
            let users = blocking(move || lock(&c).users().map_err(Refusal::from)).await?;
            Ok(json_reply(200, &json!({ "users": users })))
        }
        (["users"], &Method::POST) => {
            let who = authorize(m, session, Role::Admin).await?;
            need_json(session)?;
            let body: NewUser = parse_json(&read_body(session, SMALL_BODY).await?)?;
            let _slot = m.auth.slot().await?;
            let c = m.ready()?.clone();
            blocking(move || create_user(&c, &who.actor, &ip, body)).await
        }
        (["users", id], m2) if *m2 == Method::PATCH => {
            let who = authorize(m, session, Role::Admin).await?;
            need_json(session)?;
            let id = id_segment(id)?;
            let body: UserPatch = parse_json(&read_body(session, SMALL_BODY).await?)?;
            let _slot = if body.password.is_some() {
                Some(m.auth.slot().await?)
            } else {
                None
            };
            let c = m.ready()?.clone();
            blocking(move || patch_user(&c, &who, &ip, id, body)).await
        }
        (["tokens"], &Method::GET) => {
            authorize(m, session, Role::Admin).await?;
            let c = m.ready()?.clone();
            let tokens = blocking(move || lock(&c).tokens().map_err(Refusal::from)).await?;
            Ok(json_reply(200, &json!({ "tokens": tokens })))
        }
        (["tokens"], &Method::POST) => {
            let who = authorize(m, session, Role::Admin).await?;
            need_json(session)?;
            let body: NewToken = parse_json(&read_body(session, SMALL_BODY).await?)?;
            let c = m.ready()?.clone();
            blocking(move || create_token(&c, &who.actor, &ip, body)).await
        }
        (["tokens", id], &Method::DELETE) => {
            let who = authorize(m, session, Role::Admin).await?;
            let id = id_segment(id)?;
            let c = m.ready()?.clone();
            blocking(move || revoke_token(&c, &who.actor, &ip, id)).await
        }
        (["audit"], &Method::GET) => {
            authorize(m, session, Role::Admin).await?;
            let (before, limit) = page(&query)?;
            let c = m.ready()?.clone();
            let list =
                blocking(move || lock(&c).audit_records(before, limit).map_err(Refusal::from))
                    .await?;
            Ok(json_reply(200, &json!({ "audit": list })))
        }
        (
            ["auth", "session" | "login" | "logout" | "password"]
            | ["config"]
            | ["config", "validate" | "apply"]
            | ["revisions"]
            | ["revisions", _]
            | ["revisions", _, "rollback"]
            | ["operations", _]
            | ["users"]
            | ["users", _]
            | ["tokens"]
            | ["tokens", _]
            | ["audit"],
            _,
        ) => Err(not_allowed()),
        _ => Err(Refusal::new(404, "not_found", "no such endpoint")),
    }
}

fn lock(c: &Coordinator) -> std::sync::MutexGuard<'_, store::Store> {
    c.db.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn idempotency_key(session: &ServerSession) -> Result<String, Refusal> {
    let key = header_str(session, "idempotency-key")
        .ok_or_else(|| {
            Refusal::new(
                400,
                "idempotency_key_required",
                "send an Idempotency-Key header",
            )
        })?
        .to_string();
    super::coordinator::valid_idempotency_key(&key)?;
    Ok(key)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentBody {
    base_revision: i64,
    document: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BaseBody {
    base_revision: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginBody {
    username: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordBody {
    current_password: String,
    new_password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewUser {
    username: String,
    role: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserPatch {
    role: Option<String>,
    disabled: Option<bool>,
    password: Option<String>,
    #[serde(default)]
    revoke_sessions: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewToken {
    name: String,
    role: String,
    expires_in: Option<Dur>,
}

async fn auth_session(m: &Arc<Management>, session: &ServerSession) -> Result<Reply, Refusal> {
    let c = m.ready()?.clone();
    let cred = credential(m, session);
    let settings = m.settings.clone();
    let (id, setup) = blocking(move || {
        let db = lock(&c);
        // A bad or expired credential reads as logged out here, so the UI can show login.
        let id = auth::identify(&db, &settings, &cred).ok().flatten();
        Ok((id, db.user_count()? == 0))
    })
    .await?;
    Ok(json_reply(
        200,
        &match id {
            Some(id) => identity_json(&id),
            None => json!({ "authenticated": false, "setup_required": setup }),
        },
    ))
}

fn session_cookie(m: &Management, value: &str, max_age: i64) -> HeaderValue {
    let secure = if m.tls { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}",
        cookie_name(m)
    ))
    .expect("cookie is ASCII")
}

async fn login(
    m: &Arc<Management>,
    session: &mut ServerSession,
    ip: String,
) -> Result<Reply, Refusal> {
    same_origin(m, session)?;
    need_json(session)?;
    let body: LoginBody = parse_json(&read_body(session, SMALL_BODY).await?)?;
    let ua = header_str(session, "user-agent").unwrap_or("").to_string();
    let _slot = m.auth.slot().await?;
    let c = m.ready()?.clone();
    let m2 = m.clone();
    let result = blocking(move || {
        if lock(&c).user_count()? == 0 {
            return Err(Refusal::new(
                409,
                "setup_required",
                "no account exists yet; create the first administrator with `conduit manage user add`",
            ));
        }
        let attempt = LoginAttempt {
            username: &body.username,
            password: &body.password,
            client_ip: &ip,
            user_agent: &ua,
        };
        let r = m2.auth.login(&c.db, &m2.settings, &attempt);
        let shown: String = body.username.chars().take(64).collect();
        let (outcome, actor, detail) = match &r {
            Ok(ok) => ("ok", Actor { kind: "user", id: None, name: ok.username.clone() }, json!({})),
            Err(LoginError::BadCredentials { username }) => (
                "failed",
                Actor { kind: "anonymous", id: None, name: username.chars().take(64).collect() },
                json!({ "reason": "bad credentials" }),
            ),
            Err(LoginError::Throttled(d)) => (
                "denied",
                Actor { kind: "anonymous", id: None, name: shown.clone() },
                json!({ "reason": "throttled", "retry_after": d.as_secs() }),
            ),
            Err(LoginError::Refused(e)) => (
                "failed",
                Actor { kind: "anonymous", id: None, name: shown.clone() },
                json!({ "reason": e.message }),
            ),
        };
        lock(&c).audit(&Audit {
            actor: &actor,
            action: "auth.login",
            target: &format!("user:{}", actor.name),
            outcome,
            client_ip: &ip,
            detail,
        })?;
        Ok(r)
    })
    .await?;
    match result {
        Ok(ok) => {
            let max_age = ok.expires_at - store::now();
            let mut reply = json_reply(
                200,
                &json!({
                    "authenticated": true,
                    "username": ok.username,
                    "role": ok.role,
                    "csrf_token": ok.csrf_token,
                    "expires_at": ok.expires_at,
                }),
            );
            reply
                .headers_mut()
                .insert(header::SET_COOKIE, session_cookie(m, &ok.token, max_age));
            Ok(reply)
        }
        Err(LoginError::BadCredentials { .. }) => Err(Refusal::new(
            401,
            "bad_credentials",
            "wrong username or password",
        )),
        Err(LoginError::Throttled(d)) => {
            let secs = d.as_secs().max(1);
            let mut reply = refusal(&Refusal::new(
                429,
                "too_many_attempts",
                format!("too many failed logins; retry in {secs}s"),
            ));
            reply
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from(secs));
            Ok(reply)
        }
        Err(LoginError::Refused(r)) => Err(r),
    }
}

async fn logout(
    m: &Arc<Management>,
    session: &ServerSession,
    ip: String,
) -> Result<Reply, Refusal> {
    let id = authorize(m, session, Role::Viewer).await?;
    let Some(s) = id.session.clone() else {
        return Err(Refusal::new(
            400,
            "bad_request",
            "logout ends browser sessions; revoke tokens instead",
        ));
    };
    let c = m.ready()?.clone();
    blocking(move || {
        let mut db = lock(&c);
        db.write(|tx| {
            store::revoke_session(tx, s.id)?;
            store::audit_tx(
                tx,
                &Audit {
                    actor: &id.actor,
                    action: "auth.logout",
                    target: &format!("session:{}", s.id),
                    outcome: "ok",
                    client_ip: &ip,
                    detail: json!({}),
                },
            )
        })
        .map_err(Refusal::from)
    })
    .await?;
    let mut reply = json_reply(200, &json!({ "authenticated": false }));
    reply
        .headers_mut()
        .insert(header::SET_COOKIE, session_cookie(m, "", 0));
    Ok(reply)
}

async fn change_password(
    m: &Arc<Management>,
    session: &mut ServerSession,
    ip: String,
) -> Result<Reply, Refusal> {
    let id = authorize(m, session, Role::Viewer).await?;
    need_json(session)?;
    let (Some(s), Some(user_id)) = (id.session.clone(), id.actor.id) else {
        return Err(Refusal::new(
            400,
            "bad_request",
            "only a logged-in user changes their password",
        ));
    };
    let body: PasswordBody = parse_json(&read_body(session, SMALL_BODY).await?)?;
    crypto::check_password_policy(&body.new_password)
        .map_err(|e| Refusal::new(422, "weak_password", e))?;
    let _slot = m.auth.slot().await?;
    let c = m.ready()?.clone();
    blocking(move || {
        let mut db = lock(&c);
        let user = db
            .user(user_id)?
            .ok_or_else(|| Refusal::new(401, "unauthorized", "no such user"))?;
        if !crypto::verify_password(&body.current_password, &user.password_hash).unwrap_or(false) {
            db.audit(&Audit {
                actor: &id.actor,
                action: "auth.password",
                target: &format!("user:{}", user.username),
                outcome: "failed",
                client_ip: &ip,
                detail: json!({ "reason": "wrong current password" }),
            })?;
            return Err(Refusal::new(
                403,
                "bad_credentials",
                "the current password is wrong",
            ));
        }
        let phc = crypto::hash_password(&body.new_password)?;
        db.write(|tx| {
            store::set_user_password(tx, user_id, &phc, Some(s.id))?;
            store::audit_tx(
                tx,
                &Audit {
                    actor: &id.actor,
                    action: "auth.password",
                    target: &format!("user:{}", user.username),
                    outcome: "ok",
                    client_ip: &ip,
                    detail: json!({ "other_sessions_revoked": true }),
                },
            )
        })?;
        Ok(json_reply(200, &json!({ "changed": true })))
    })
    .await
}

async fn config_state(m: &Arc<Management>) -> Result<Reply, Refusal> {
    let c = m.ready()?.clone();
    let core = m.core().clone();
    let ownership = m.settings.config_ownership;
    blocking(move || {
        let shared = core.shared();
        let runtime = shared.runtime.load_full();
        let active_sha = crypto::hex(&runtime.config_sha256);
        let text = core.active_text().unwrap_or_default();
        let (latest, active) = {
            let db = lock(&c);
            (db.latest_revision()?, db.revision_by_sha(&active_sha)?)
        };
        let file_sha = std::fs::read(&shared.config_path)
            .map(|b| crypto::sha256_hex(&b))
            .ok();
        let pending = crate::config::parse(&text)
            .map(|cfg| crate::reload::pending_restart(&cfg, shared, &runtime))
            .unwrap_or_default();
        let (document, secrets) = redact::redact(&text).map_err(Refusal::unavailable)?;
        let reload = shared.last_reload.lock().unwrap().clone();
        Ok(json_reply(
            200,
            &json!({
                "revision": latest.as_ref().map(|r| r.id),
                "latest": latest,
                "active": {
                    "revision": active.as_ref().map(|r| r.id),
                    "sha256": active_sha,
                    "loaded_at": runtime.loaded_at.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
                },
                "file": {
                    "path": shared.config_path,
                    "sha256": file_sha,
                    "matches_active": file_sha.as_deref() == Some(active_sha.as_str()),
                },
                "in_sync": latest.as_ref().is_some_and(|r| r.sha256 == active_sha)
                    && file_sha.as_deref() == Some(active_sha.as_str()),
                "drift": *c.drift.lock().unwrap(),
                "last_reload": {
                    "ok": reload.ok,
                    "error": reload.error,
                },
                "ownership": format!("{ownership:?}").to_lowercase(),
                "pending_restart": pending,
                "redacted_secrets": secrets,
                "document": document,
            }),
        ))
    })
    .await
}

fn revision(c: &Coordinator, id: i64) -> Result<Reply, Refusal> {
    let db = lock(c);
    let rev = db
        .revision(id)?
        .ok_or_else(|| Refusal::new(404, "not_found", format!("no revision {id}")))?;
    let previous = db.revisions(Some(id), 1)?.into_iter().next();
    let prev_text = previous
        .as_ref()
        .and_then(|p| db.revision(p.id).ok().flatten())
        .and_then(|p| p.content);
    drop(db);
    let document = rev
        .content
        .as_deref()
        .map(|t| redact::redact(t).map(|(d, _)| d))
        .transpose()
        .map_err(Refusal::unavailable)?;
    let diff = match (&prev_text, &rev.content) {
        (Some(old), Some(new)) => Some(super::coordinator::diff(
            old,
            new,
            &format!("revision {}", previous.as_ref().map_or(0, |p| p.id)),
            &format!("revision {id}"),
        )),
        _ => None,
    };
    Ok(json_reply(
        200,
        &json!({
            "revision": rev,
            "document": document,
            "diff_from_previous": diff.as_ref().map(|d| &d.0),
            "secrets_changed": diff.as_ref().map(|d| d.1),
        }),
    ))
}

fn create_user(c: &Coordinator, actor: &Actor, ip: &str, body: NewUser) -> Result<Reply, Refusal> {
    let username =
        store::valid_username(&body.username).map_err(|e| Refusal::new(422, "invalid", e))?;
    let role = Role::parse(&body.role).map_err(|e| Refusal::new(422, "invalid", e))?;
    crypto::check_password_policy(&body.password)
        .map_err(|e| Refusal::new(422, "weak_password", e))?;
    let phc = crypto::hash_password(&body.password)?;
    let id = lock(c)
        .write(|tx| {
            let id = store::insert_user(tx, &username, role, &phc)?;
            store::audit_tx(
                tx,
                &Audit {
                    actor,
                    action: "user.create",
                    target: &format!("user:{username}"),
                    outcome: "ok",
                    client_ip: ip,
                    detail: json!({ "role": role }),
                },
            )?;
            Ok(id)
        })
        .map_err(|e| {
            Refusal::new(
                if e.contains("already exists") {
                    409
                } else {
                    503
                },
                "user_create_failed",
                e,
            )
        })?;
    let user = lock(c).user(id)?;
    Ok(json_reply(201, &json!(user)))
}

fn patch_user(
    c: &Coordinator,
    who: &Identity,
    ip: &str,
    id: i64,
    body: UserPatch,
) -> Result<Reply, Refusal> {
    let role = body
        .role
        .as_deref()
        .map(Role::parse)
        .transpose()
        .map_err(|e| Refusal::new(422, "invalid", e))?;
    let phc = match &body.password {
        Some(p) => {
            crypto::check_password_policy(p).map_err(|e| Refusal::new(422, "weak_password", e))?;
            Some(crypto::hash_password(p)?)
        }
        None => None,
    };
    let mut db = lock(c);
    let user = db
        .user(id)?
        .ok_or_else(|| Refusal::new(404, "not_found", "no such user"))?;
    let changes = json!({
        "role": role,
        "disabled": body.disabled,
        "password_reset": phc.is_some(),
        "sessions_revoked": body.revoke_sessions,
    });
    db.write(|tx| {
        if let Some(role) = role
            && role != user.role
        {
            store::set_user_role(tx, id, role)?;
        }
        if let Some(d) = body.disabled
            && d != user.disabled
        {
            store::set_user_disabled(tx, id, d)?;
        }
        if let Some(phc) = &phc {
            // An admin resetting their own password keeps the session doing it.
            let keep = who
                .session
                .as_ref()
                .filter(|_| who.actor.id == Some(id))
                .map(|s| s.id);
            store::set_user_password(tx, id, phc, keep)?;
        }
        if body.revoke_sessions {
            store::revoke_user_sessions(tx, id)?;
        }
        store::audit_tx(
            tx,
            &Audit {
                actor: &who.actor,
                action: "user.update",
                target: &format!("user:{}", user.username),
                outcome: "ok",
                client_ip: ip,
                detail: changes,
            },
        )
    })
    .map_err(|e| {
        let status = if e.contains("last enabled administrator") {
            409
        } else {
            503
        };
        Refusal::new(status, "user_update_failed", e)
    })?;
    let user = db.user(id)?;
    Ok(json_reply(200, &json!(user)))
}

fn create_token(
    c: &Coordinator,
    actor: &Actor,
    ip: &str,
    body: NewToken,
) -> Result<Reply, Refusal> {
    let name = body.name.trim().to_string();
    if name.is_empty() || name.len() > 64 || name.chars().any(char::is_control) {
        return Err(Refusal::new(
            422,
            "invalid",
            "token name must be 1 to 64 characters",
        ));
    }
    let role = Role::parse(&body.role).map_err(|e| Refusal::new(422, "invalid", e))?;
    let expires_at = match body.expires_in {
        Some(d) if d.0.is_zero() || d.0 > Duration::from_secs(5 * 365 * 86_400) => {
            return Err(Refusal::new(
                422,
                "invalid",
                "expires_in must be between 1s and 1825d",
            ));
        }
        Some(d) => Some(store::now() + d.0.as_secs() as i64),
        None => None,
    };
    let token = crypto::new_token(auth::TOKEN_PREFIX);
    let sha = crypto::sha256_hex(token.as_bytes());
    let id = lock(c).write(|tx| {
        let id = store::insert_token(tx, &name, role, &sha, &actor.label(), expires_at)?;
        store::audit_tx(
            tx,
            &Audit {
                actor,
                action: "token.create",
                target: &format!("token:{id}"),
                outcome: "ok",
                client_ip: ip,
                detail: json!({ "name": name, "role": role, "expires_at": expires_at }),
            },
        )?;
        Ok(id)
    })?;
    let meta = lock(c).token(id)?;
    Ok(json_reply(
        201,
        &json!({ "token": token, "metadata": meta }),
    ))
}

fn revoke_token(c: &Coordinator, actor: &Actor, ip: &str, id: i64) -> Result<Reply, Refusal> {
    let revoked = lock(c).write(|tx| {
        let r = store::revoke_token(tx, id)?;
        if r {
            store::audit_tx(
                tx,
                &Audit {
                    actor,
                    action: "token.revoke",
                    target: &format!("token:{id}"),
                    outcome: "ok",
                    client_ip: ip,
                    detail: json!({}),
                },
            )?;
        }
        Ok(r)
    })?;
    if !revoked {
        return Err(Refusal::new(404, "not_found", "no such active token"));
    }
    Ok(json_reply(200, &json!({ "revoked": id })))
}
