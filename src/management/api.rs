//! The management HTTP API under `/api/v1` on the admin listener, and the guard that
//! protects the older operator endpoints once management is on.
//!
//! Every request is authorized on the backend. Browser sessions must send their CSRF token
//! on state-changing requests, and a present `Origin` must be the admin listener itself, or
//! `public_url` when a reverse proxy serves management to browsers.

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
use crate::config::{MonitoringAccess, PasswordLogin, PublicUrl};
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

/// The client's address: the connection's own, or the one a trusted reverse proxy reports
/// (`real_ip`). Audit, sign-in throttling and `password_login: loopback` use it.
pub fn client_ip(m: &Management, session: &ServerSession) -> String {
    let Some(peer) = session
        .client_addr()
        .and_then(|a| a.as_inet())
        .map(|a| a.ip())
    else {
        return String::new();
    };
    match &m.real_ip {
        Some(r) => r
            .resolve(peer, session.req_header().headers.get_all(&r.header))
            .0
            .to_string(),
        None => peer.to_string(),
    }
}

fn host_header(session: &ServerSession) -> &str {
    session
        .req_header()
        .headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| session.req_header().uri.host())
        .unwrap_or_default()
}

/// The public URL, when this request was addressed to it (its `Host` names it): the browser
/// is on the far side of the reverse proxy.
fn via_public<'a>(m: &'a Management, session: &ServerSession) -> Option<&'a PublicUrl> {
    m.settings
        .public_url
        .as_ref()
        .filter(|p| p.is_host(host_header(session)))
}

/// Whether the browser speaks HTTPS for this request: to the proxy at `public_url`, or to
/// the admin listener itself. Cookies are `Secure` and `__`-prefixed exactly then.
pub fn browser_https(m: &Management, session: &ServerSession) -> bool {
    via_public(m, session).map_or(m.tls, PublicUrl::https)
}

fn header_str<'a>(session: &'a ServerSession, name: &str) -> Option<&'a str> {
    session
        .req_header()
        .headers
        .get(name)
        .and_then(|v| v.to_str().ok())
}

