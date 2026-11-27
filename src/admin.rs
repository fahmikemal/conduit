//! Operator endpoints on `admin.listen`: `/metrics` (Prometheus text format), `/healthz`
//! (liveness), `/status` (JSON: configuration, pools and backends, certificates) and
//! `POST /cache/purge?site=<id>[&prefix=<path>]` (drops cached responses).
//!
//! Without `admin.management` the listener has no authentication; bind it to loopback or a
//! management network. With it, `/api/v1` is the management API and `/status` and
//! `/cache/purge` need a session or API token (`/metrics` and `/healthz` per
//! `management.monitoring`).

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use http::{Method, Response, StatusCode, header};
use pingora::apps::http_app::{HttpServer, ServeHttp};
use pingora::protocols::http::ServerSession;
use pingora::services::listening::Service;
use serde_json::json;

use crate::metrics;
use crate::proxy::Shared;
use crate::timefmt;

pub struct Admin {
    shared: Arc<Shared>,
    #[cfg(feature = "management")]
    management: Option<Arc<crate::management::Management>>,
}

pub fn service(
    shared: Arc<Shared>,
    addr: &str,
    #[cfg(feature = "management")] management: Option<Arc<crate::management::Management>>,
) -> Result<Service<HttpServer<Admin>>, String> {
    let tls = shared.admin.tls.clone();
    #[cfg(feature = "management")]
    let threads = if management.is_some() { 2 } else { 1 };
    #[cfg(not(feature = "management"))]
    let threads = 1;
    let app = Admin {
        shared,
        #[cfg(feature = "management")]
        management,
    };
    let mut svc = Service::new("admin".into(), HttpServer::new_app(app));
    // Each Pingora service gets its own runtime; scrapes need no more than one thread, and
    // management's blocking work (hashing, SQLite) runs on blocking threads besides.
    svc.threads = Some(threads);
    match &tls {
        Some(t) => {
            let mut settings = pingora::listeners::tls::TlsSettings::intermediate(&t.cert, &t.key)
                .map_err(|e| format!("admin.tls: {e}"))?;
            if let Some(ca) = &t.client_ca {
                crate::tls::require_client_certs(&mut settings, ca, t.client_names.clone())?;
            }
            svc.add_tls_with_settings(addr, None, settings);
        }
        None => svc.add_tcp(addr),
    }
    Ok(svc)
}

fn unix(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn reply(status: StatusCode, content_type: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, body.len())
        .header(header::CACHE_CONTROL, "no-store")
        .body(body)
        .expect("valid response")
}

impl Admin {
    fn status(&self) -> serde_json::Value {
        status_json(&self.shared)
    }
}

/// The `/status` document (also `GET /api/v1/status`).
/// This host's name (for the console's title bar), empty when it cannot be read.
pub(crate) fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length; gethostname NUL-terminates on success
    // when the name fits, and the last byte stays 0 otherwise.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) } == 0;
    if !ok {
        return String::new();
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

/// Whether certificate name `name` (`*.example.com` covers one label) covers `host`.
fn host_matches(name: &str, host: &str) -> bool {
    match name.strip_prefix("*.") {
        Some(base) => host
            .split_once('.')
            .is_some_and(|(label, rest)| !label.is_empty() && rest.eq_ignore_ascii_case(base)),
        None => name.eq_ignore_ascii_case(host),
    }
}

pub fn status_json(s: &Shared) -> serde_json::Value {
    let rt = s.runtime.load();
    let certs = s.certs.load();
    let now = SystemTime::now();
    let reload = s.last_reload.lock().unwrap();
    let cache = crate::cache::stats();
    let cache_use = crate::cache::usage_by_site();
    let upstreams: Vec<_> = rt
        .pools
        .values()
        .map(|p| {
            let backends: Vec<_> = p
                .status()
                .into_iter()
                .map(|b| {
                    json!({
                        "address": &*b.label,
                        "weight": b.weight,
                        "healthy": b.healthy,
                        // Without a health check `healthy` only means not marked down.
                        "checked": p.check.is_some(),
                        "ejected": b.ejected,
                        "ejected_ms": b.ejected_ms,
                        "in_flight": b.in_flight,
                        "http_version": b.http_version,
                        "tls": b.tls,
                        "requests": b.requests,
                        "failures": b.failures,
                    })
                })
                .collect();
            let (failures, eject) = p.passive();
            json!({
                "name": &*p.name,
                "balance": format!("{:?}", p.balance),
                "hash_key": p.hash_key(),
                "retries": p.retries,
                "health_check": p.check.as_ref().map(|c| json!({
                    "type": if c.tcp { "tcp" } else { "http" },
                    "path": (!c.tcp).then_some(&c.path),
                    "interval_seconds": c.interval.as_secs_f64(),
                    "timeout_seconds": c.timeout.as_secs_f64(),
                })),
                "passive": (failures > 0).then(|| json!({
                    "failures": failures,
                    "eject_seconds": eject.as_secs_f64(),
                })),
                "resolve": p.resolve_status().map(|r| json!({
                    "interval_seconds": r.interval.as_secs_f64(),
                    "last_success_seconds_ago": r.ok_ms_ago.map(|ms| ms as f64 / 1000.0),
                    "error": r.last_error,
                })),
                "backends": backends,
            })
        })
        .collect();
    let mut hosts_of: std::collections::HashMap<&str, Vec<String>> =
        std::collections::HashMap::new();
    for (host, site) in rt.router.hosts() {
        hosts_of.entry(&*site.id).or_default().push(host);
    }
    for h in hosts_of.values_mut() {
        h.sort();
    }
    let sites: Vec<_> = rt
            .sites
            .iter()
            .map(|site| {
                let hosts = hosts_of.get(&*site.id).cloned().unwrap_or_default();
                let certificate = hosts.iter().find_map(|h| {
                    certs
                        .all()
                        .find(|c| c.dns_names.iter().any(|n| host_matches(n, h)))
                        .map(|c| c.name.clone())
                });
                json!({
                    "id": &*site.id,
                    "hosts": hosts,
                    "upstream": site.pool.as_ref().map(|p| &*p.name),
                    "files": site.files.as_ref().map(|f| &f.root),
                    "cache": site.cache.is_some(),
                    "cache_settings": site.cache.as_ref().map(|c| json!({
                        "default_ttl_seconds": c.default_ttl().map(|d| d.as_secs()),
                        "stale_if_error_seconds": c.stale_if_error().as_secs(),
                        "match": c.has_match(),
                    })),
                    // What the site has in the shared cache now (entries and their weight).
                    "cache_usage": site.cache.as_ref().map(|_| {
                        let u = cache_use.get(&*site.id).copied().unwrap_or_default();
                        json!({ "objects": u.objects, "bytes": u.bytes })
                    }),
                    "plugins": site.plugins.names(),
                    "mtls": site.mtls.as_ref().map(|m| if m.optional { "optional" } else { "required" }),
                    "certificate": certificate,
                    "force_https": site.force_https,
                    "hsts": site.hsts.is_some(),
                    "max_body": site.max_body,
                    "connect_timeout_seconds": site.connect_timeout.as_secs_f64(),
                    "read_timeout_seconds": site.read_timeout.as_secs_f64(),
                    "compression": site.compression,
                })
            })
            .collect();
    let mut certificates: Vec<_> = certs
        .all()
        .map(|c| {
            let left = c.not_after_unix - unix(now) as i64;
            json!({
                "name": c.name,
                "names": c.dns_names,
                "issuer": c.issuer(),
                "not_before": timefmt::rfc3339(c.not_before_unix().max(0) as u64),
                "not_after": timefmt::rfc3339(c.not_after_unix.max(0) as u64),
                "expires_in_days": left.div_euclid(86_400),
            })
        })
        .collect();
    certificates.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let time = |t: Option<i64>| t.map(|t| timefmt::rfc3339(t.max(0) as u64));
    let acme = rt.acme.as_ref().map(|plan| {
        let state = s.acme.sites.lock().unwrap();
        let sites: Vec<_> = plan
            .sites
            .iter()
            .map(|site| {
                let st = state.get(&*site.id).cloned().unwrap_or_default();
                json!({
                    "id": &*site.id,
                    "hosts": site.hosts,
                    "file": site.path,
                    "not_after": time(st.not_after),
                    "renew_at": time(st.renew_at),
                    "renew_window_from_ca": st.renew_window_from_ca,
                    "last_error": st.last_error,
                    "retry_at": time(st.retry_at),
                })
            })
            .collect();
        json!({ "directory": plan.directory, "sites": sites })
    });
    let crowdsec = rt.crowdsec.as_ref().map(|plan| {
        let st = crate::crowdsec::STORE
            .status
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        json!({
        "lapi_url": plan.lapi_url,
        "decisions": crate::crowdsec::STORE.len(),
        "last_pull": st.last_success.map(|t| timefmt::rfc3339(unix(t))),
        "last_error": st.last_error,
        "failures_in_a_row": st.failures,
        "update_interval_seconds": plan.update_interval.as_secs_f64(),
        "appsec": plan.appsec.is_some(),
        "appsec_settings": plan.appsec.as_ref().map(|a| json!({
            "url": a.endpoint(),
            "timeout_ms": a.timeout.as_millis() as u64,
            "fails_open": a.fails_open(),
        })),
        })
    });
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "hostname": hostname(),
        "pid": std::process::id(),
        "started": timefmt::rfc3339(unix(s.started)),
        "uptime_seconds": now.duration_since(s.started).unwrap_or(Duration::ZERO).as_secs(),
        "config": {
            "path": s.config_path,
            "loaded": timefmt::rfc3339(unix(rt.loaded_at)),
            "last_reload": {
                "at": timefmt::rfc3339(unix(reload.at)),
                "ok": reload.ok,
                "error": reload.error,
            },
        },
        "host_names": rt.router.len(),
        "sites": sites,
        "upstreams": upstreams,
        "certificates": certificates,
        "acme": acme,
        "crowdsec": crowdsec,
        "cache": {
            "objects": cache.objects,
            "bytes": cache.bytes,
            "evicted": cache.evicted,
            "max_size": rt.cache.max_size.0,
            "max_object_size": rt.cache.max_object_size.0,
            "lock_timeout_seconds": rt.cache.lock_timeout.0.as_secs_f64(),
            },
        "access_log": s.access_log.path(),
    })
}