fn cookie_name(https: bool) -> &'static str {
    if https {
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
    let name = cookie_name(browser_https(m, session));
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

/// `Origin`, when sent, must be where the browser reached management: the admin listener
/// itself, or `public_url` through the reverse proxy. A page elsewhere cannot drive the API.
fn same_origin(m: &Management, session: &ServerSession) -> Result<(), Refusal> {
    let Some(origin) = header_str(session, "origin") else {
        return Ok(());
    };
    let cross = || Refusal::new(403, "cross_origin", "cross-origin request refused");
    let host = host_header(session);
    if let Some(p) = &m.settings.public_url {
        // Addressed to the public URL: only a page there may change anything, not one on
        // the same name over plain HTTP or another port.
        if p.is_host(host) {
            return if p.is_origin(origin) {
                Ok(())
            } else {
                Err(cross())
            };
        }
        if !p.is_origin(origin) {
            return direct_origin(m, host, origin).ok_or_else(cross);
        }
        // The page is on the public URL, but the proxy rewrote Host: cookies and the Host
        // check would no longer agree with what the browser sees, so say what to fix.
        return Err(Refusal::new(
            403,
            "proxy_host_rewritten",
            format!(
                "this request comes from {} but reached conduit with Host {host:?}: the \
                 reverse proxy must pass the Host the browser sent (nginx: proxy_set_header \
                 Host $host)",
                p.origin()
            ),
        ));
    }
    direct_origin(m, host, origin).ok_or_else(cross)
}

/// A page served by the admin listener itself, as the browser reached it.
fn direct_origin(m: &Management, host: &str, origin: &str) -> Option<()> {
    let scheme = if m.tls { "https" } else { "http" };
    (!host.is_empty() && origin.eq_ignore_ascii_case(&format!("{scheme}://{host}"))).then_some(())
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

/// The `Host` header must name this listener by address, `localhost`, the public URL's host
/// or an allowed name: a hostile page that rebinds its own name to this address is refused
/// before anything.
pub fn host_allowed(m: &Management, session: &ServerSession) -> Result<(), Refusal> {
    let host = host_header(session);
    // Strip the port; an IPv6 literal keeps its brackets until here.
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    };
    let ok = !name.is_empty()
        && (name.parse::<std::net::IpAddr>().is_ok()
            || name.eq_ignore_ascii_case("localhost")
            || m.settings.public_url.as_ref().is_some_and(|p| {
                p.host()
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .eq_ignore_ascii_case(name)
            })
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
    if !password_session_ok(m, &id, session) {
        return Err(Refusal::new(
            401,
            "unauthorized",
            "a password session is not accepted from here (admin.management.password_login)",
        ));
    }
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

/// A session from a password sign-in counts only where password sign-in is allowed, so
/// turning it off (or limiting it to loopback) also stops sessions made before, and a cookie
/// from a tunnel does not work from elsewhere. Tokens and single sign-on are not affected.
fn password_session_ok(m: &Management, id: &Identity, session: &ServerSession) -> bool {
    id.session.is_none() || id.sso || password_allowed(m, session)
}

/// Whether this client may sign in with a password (or use such a session).
///
/// With `loopback`, the client must be known to be on this machine:
/// - a request addressed to a public URL that is not this machine never counts;
/// - a direct connection counts when it comes from a loopback address;
/// - through a trusted proxy, only when the header names a client (not another proxy) at a
///   loopback address. A trusted peer that sends no header counts only when `Host` also
///   names a loopback address, as with an SSH tunnel straight to the listener; one whose
///   header cannot be read never counts, since the client's address is then unknown.
///
/// `Host` alone is never enough: a proxy may pass on whatever the client sent.
fn password_allowed(m: &Management, session: &ServerSession) -> bool {
    use crate::realip::HeaderUse;
    let rule = m.settings.password_login;
    if rule != PasswordLogin::Loopback {
        return rule.allows("");
    }
    if via_public(m, session).is_some_and(|p| !p.is_loopback()) {
        return false;
    }
    let Some(peer) = session
        .client_addr()
        .and_then(|a| a.as_inet())
        .map(|a| a.ip())
    else {
        return false;
    };
    let Some(r) = &m.real_ip else {
        return rule.allows(&peer.to_string());
    };
    let d = r.resolve_detail(peer, session.req_header().headers.get_all(&r.header));
    let local = rule.allows(&d.addr.to_string());
    match (d.trusted_peer, d.header) {
        (false, _) => local,
        (true, HeaderUse::Used) => local && !r.is_trusted(d.addr),
        (true, HeaderUse::Absent) => local && host_is_loopback(host_header(session)),
        (true, HeaderUse::Unusable) => false,
    }
}

/// Whether a `Host` header names this machine by a loopback address or `localhost`.
fn host_is_loopback(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or_default()
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    };
    name.eq_ignore_ascii_case("localhost")
        || name
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

fn password_login_refusal(m: &Management) -> Refusal {
    Refusal::new(
        403,
        "password_login_disabled",
        if m.settings.password_login == PasswordLogin::Loopback {
            "password sign-in is only allowed from this host (for example through an SSH tunnel); \
             sign in with single sign-on"
        } else {
            "password sign-in is off; sign in with single sign-on"
        },
    )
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

/// One query parameter, percent- and `+`-decoded (invalid UTF-8 is replaced).
fn query_param(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == name).then(|| url_decode(v))
    })
}

fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => match (
                b.get(i + 1).and_then(|&c| hex(c)),
                b.get(i + 2).and_then(|&c| hex(c)),
            ) {
                (Some(h), Some(l)) => {
                    out.push(h << 4 | l);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A non-empty, decoded query parameter of at most `max` bytes.
fn filter_param(query: &str, name: &str, max: usize) -> Result<Option<String>, Refusal> {
    match query_param(query, name).filter(|v| !v.is_empty()) {
        Some(v) if v.len() > max => Err(Refusal::new(
            400,
            "bad_request",
            format!("{name} is longer than {max} bytes"),
        )),
        v => Ok(v),
    }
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
        "sso": id.sso,
        "csrf_token": id.session.as_ref().map(|s| &s.csrf_token),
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
    let ip = client_ip(m, session);
    let https = browser_https(m, session);
    let not_allowed = || Refusal::new(405, "method_not_allowed", "method not allowed here");
    match (segs.as_slice(), &method) {
        (["auth", "session"], &Method::GET) => auth_session(m, session).await,
        (["auth", "login"], &Method::POST) => login(m, session, ip).await,
        (["auth", "logout"], &Method::POST) => logout(m, session, ip).await,
        (["auth", "password"], &Method::POST) => change_password(m, session, ip).await,
        (["auth", "oidc", "start"], &Method::GET) => oidc_start(m, https, &query).await,
        (["auth", "oidc", "callback"], &Method::GET) => oidc_callback(m, session, &query, ip).await,
        (["status"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let mut body = serde_json::to_vec(&crate::admin::status_json(m.core().shared()))
                .unwrap_or_default();
            body.push(b'\n');
            let etag = format!("\"{}\"", &crypto::sha256_hex(&body)[..32]);
            if header_str(session, "if-none-match") == Some(etag.as_str()) {
                let mut r = base(304).body(Vec::new()).expect("valid response");
                r.headers_mut()
                    .insert(header::ETAG, HeaderValue::from_str(&etag).expect("ascii"));
                return Ok(r);
            }
            let mut r = base(200)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::CONTENT_LENGTH, body.len())
                .body(body)
                .expect("valid response");
            r.headers_mut()
                .insert(header::ETAG, HeaderValue::from_str(&etag).expect("ascii"));
            Ok(r)
        }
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
        (["config", "schema"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            Ok(json_reply(200, &super::schema::json()))
        }
        (["config", "upstream"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let name = filter_param(&query, "name", 512)?.ok_or_else(|| {
                Refusal::new(400, "bad_request", "send ?name=the-runtime-pool-name")
            })?;
            let c = m.ready()?.clone();
            blocking(move || {
                let (revision, doc) = redacted_latest(&c, None)?;
                let target = super::patch::upstream_target(&doc, &name)
                    .map_err(|e| Refusal::new(422, "bad_path", e))?
                    .ok_or_else(|| Refusal::new(404, "not_found", "This upstream is no longer in the configuration; refresh the upstream list"))?;
                Ok(json_reply(200, &json!({ "revision": revision, "target": target })))
            })
            .await
        }
        (["config", "value"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let path = filter_param(&query, "path", 512)?
                .ok_or_else(|| Refusal::new(400, "bad_request", "send ?path=sites[id=…].…"))?;
            let c = m.ready()?.clone();
            blocking(move || {
                let (revision, doc) = redacted_latest(&c, None)?;
                let value =
                    super::patch::get(&doc, &path).map_err(|e| Refusal::new(422, "bad_path", e))?;
                Ok(json_reply(
                    200,
                    &json!({ "revision": revision, "path": path, "value": value }),
                ))
            })
            .await
        }
        (["config", "patch"], &Method::POST) => {
            authorize(m, session, Role::Viewer).await?;
            need_json(session)?;
            let body: PatchBody = parse_json(&read_body(session, SMALL_BODY * 8).await?)?;
            let _slot = m.auth.slot().await?;
            let c = m.ready()?.clone();
            blocking(move || {
                let (revision, doc) = redacted_latest(&c, Some(body.base_revision))?;
                let document = super::patch::apply(&doc, &body.ops)
                    .map_err(|e| Refusal::new(422, "bad_edit", e))?;
                let validation = c.validate(revision, &document)?;
                Ok(json_reply(200, &json!({ "base_revision": revision, "document": document, "validation": validation })))
            })
            .await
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
        (["auth", "sessions"], &Method::GET) => {
            let id = authorize(m, session, Role::Viewer).await?;
            let (user, current) = own_session(&id)?;
            let idle = idle_secs(m);
            let c = m.ready()?.clone();
            let mut list =
                blocking(move || lock(&c).live_sessions(user, idle).map_err(Refusal::from)).await?;
            for s in &mut list {
                s.current = s.id == current;
            }
            Ok(json_reply(200, &json!({ "sessions": list })))
        }
        (["auth", "sessions", sid], &Method::DELETE) => {
            let id = authorize(m, session, Role::Viewer).await?;
            let (user, current) = own_session(&id)?;
            let sid = id_segment(sid)?;
            if sid == current {
                return Err(Refusal::new(
                    409,
                    "current_session",
                    "this is the session in use: sign out instead",
                ));
            }
            let c = m.ready()?.clone();
            blocking(move || {
                lock(&c)
                    .write(|tx| {
                        if !store::revoke_own_session(tx, user, sid)? {
                            return Ok(false);
                        }
                        store::audit_tx(
                            tx,
                            &Audit {
                                actor: &id.actor,
                                action: "auth.session_revoke",
                                target: &format!("session:{sid}"),
                                outcome: "ok",
                                client_ip: &ip,
                                detail: json!({}),
                            },
                        )?;
                        Ok(true)
                    })
                    .map_err(Refusal::from)
            })
            .await?
            .then(|| json_reply(200, &json!({ "revoked": sid })))
            .ok_or_else(|| Refusal::new(404, "not_found", "no such session"))
        }
        (["metrics", "summary"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            Ok(json_reply(200, &crate::summary::json()))
        }
        (["users"], &Method::GET) => {
            authorize(m, session, Role::Admin).await?;
            let idle = idle_secs(m);
            let c = m.ready()?.clone();
            let users = blocking(move || {
                let db = lock(&c);
                let users = db.users()?;
                let activity = db.user_activity(idle)?;
                Ok::<_, Refusal>(
                    users
                        .into_iter()
                        .map(|u| {
                            let (sessions, last) =
                                activity.get(&u.id).copied().unwrap_or((0, None));
                            let mut v = json!(u);
                            v["sessions"] = json!(sessions);
                            v["last_sign_in"] = json!(last);
                            v
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .await?;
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
            let outcome = filter_param(&query, "outcome", 16)?;
            if outcome
                .as_deref()
                .is_some_and(|o| !matches!(o, "ok" | "denied" | "failed" | "not_ok"))
            {
                return Err(Refusal::new(
                    400,
                    "bad_request",
                    "outcome must be ok, denied, failed or not_ok",
                ));
            }
            let since = filter_param(&query, "since", 20)?
                .map(|s| {
                    s.parse::<i64>()
                        .map_err(|_| Refusal::new(400, "bad_request", "since must be unix seconds"))
                })
                .transpose()?;
            let f = store::AuditFilter {
                actor: filter_param(&query, "actor", 128)?,
                action: filter_param(&query, "action", 64)?,
                outcome,
                since,
                text: filter_param(&query, "q", 128)?,
            };
            let c = m.ready()?.clone();
            let list = blocking(move || {
                lock(&c)
                    .audit_query(&f, before, limit)
                    .map_err(Refusal::from)
            })
            .await?;
            Ok(json_reply(200, &json!({ "audit": list })))
        }
        (["audit", "actors"], &Method::GET) => {
            authorize(m, session, Role::Admin).await?;
            let c = m.ready()?.clone();
            let list = blocking(move || lock(&c).audit_actors().map_err(Refusal::from)).await?;
            Ok(json_reply(200, &json!({ "actors": list })))
        }
        (["security", "decisions"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let plan = m
                .core()
                .shared()
                .runtime
                .load()
                .crowdsec
                .clone()
                .ok_or_else(|| {
                    Refusal::new(
                        404,
                        "not_configured",
                        "CrowdSec is not configured in conduit",
                    )
                })?;
            let decisions = plan
                .fetch_decisions(&query)
                .await
                .map_err(|e| Refusal::new(502, "bad_gateway", e))?;
            Ok(json_reply(200, &json!({ "decisions": decisions })))
        }
        (["security", "threats"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let stats = crate::exploits::category_stats();
            let events = crate::exploits::recent_events(100);
            Ok(json_reply(
                200,
                &json!({
                    "active": true,
                    "stats": stats,
                    "events": events
                }),
            ))
        }
        (["security", "limits"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let rt = m.core().shared().runtime.load_full();
            let rules = plugin_rules(&rt, &["rate_limit", "concurrency"]);
            Ok(json_reply(
                200,
                &json!({
                    "rules": rules,
                    "recent": crate::limits::recent(500),
                    "blocked_now": crate::limits::blocked_now(),
                }),
            ))
        }
        (["security", "bots"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let rt = m.core().shared().runtime.load_full();
            Ok(json_reply(
                200,
                &json!({
                    "policies": plugin_rules(&rt, &["bots"]),
                    "agents": crate::bots::seen_agents(),
                    "catalogue": crate::bots::catalogue(),
                }),
            ))
        }
        (["security", "unban"], &Method::POST) => {
            let id = authorize(m, session, Role::Admin).await?;
            need_json(session)?;
            #[derive(Deserialize)]
            struct UnbanBody {
                ip: String,
            }
            let body: UnbanBody = parse_json(&read_body(session, SMALL_BODY).await?)?;
            let ip_target = body.ip.trim().to_string();
            if ip_target.is_empty() {
                return Err(Refusal::new(400, "bad_request", "ip is required"));
            }
            let plan = m
                .core()
                .shared()
                .runtime
                .load()
                .crowdsec
                .clone()
                .ok_or_else(|| {
                    Refusal::new(
                        404,
                        "not_configured",
                        "CrowdSec is not configured in conduit",
                    )
                })?;
            let deleted = plan
                .unban_decision(&ip_target)
                .await
                .map_err(|e| Refusal::new(502, "bad_gateway", e))?;

            // Audit
            let c = m.ready()?.clone();
            let actor = id.actor.clone();
            let target = format!("ip:{ip_target}");
            let client_ip = ip.clone();
            let _ = blocking(move || {
                lock(&c)
                    .audit(&Audit {
                        actor: &actor,
                        action: "security.unban",
                        target: &target,
                        outcome: "ok",
                        client_ip: &client_ip,
                        detail: json!({ "deleted": deleted }),
                    })
                    .map_err(Refusal::from)
            })
            .await;

            Ok(json_reply(200, &json!({ "ok": true, "deleted": deleted })))
        }
        (["security", "ban"], &Method::POST) => {
            let id = authorize(m, session, Role::Admin).await?;
            need_json(session)?;
            #[derive(Deserialize)]
            struct BanBody {
                value: String,
                duration: Option<String>,
                reason: Option<String>,
            }
            let body: BanBody = parse_json(&read_body(session, SMALL_BODY).await?)?;
            let val_target = body.value.trim().to_string();
            if val_target.is_empty() {
                return Err(Refusal::new(400, "bad_request", "value is required"));
            }
            let plan = m
                .core()
                .shared()
                .runtime
                .load()
                .crowdsec
                .clone()
                .ok_or_else(|| {
                    Refusal::new(
                        404,
                        "not_configured",
                        "CrowdSec is not configured in conduit",
                    )
                })?;
            let alert_ids = plan
                .ban_decision(
                    &val_target,
                    body.duration.as_deref(),
                    body.reason.as_deref(),
                )
                .await
                .map_err(|e| Refusal::new(502, "bad_gateway", e))?;

            // Audit
            let c = m.ready()?.clone();
            let actor = id.actor.clone();
            let target = format!("target:{val_target}");
            let client_ip = ip.clone();
            let dur = body.duration.unwrap_or_else(|| "4h".into());
            let rsn = body
                .reason
                .unwrap_or_else(|| "manual ban from conduit".into());
            let _ = blocking(move || {
                lock(&c)
                    .audit(&Audit {
                        actor: &actor,
                        action: "security.ban",
                        target: &target,
                        outcome: "ok",
                        client_ip: &client_ip,
                        detail: json!({ "duration": dur, "reason": rsn, "alerts": alert_ids }),
                    })
                    .map_err(Refusal::from)
            })
            .await;

            Ok(json_reply(200, &json!({ "ok": true })))
        }
        (["security", "whitelist"], &Method::GET) => {
            authorize(m, session, Role::Viewer).await?;
            let plan = m
                .core()
                .shared()
                .runtime
                .load()
                .crowdsec
                .clone()
                .ok_or_else(|| {
                    Refusal::new(
                        404,
                        "not_configured",
                        "CrowdSec is not configured in conduit",
                    )
                })?;
            let status = plan
                .get_whitelist()
                .map_err(|e| Refusal::new(500, "internal_error", e))?;
            Ok(json_reply(200, &json!(status)))
        }
        (["security", "whitelist"], &Method::POST) => {
            let id = authorize(m, session, Role::Admin).await?;
            need_json(session)?;
            #[derive(Deserialize)]
            struct WhitelistBody {
                action: String,
                kind: String,
                value: String,
            }
            let body: WhitelistBody = parse_json(&read_body(session, SMALL_BODY).await?)?;
            let plan = m
                .core()
                .shared()
                .runtime
                .load()
                .crowdsec
                .clone()
                .ok_or_else(|| {
                    Refusal::new(
                        404,
                        "not_configured",
                        "CrowdSec is not configured in conduit",
                    )
                })?;
            let status = plan
                .update_whitelist(&body.action, &body.kind, &body.value)
                .map_err(|e| Refusal::new(400, "bad_request", e))?;

            // Audit
            let c = m.ready()?.clone();
            let actor = id.actor.clone();
            let target = format!("{}:{}", body.kind, body.value);
            let action_name = format!("security.whitelist.{}", body.action);
            let client_ip = ip.clone();
            let _ = blocking(move || {
                lock(&c)
                    .audit(&Audit {
                        actor: &actor,
                        action: &action_name,
                        target: &target,
                        outcome: "ok",
                        client_ip: &client_ip,
                        detail: json!({}),
                    })
                    .map_err(Refusal::from)
            })
            .await;

            Ok(json_reply(200, &json!(status)))
        }
        (
            [
                "auth",
                "session" | "login" | "logout" | "password" | "sessions",
            ]
            | ["auth", "sessions", _]
            | ["auth", "oidc", "start" | "callback"]
            | ["metrics", "summary"]
            | ["audit", "actors"]
            | [
                "security",
                "decisions" | "unban" | "ban" | "whitelist" | "threats",
            ]
            | ["status"]
            | ["config"]
            | [
                "config",
                "validate" | "apply" | "schema" | "value" | "patch",
            ]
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PatchBody {
    base_revision: i64,
    ops: Vec<super::patch::Op>,
}

/// The latest revision's document with secrets as placeholders, checked against the revision
/// an edit was based on.
fn redacted_latest(c: &Coordinator, base: Option<i64>) -> Result<(i64, String), Refusal> {
    let latest = c.latest()?;
    if let Some(b) = base
        && b != latest.id
    {
        return Err(Refusal::new(
            409,
            "conflict",
            format!(
                "the configuration changed since revision {b}: revision {} is the latest",
                latest.id
            ),
        )
        .with(json!({ "latest_revision": latest.id })));
    }
    let text = latest
        .content
        .as_deref()
        .ok_or_else(|| Refusal::unavailable("the latest revision has no stored configuration"))?;
    let (doc, _) = redact::redact(text).map_err(Refusal::unavailable)?;
    Ok((latest.id, doc))
}

fn idle_secs(m: &Management) -> i64 {
    m.settings.session_idle_timeout.0.as_secs() as i64
}

/// The user and session of a browser session; tokens have no sessions.
fn own_session(id: &Identity) -> Result<(i64, i64), Refusal> {
    match (&id.session, id.actor.id) {
        (Some(s), Some(user)) if id.actor.kind == "user" => Ok((user, s.id)),
        _ => Err(Refusal::new(
            400,
            "bad_request",
            "sessions belong to browser sign-ins; tokens have none",
        )),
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
    // So does a password session from where password sign-in is not allowed.
    let id = id.filter(|id| password_session_ok(m, id, session));
    Ok(json_reply(
        200,
        &match id {
            Some(id) => identity_json(&id),
            None => json!({
                "authenticated": false,
                "setup_required": setup,
                "sso": m.oidc.as_ref().map(|o| json!({ "label": o.label() })),
                // Whether this client may use the password form.
                "password_login": password_allowed(m, session),
                // Shown on the sign-in screen; /metrics states it too (conduit_build_info).
                "version": env!("CARGO_PKG_VERSION"),
            }),
        },
    ))
}

// ---------------------------------------------------------------------------------------
// Sign-in through an OpenID Connect provider

fn oidc_cookie_name(https: bool) -> &'static str {
    if https {
        "__Secure-conduit_oidc"
    } else {
        "conduit_oidc"
    }
}

/// The browser binding of a sign-in in progress. `Lax`: it must come back on the provider's
/// top-level redirect to the callback (the session cookie itself stays `Strict`).
fn oidc_cookie(https: bool, value: &str, max_age: i64) -> HeaderValue {
    let secure = if https { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{}={value}; Path=/api/v1/auth/oidc/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}",
        oidc_cookie_name(https)
    ))
    .expect("cookie is ASCII")
}

fn redirect(location: &str) -> Reply {
    base(302)
        .header(header::LOCATION, location)
        .header(header::CONTENT_LENGTH, 0)
        .body(Vec::new())
        .expect("valid response")
}

/// Back to the console's sign-in, which explains `code`.
fn sso_failed(https: bool, code: &str) -> Reply {
    let mut r = redirect(&format!("/console/?sso_error={code}"));
    r.headers_mut()
        .insert(header::SET_COOKIE, oidc_cookie(https, "", 0));
    r
}

/// `GET /api/v1/auth/oidc/start?return=/console/…`: off to the provider.
async fn oidc_start(m: &Arc<Management>, https: bool, query: &str) -> Result<Reply, Refusal> {
    let Some(o) = m.oidc.clone() else {
        return Err(Refusal::new(
            404,
            "not_found",
            "single sign-on is not configured",
        ));
    };
    if m.ready().is_err() {
        return Ok(sso_failed(https, "unavailable"));
    }
    let back = super::oidc::safe_return(query_param(query, "return").as_deref());
    match o.start(&back).await {
        Ok(s) => {
            let mut r = redirect(&s.url);
            r.headers_mut()
                .insert(header::SET_COOKIE, oidc_cookie(https, &s.binding, 600));
            Ok(r)
        }
        Err(f) => {
            log::warn!("single sign-on could not start: {}", f.detail());
            Ok(sso_failed(https, f.code()))
        }
    }
}

/// `GET /api/v1/auth/oidc/callback`: the provider sends the browser back here.
async fn oidc_callback(
    m: &Arc<Management>,
    session: &ServerSession,
    query: &str,
    ip: String,
) -> Result<Reply, Refusal> {
    let Some(o) = m.oidc.clone() else {
        return Err(Refusal::new(
            404,
            "not_found",
            "single sign-on is not configured",
        ));
    };
    let https = browser_https(m, session);
    let name = oidc_cookie_name(https);
    let binding = session
        .req_header()
        .headers
        .get_all(header::COOKIE)
        .iter()
        .find_map(|v| v.to_str().ok().and_then(|c| auth::session_cookie(c, name)));
    let ua = header_str(session, "user-agent").unwrap_or("").to_string();
    let verified = o.finish(query, binding.as_deref()).await;
    let Ok(c) = m.ready().cloned() else {
        return Ok(sso_failed(https, "unavailable"));
    };
    let lifetime = m
        .settings
        .session_lifetime
        .0
        .min(o.cfg.session_lifetime.0)
        .as_secs() as i64;
    let issuer = o.cfg.issuer.clone();
    let opened = blocking(move || {
        let mut db = lock(&c);
        let anonymous = |name: String| Actor {
            kind: "anonymous",
            id: None,
            name,
        };
        let v = match verified {
            Ok(v) => v,
            Err(f) => {
                let outcome = match f {
                    super::oidc::Failure::Provider(_) | super::oidc::Failure::Invalid(_) => "failed",
                    _ => "denied",
                };
                db.audit(&Audit {
                    actor: &anonymous("oidc".into()),
                    action: "auth.login",
                    target: &format!("oidc:{issuer}"),
                    outcome,
                    client_ip: &ip,
                    detail: json!({ "method": "oidc", "reason": f.detail() }),
                })?;
                return Ok(Err(f.code()));
            }
        };
        let target = format!("oidc:{}#{}", v.issuer, v.subject);
        let detail = json!({
            "method": "oidc",
            "issuer": v.issuer,
            "subject": v.subject,
            "claims": v.role_values,
            "acr": v.acr,
            "amr": v.amr,
        });
        let Some(role) = v.role else {
            // No role any more: whatever sessions the account still has end now.
            db.write(|tx| {
                if let Some(u) = store::oidc_user_id_tx(tx, &v.issuer, &v.subject)? {
                    store::revoke_user_sessions(tx, u)?;
                }
                store::audit_tx(
                    tx,
                    &Audit {
                        actor: &anonymous(v.name.clone()),
                        action: "auth.login",
                        target: &target,
                        outcome: "denied",
                        client_ip: &ip,
                        detail: json!({ "method": "oidc", "reason": "no role matches", "claims": v.role_values }),
                    },
                )
            })?;
            return Ok(Err("no_role"));
        };
        let user_id = db.write(|tx| store::upsert_oidc_user(tx, &v.issuer, &v.subject, &v.name, role))?;
        let user = db
            .user(user_id)?
            .ok_or_else(|| Refusal::unavailable("the account vanished"))?;
        let actor = Actor {
            kind: "user",
            id: Some(user.id),
            name: user.username.clone(),
        };
        if user.disabled {
            db.audit(&Audit {
                actor: &actor,
                action: "auth.login",
                target: &target,
                outcome: "denied",
                client_ip: &ip,
                detail: json!({ "method": "oidc", "reason": "account disabled in conduit" }),
            })?;
            return Ok(Err("disabled"));
        }
        let opened = db.write(|tx| {
            let s = auth::open_session(tx, user.id, lifetime, &ip, &ua)?;
            store::audit_tx(
                tx,
                &Audit {
                    actor: &actor,
                    action: "auth.login",
                    target: &target,
                    outcome: "ok",
                    client_ip: &ip,
                    detail: detail.clone(),
                },
            )?;
            Ok(s)
        })?;
        Ok(Ok((opened, v.return_to, v.id_token)))
    })
    .await?;
    match opened {
        Ok(((token, _csrf, expires_at, session_id), back, id_token)) => {
            o.remember(session_id, id_token);
            let mut r = redirect(&back);
            let h = r.headers_mut();
            h.append(
                header::SET_COOKIE,
                session_cookie(https, &token, expires_at - store::now()),
            );
            h.append(header::SET_COOKIE, oidc_cookie(https, "", 0));
            Ok(r)
        }
        Err(code) => Ok(sso_failed(https, code)),
    }
}

fn session_cookie(https: bool, value: &str, max_age: i64) -> HeaderValue {
    let secure = if https { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}",
        cookie_name(https)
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
    if !password_allowed(m, session) {
        // Refused before any password work, and recorded like other refused sign-ins.
        let c = m.ready()?.clone();
        let name: String = body.username.chars().take(64).collect();
        blocking(move || {
            lock(&c).audit(&Audit {
                actor: &Actor {
                    kind: "anonymous",
                    id: None,
                    name: name.clone(),
                },
                action: "auth.login",
                target: &format!("user:{name}"),
                outcome: "denied",
                client_ip: &ip,
                detail: json!({ "reason": "password sign-in is not allowed from this address" }),
            })?;
            Ok(())
        })
        .await?;
        return Err(password_login_refusal(m));
    }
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
            reply.headers_mut().insert(
                header::SET_COOKIE,
                session_cookie(browser_https(m, session), &ok.token, max_age),
            );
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
    let sso = id.sso;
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
    let logout_url = match (&m.oidc, sso) {
        (Some(o), true) => {
            let back =
                o.cfg.redirect_url.parse::<http::Uri>().ok().and_then(|u| {
                    Some(format!("{}://{}/console/", u.scheme_str()?, u.authority()?))
                });
            match back {
                Some(b) => o.logout_url(s.id, &b).await,
                None => None,
            }
        }
        _ => None,
    };
    let mut reply = json_reply(
        200,
        &json!({ "authenticated": false, "logout_url": logout_url }),
    );
    reply.headers_mut().insert(
        header::SET_COOKIE,
        session_cookie(browser_https(m, session), "", 0),
    );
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
    if id.sso {
        return Err(Refusal::new(
            409,
            "sso_account",
            "this account signs in through single sign-on; its password is the provider's",
        ));
    }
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
    if user.kind == "oidc" && (role.is_some_and(|r| r != user.role) || phc.is_some()) {
        return Err(Refusal::new(
            409,
            "sso_account",
            "a single sign-on account takes its role from the provider's claims and has no \
             password here; disable it or end its sessions instead",
        ));
    }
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

/// The running settings of the plugins of these kinds, with the site they belong to.
fn plugin_rules(rt: &crate::runtime::Runtime, kinds: &[&str]) -> Vec<Value> {
    let mut out = Vec::new();
    for site in &rt.sites {
        for mut d in site.plugins.describe() {
            if d["kind"].as_str().is_some_and(|k| kinds.contains(&k)) {
                // Rules are numbered from 1, as the plugin list in the site's form is.
                let index = d["index"].as_u64().unwrap_or(0);
                d["site"] = json!(&*site.id);
                d["rule"] = json!(index + 1);
                out.push(d);
            }
        }
    }
    out
}