impl Admin {
    /// `site` names the site; `prefix`, when given, limits the purge to request targets
    /// (path and query, as clients send them) that start with it.
    fn purge(&self, query: &str) -> Response<Vec<u8>> {
        let (mut site, mut prefix) = (None, None);
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            match (k, unescape(v)) {
                ("site", Some(v)) => site = Some(v),
                ("prefix", Some(v)) => prefix = Some(v),
                _ => return bad(&format!("unknown or malformed parameter {k:?}")),
            }
        }
        let Some(site) = site else {
            return bad("site=<id> is required");
        };
        let site = String::from_utf8_lossy(&site).into_owned();
        let rt = self.shared.runtime.load();
        if !rt.sites.iter().any(|s| *s.id == *site && s.cache.is_some()) {
            return reply(
                StatusCode::NOT_FOUND,
                "text/plain",
                format!("no site {site:?} with cache\n").into_bytes(),
            );
        }
        if prefix.as_ref().is_some_and(|p| !p.starts_with(b"/")) {
            return bad("prefix must start with /");
        }
        let purged = crate::cache::purge(&site, prefix.as_deref());
        let mut body =
            serde_json::to_vec(&json!({ "site": site, "purged": purged })).unwrap_or_default();
        body.push(b'\n');
        reply(StatusCode::OK, "application/json", body)
    }
}

fn bad(why: &str) -> Response<Vec<u8>> {
    reply(
        StatusCode::BAD_REQUEST,
        "text/plain",
        format!("{why}\n").into_bytes(),
    )
}

/// Undo the query string's percent-encoding (`+` stays a plus).
fn unescape(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = b
                .get(i + 1..i + 3)
                .filter(|h| h.iter().all(u8::is_ascii_hexdigit))?;
            out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

#[async_trait]
impl ServeHttp for Admin {
    async fn response(&self, session: &mut ServerSession) -> Response<Vec<u8>> {
        let https = self.browser_https(session);
        let mut reply = self.answer(session).await;
        if https
            && let Some(v) = &self.shared.admin.hsts.0
            && let Ok(v) = header::HeaderValue::from_str(v)
        {
            reply
                .headers_mut()
                .insert(header::STRICT_TRANSPORT_SECURITY, v);
        }
        reply
    }
}

impl Admin {
    /// Whether the browser speaks HTTPS for this request: to this listener, or to the
    /// reverse proxy at `management.public_url`.
    fn browser_https(&self, session: &ServerSession) -> bool {
        #[cfg(feature = "management")]
        if let Some(m) = &self.management {
            return crate::management::api::browser_https(m, session);
        }
        let _ = session;
        self.shared.admin.tls.is_some()
    }

    async fn answer(&self, session: &mut ServerSession) -> Response<Vec<u8>> {
        #[cfg(feature = "management")]
        if let Some(m) = &self.management {
            use crate::management::api;
            if session.req_header().uri.path().starts_with("/api/") {
                return api::handle(m, session).await;
            }
            #[cfg(feature = "console")]
            if m.settings.console
                && let Some(reply) = console(m, session)
            {
                return reply;
            }
            match api::guard_legacy(m, session).await {
                None => {}
                Some((reply, None)) => {
                    session.set_keepalive(None);
                    return reply;
                }
                Some((_, Some(id))) => {
                    // An authorized purge: run it, then audit what happened.
                    session.set_keepalive(None);
                    let query = session.req_header().uri.query().unwrap_or("").to_string();
                    let ip = api::client_ip(m, session);
                    let reply = if session.req_header().method == Method::POST {
                        self.purge(&query)
                    } else {
                        reply(
                            StatusCode::METHOD_NOT_ALLOWED,
                            "text/plain",
                            b"POST only\n".to_vec(),
                        )
                    };
                    api::audit_purge(m, &id, ip, query, reply.status().as_u16()).await;
                    return reply;
                }
            }
        }
        let req = session.req_header();
        if req.method == Method::POST && req.uri.path() == "/cache/purge" {
            // The body is not read; do not try to reuse the connection after it.
            session.set_keepalive(None);
            return self.purge(session.req_header().uri.query().unwrap_or(""));
        }
        if req.method != Method::GET && req.method != Method::HEAD {
            return reply(
                StatusCode::METHOD_NOT_ALLOWED,
                "text/plain",
                b"GET only (POST for /cache/purge)\n".to_vec(),
            );
        }
        match req.uri.path() {
            "/metrics" => {
                let rt = self.shared.runtime.load();
                let certs = self.shared.certs.load();
                #[allow(unused_mut)]
                let mut body = metrics::render(&rt, &certs);
                #[cfg(feature = "management")]
                if let Some(m) = &self.management {
                    body.extend_from_slice(
                        crate::management::export::metrics(&m.audit_export).as_bytes(),
                    );
                }
                reply(StatusCode::OK, "text/plain; version=0.0.4", body)
            }
            "/healthz" => reply(StatusCode::OK, "text/plain", b"ok\n".to_vec()),
            "/status" => {
                let mut body = serde_json::to_vec_pretty(&self.status()).unwrap_or_default();
                body.push(b'\n');
                reply(StatusCode::OK, "application/json", body)
            }
            _ => reply(StatusCode::NOT_FOUND, "text/plain", b"not found\n".to_vec()),
        }
    }
}

/// `/` and `/console/…` when the console is on: the app, its assets, or a refusal.
#[cfg(feature = "console")]
fn console(
    m: &crate::management::Management,
    session: &ServerSession,
) -> Option<Response<Vec<u8>>> {
    let req = session.req_header();
    let path = req.uri.path();
    if path != "/" && path != "/console" && !path.starts_with(crate::console::PREFIX) {
        return None;
    }
    if let Err(r) = crate::management::api::host_allowed(m, session) {
        return Some(crate::management::api::refusal(&r));
    }
    if req.method != Method::GET && req.method != Method::HEAD {
        return Some(reply(
            StatusCode::METHOD_NOT_ALLOWED,
            "text/plain",
            b"GET only\n".to_vec(),
        ));
    }
    if path == "/" || path == "/console" {
        return Some(
            Response::builder()
                .status(StatusCode::FOUND)
                .header(header::LOCATION, crate::console::PREFIX)
                .header(header::CONTENT_LENGTH, 0)
                .header(header::CACHE_CONTROL, "no-store")
                .body(Vec::new())
                .expect("valid response"),
        );
    }
    let accept = req
        .headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok());
    Some(
        crate::console::serve(path, accept)
            .unwrap_or_else(|| reply(StatusCode::NOT_FOUND, "text/plain", b"not found\n".to_vec())),
    )
}
