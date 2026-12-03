//! The YAML configuration file, as written by the operator.
//!
//! Everything here is plain data. `runtime::build` validates it and compiles it into the
//! structures the proxy uses per request.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde::de::value::MapAccessDeserializer;
use serde::de::{self, IgnoredAny, MapAccess, Visitor};

use crate::units::{Dur, Size};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default, deserialize_with = "or_default")]
    pub server: ServerSection,
    #[serde(default, deserialize_with = "or_default")]
    pub listen: ListenSection,
    #[serde(default, deserialize_with = "or_default")]
    pub admin: AdminSection,
    #[serde(default, deserialize_with = "or_default")]
    pub defaults: Defaults,
    #[serde(default, deserialize_with = "or_default")]
    pub access_log: AccessLogSection,
    #[serde(default, deserialize_with = "or_default")]
    pub real_ip: RealIpSection,
    #[serde(default, deserialize_with = "or_default")]
    pub tls: TlsSection,
    #[serde(default, deserialize_with = "or_default")]
    pub default_site: DefaultSite,
    /// CrowdSec decisions (local API) and request inspection (AppSec), for sites with the
    /// `crowdsec` plugin.
    #[serde(default)]
    pub crowdsec: Option<CrowdSecSection>,
    /// The response cache shared by sites with `cache:`.
    #[serde(default, deserialize_with = "or_default")]
    pub cache: CacheSection,
    /// DNS servers for backend host names, instead of the system resolver (nginx's
    /// `resolver`).
    #[serde(default)]
    pub resolver: Option<ResolverSection>,
    /// Messages to a person about events that need one: a backend down or back, a failed
    /// reload, a failed certificate order, a certificate close to expiry.
    #[serde(default)]
    pub notify: Option<NotifySection>,
    /// Traces to an OpenTelemetry collector (OTLP/HTTP): a span per request and one for its
    /// upstream request, with W3C trace context in and out.
    #[serde(default)]
    pub opentelemetry: Option<OpenTelemetrySection>,
    /// Named backend pools that sites refer to by name.
    #[serde(default, deserialize_with = "or_default")]
    pub upstreams: BTreeMap<String, PoolConfig>,
    #[serde(default, deserialize_with = "or_default")]
    pub sites: Vec<SiteConfig>,
    /// TCP and UDP ports forwarded as they are to a backend (Nginx Proxy Manager's streams,
    /// nginx's `stream` module).
    #[serde(default, deserialize_with = "or_default")]
    pub streams: Vec<StreamConfig>,
}

pub fn load(path: &Path) -> Result<Config, String> {
    load_text(path).map(|(cfg, _)| cfg)
}

/// The configuration and the exact text it was parsed from (management fingerprints the
/// bytes the running process actually compiled).
pub fn load_text(path: &Path) -> Result<(Config, String), String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let cfg = parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((cfg, text))
}

/// Whether `addr` (`host:port`) only accepts connections from this machine.
pub fn is_loopback(addr: &str) -> bool {
    let host = match addr.rsplit_once(':') {
        Some((h, _)) => h,
        None => addr,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// Checks on `admin` that `runtime::build` does not make (the admin listener is set up once
/// at start, outside the reloadable runtime).
pub fn check_admin(admin: &AdminSection) -> Result<(), String> {
    if let Some(t) = &admin.tls {
        check_admin_client_auth(t)?;
    }
    let Some(m) = &admin.management else {
        return Ok(());
    };
    if !cfg!(feature = "management") {
        return Err(
            "admin.management: this conduit was built without the `management` \
                    feature"
                .into(),
        );
    }
    let Some(listen) = &admin.listen else {
        return Err("admin.management needs admin.listen".into());
    };
    if m.database.trim().is_empty() {
        return Err("admin.management.database is required".into());
    }
    let positive = |name: &str, d: &Dur| {
        if d.0.is_zero() {
            Err(format!("admin.management.{name} must be positive"))
        } else {
            Ok(())
        }
    };
    positive("session_lifetime", &m.session_lifetime)?;
    positive("session_idle_timeout", &m.session_idle_timeout)?;
    if m.session_idle_timeout.0 > m.session_lifetime.0 {
        return Err(
            "admin.management.session_idle_timeout must not exceed session_lifetime".into(),
        );
    }
    if m.session_lifetime.0 > Duration::from_secs(30 * 86_400) {
        return Err("admin.management.session_lifetime must be at most 30d".into());
    }
    if m.audit_retention.0 < Duration::from_secs(86_400)
        || m.audit_retention.0 > Duration::from_secs(10 * 365 * 86_400)
    {
        return Err("admin.management.audit_retention must be between 1d and 3650d".into());
    }
    if !(10..=100_000).contains(&m.revision_retention) {
        return Err("admin.management.revision_retention must be between 10 and 100000".into());
    }
    if m.console && !cfg!(feature = "console") {
        return Err(
            "admin.management.console: this conduit was built without the `console` \
                    feature"
                .into(),
        );
    }
    if admin.tls.is_none() && !is_loopback(listen) && !m.allow_insecure_http {
        return Err(format!(
            "admin.management on {listen} (not loopback) needs admin.tls, or \
             allow_insecure_http: true to send credentials unencrypted"
        ));
    }
    if let Some(p) = &m.public_url
        && !p.https()
        && !p.is_loopback()
        && !m.allow_insecure_http
    {
        return Err(format!(
            "admin.management.public_url {}: http:// sends passwords and session cookies \
             unencrypted between browsers and the proxy; use https:// (or allow_insecure_http: \
             true)",
            p.origin()
        ));
    }
    check_management_real_ip(&m.real_ip).map_err(|e| format!("admin.management.real_ip: {e}"))?;
    check_audit_export(&m.audit_export)?;
    if let Some(o) = &m.oidc {
        check_oidc(o, m).map_err(|e| format!("admin.management.oidc: {e}"))?;
    }
    if m.password_login == PasswordLogin::Off && m.oidc.is_none() {
        return Err(
            "admin.management.password_login: false needs oidc: without a provider \
                    nobody could sign in to the console (API tokens and `conduit manage` \
                    would still work)"
                .into(),
        );
    }
    if m.password_login == PasswordLogin::Loopback
        && m.real_ip.trusted.is_empty()
        && m.public_url.as_ref().is_some_and(|p| !p.is_loopback())
    {
        // A proxy on this host would make every browser behind it look local, and the only
        // other sign of the proxy, the Host it forwards, is the client's to choose.
        return Err(
            "admin.management.password_login: loopback with a public_url needs \
             real_ip.trusted to list the proxy, so that requests through it are not taken \
             for local ones"
                .into(),
        );
    }
    if m.password_login == PasswordLogin::Loopback
        && crate::realip::trusts_cloudflare(&m.real_ip.trusted)
    {
        // Cloudflare never connects on behalf of a browser on this host, so through those
        // addresses only a forged header can name a loopback client.
        return Err(
            "admin.management.password_login: loopback cannot be combined with real_ip.trusted \
             naming cloudflare: any Cloudflare account can send requests from those addresses \
             with a header naming 127.0.0.1, and a browser behind Cloudflare is never local \
             (with Cloudflare Tunnel, trust the loopback address cloudflared connects from)"
                .into(),
        );
    }
    Ok(())
}

fn check_admin_client_auth(t: &AdminTls) -> Result<(), String> {
    let Some(ca) = &t.client_ca else {
        if !t.client_names.is_empty() {
            return Err("admin.tls.client_names needs client_ca".into());
        }
        return Ok(());
    };
    crate::tls::read_cas(ca).map_err(|e| format!("admin.tls.client_ca {e}"))?;
    for n in &t.client_names {
        if n.trim().is_empty() || n.trim() != n || n.contains(['*', ',']) {
            return Err(format!(
                "admin.tls.client_names: {n:?} must be one exact DNS name or URI (no \
                 wildcards, lists or surrounding spaces)"
            ));
        }
    }
    Ok(())
}

fn check_audit_export(list: &[AuditExport]) -> Result<(), String> {
    let mut names = std::collections::HashSet::new();
    for x in list {
        let name = &x.name;
        let e = |why: String| format!("admin.management.audit_export {name:?}: {why}");
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err(e("name is 1 to 64 of a-z, 0-9, - and _".into()));
        }
        if !names.insert(name.as_str()) {
            return Err(e("name is used twice".into()));
        }
        match (&x.file, &x.syslog) {
            (Some(f), None) => {
                let path = Path::new(&f.path);
                if !path.is_absolute() {
                    return Err(e(format!("file.path {} is not absolute", f.path)));
                }
                let dir = path.parent().unwrap_or(Path::new("/"));
                if !dir.is_dir() {
                    return Err(e(format!("directory {} does not exist", dir.display())));
                }
            }
            (None, Some(s)) => check_audit_syslog(s).map_err(|w| e(format!("syslog: {w}")))?,
            _ => return Err(e("give exactly one of file and syslog".into())),
        }
    }
    Ok(())
}

/// The host and port of a syslog `address`.
pub fn syslog_host_port(address: &str) -> Result<(String, u16), String> {
    let (host, port) = if let Some(rest) = address.strip_prefix('[') {
        let (h, p) = rest
            .split_once("]:")
            .ok_or("address is host:port ([v6]:port)")?;
        (h, p)
    } else {
        address
            .rsplit_once(':')
            .filter(|(h, _)| !h.is_empty() && !h.contains(':'))
            .ok_or("address is host:port ([v6]:port)")?
    };
    let port = port
        .parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or("address has no valid port")?;
    Ok((host.to_string(), port))
}

fn check_audit_syslog(s: &AuditSyslog) -> Result<(), String> {
    let (host, _) = syslog_host_port(&s.address)?;
    let loopback = host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    let tls = s.transport == SyslogTransport::Tls;
    if !tls && !loopback && !s.allow_insecure {
        return Err(format!(
            "{} to {} sends the audit log unencrypted; use transport: tls (or \
             allow_insecure: true)",
            if s.transport == SyslogTransport::Udp {
                "udp"
            } else {
                "tcp"
            },
            s.address
        ));
    }
    let tls_only = [
        ("ca", s.ca.is_some()),
        ("server_name", s.server_name.is_some()),
        ("client_cert", s.client_cert.is_some()),
        ("client_key", s.client_key.is_some()),
    ];
    if !tls && let Some((k, _)) = tls_only.iter().find(|(_, set)| *set) {
        return Err(format!("{k} is for transport: tls"));
    }
    if s.client_cert.is_some() != s.client_key.is_some() {
        return Err("client_cert and client_key go together".into());
    }
    if let Some(ca) = &s.ca {
        crate::tls::read_cas(ca).map_err(|e| format!("ca {e}"))?;
    }
    if let (Some(cert), Some(key)) = (&s.client_cert, &s.client_key) {
        let read = |f: &str| std::fs::read(f).map_err(|e| format!("{f}: {e}"));
        let c = openssl::x509::X509::from_pem(&read(cert)?)
            .map_err(|e| format!("client_cert {cert}: {e}"))?;
        let k = openssl::pkey::PKey::private_key_from_pem(&read(key)?)
            .map_err(|e| format!("client_key {key}: {e}"))?;
        let public = c
            .public_key()
            .map_err(|e| format!("client_cert {cert}: {e}"))?;
        if !public.public_eq(&k) {
            return Err(format!(
                "client_key {key} does not match client_cert {cert}"
            ));
        }
    }
    if s.app_name.is_empty()
        || s.app_name.len() > 48
        || !s.app_name.bytes().all(|b| (33..=126).contains(&b))
    {
        return Err("app_name is 1 to 48 printable ASCII characters without spaces".into());
    }
    Ok(())
}

fn check_management_real_ip(r: &ManagementRealIp) -> Result<(), String> {
    crate::realip::RealIp::new(&r.header, &r.trusted, r.recursive)?;
    for t in &r.trusted {
        if crate::realip::Cidr::parse(t).is_ok_and(|c| c.prefix() == 0) {
            return Err(format!(
                "trusted {t:?} trusts every address, so any client could name its own address \
                 (and pass password_login: loopback); list the proxies' addresses"
            ));
        }
    }
    Ok(())
}

/// `https://` URL, or `http://` to a loopback host (a provider on this machine).
pub fn oidc_url_ok(url: &str) -> bool {
    let Ok(u) = url.parse::<http::Uri>() else {
        return false;
    };
    let host = u
        .host()
        .unwrap_or_default()
        .trim_start_matches('[')
        .trim_end_matches(']');
    match u.scheme_str() {
        Some("https") => !host.is_empty(),
        Some("http") => {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        }
        _ => false,
    }
}

fn check_oidc(o: &OidcSection, m: &ManagementSection) -> Result<(), String> {
    if !oidc_url_ok(&o.issuer) {
        return Err("issuer must be an https:// URL (http:// only for a loopback provider)".into());
    }
    if o.client_id.is_empty() || o.client_id.len() > 255 {
        return Err("client_id must be 1 to 255 bytes".into());
    }
    match (o.client_auth, o.client_secret.as_deref()) {
        (OidcClientAuth::None, Some(_)) => {
            return Err("client_auth: none is a public client and takes no client_secret".into());
        }
        (OidcClientAuth::None, None) => {}
        (_, Some(s)) if !s.is_empty() => {}
        _ => {
            return Err(
                "client_secret is needed (or client_auth: none for a public client)".into(),
            );
        }
    }
    let redirect = match (o.redirect_url.is_empty(), &m.public_url) {
        (false, _) => o.redirect_url.clone(),
        (true, Some(p)) => p.callback_url(),
        (true, None) => {
            return Err(
                "redirect_url is required (or admin.management.public_url, which gives it)".into(),
            );
        }
    };
    let cb = redirect
        .parse::<http::Uri>()
        .map_err(|_| "redirect_url is not a URL".to_string())?;
    if !matches!(cb.scheme_str(), Some("https" | "http")) || cb.host().is_none() {
        return Err("redirect_url must be an absolute http(s) URL".into());
    }
    if cb.path() != "/api/v1/auth/oidc/callback" || cb.query().is_some() {
        return Err("redirect_url must end in /api/v1/auth/oidc/callback, with no query".into());
    }
    if let Some(p) = &m.public_url {
        let same = match (cb.scheme_str(), cb.authority()) {
            (Some(scheme), Some(a)) => p.is_origin(&format!("{scheme}://{a}")),
            _ => false,
        };
        if !same {
            return Err(format!(
                "redirect_url must be on public_url ({}): the provider sends the browser back \
                 there, and the sign-in's cookie only goes to the origin that set it",
                p.origin()
            ));
        }
    }
    if o.roles.claim.is_empty() {
        return Err("roles.claim must name a claim".into());
    }
    if o.roles.admin.is_empty() && o.roles.viewer.is_empty() {
        return Err("roles needs at least one admin or viewer value".into());
    }
    if o.username_claim.is_empty() {
        return Err("username_claim must name a claim".into());
    }
    if o.scopes.iter().any(|s| s.is_empty() || s.contains(' ')) {
        return Err("scopes must be single words".into());
    }
    if o.session_lifetime.0.is_zero() || o.session_lifetime.0 > m.session_lifetime.0 {
        return Err(
            "session_lifetime must be positive and at most management's session_lifetime".into(),
        );
    }
    if o.label
        .as_ref()
        .is_some_and(|l| l.is_empty() || l.chars().count() > 40)
    {
        return Err("label must be 1 to 40 characters".into());
    }
    Ok(())
}

pub fn parse(text: &str) -> Result<Config, String> {
    yaml(text)
}

/// Reads YAML 1.2 the way the config file is read: only `true`/`false` are booleans,
/// duplicate keys are errors, and errors name the line and column without quoting the
/// file (it holds secrets, and errors go to the log and `/status`).
pub fn yaml<'de, T: Deserialize<'de>>(text: &'de str) -> Result<T, String> {
    let options = serde_saphyr::options! {
        strict_booleans: true,
        with_snippet: false,
    };
    serde_saphyr::from_str_with_options(text, options).map_err(|e| match e {
        // The crate's own wording points at its Options, which operators cannot set.
        serde_saphyr::Error::DuplicateMappingKey { key, location } => format!(
            "duplicate key {} at line {}, column {}",
            key.as_deref().unwrap_or("(not a plain value)"),
            location.line(),
            location.column()
        ),
        e => e.to_string(),
    })
}

/// A section left empty (everything under `default_site:` commented out) reads as null:
/// take it as the section's defaults, as if it were not written.
fn or_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Reads a map in place of the value the visitor was asked for, keeping the
/// deserializer's own error positions.
fn from_map<'de, T: Deserialize<'de>, A: MapAccess<'de>>(map: A) -> Result<T, A::Error> {
    T::deserialize(MapAccessDeserializer::new(map))
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct ServerSection {
    /// Worker threads shared by every listener.
    pub threads: usize,
    /// How the worker threads share work. false (default): one single-threaded runtime per
    /// thread (thread per core); each connection stays on the thread it was handed to at
    /// accept, chosen at random, so there is no cross-thread scheduling, and no rebalancing
    /// either. true: one Tokio runtime whose threads steal tasks from each other, which
    /// evens out a few heavy long-lived connections at the cost of throughput and latency
    /// for many ordinary ones (see the README's benchmark notes).
    pub work_stealing: bool,
    pub pid_file: String,
    pub upgrade_sock: String,
    /// Where stderr goes once daemonized. Stays on stderr when unset.
    pub error_log: Option<String>,
    /// Idle upstream connections kept per worker thread.
    pub upstream_keepalive_pool_size: usize,
    /// How long a process that is stopping (SIGTERM) or being replaced (SIGQUIT during an
    /// upgrade) keeps finishing in-flight requests. Pingora waits this long unconditionally.
    pub shutdown_grace: Dur,
    /// Extra time for worker runtimes to wind down after the grace period.
    pub shutdown_timeout: Dur,
    /// Let the kernel back the heap with transparent huge pages. Under the common `always`
    /// policy that adds 2 MB per allocator arena, roughly doubling idle memory, for about 1%
    /// more throughput. Off: conduit opts its own process out.
    pub transparent_huge_pages: bool,
    /// Per-connection write buffer on the listeners. A response whose header and body fit
    /// leaves in one write (and one packet) instead of two. A `Content-Length` body is
    /// flushed when complete or when the buffer fills, so at most this much waits while an
    /// upstream stalls mid-body; chunked bodies are flushed chunk by chunk. 0: unbuffered.
    pub write_buffer: Size,
    /// HTTP/1.x: how long a new connection may wait before its first request, and how long a
    /// request header may take once its first byte is in (nginx's `client_header_timeout`).
    /// A slow body is bound by the site's timeouts instead.
    pub client_header_timeout: Dur,
}

/// `server.client_header_timeout`: at least 1 s (Pingora counts the first wait in seconds).
pub fn check_server(s: &ServerSection) -> Result<(), String> {
    let t = s.client_header_timeout.0;
    if t < Duration::from_secs(1) || t > Duration::from_secs(3600) {
        return Err("server.client_header_timeout must be between 1s and 1h".into());
    }
    Ok(())
}

impl Default for ServerSection {
    fn default() -> Self {
        ServerSection {
            threads: 2,
            work_stealing: false,
            pid_file: "/run/conduit/conduit.pid".into(),
            upgrade_sock: "/run/conduit/upgrade.sock".into(),
            error_log: None,
            upstream_keepalive_pool_size: 128,
            shutdown_grace: Dur(Duration::from_secs(60)),
            shutdown_timeout: Dur(Duration::from_secs(5)),
            transparent_huge_pages: false,
            write_buffer: Size(Some(16 << 10)),
            client_header_timeout: Dur(Duration::from_secs(60)),
        }
    }
}

#[derive(Debug, Deserialize, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct ListenSection {
    pub http: Vec<String>,
    pub https: Vec<String>,
    /// PROXY protocol (versions 1 and 2) from layer-4 load balancers on some of the
    /// addresses above.
    pub proxy_protocol: Option<ProxyProtocolSection>,
    /// HTTP/2 without TLS (prior knowledge, RFC 9113 section 3.3) on the `http` addresses,
    /// next to HTTP/1.1: a connection that opens with the HTTP/2 preface speaks HTTP/2.
    pub h2c: bool,
    /// TCP keepalive on accepted connections, so peers that vanished without a FIN are
    /// noticed on long idle connections (WebSocket, gRPC streams). Off: the system default.
    pub tcp_keepalive: Option<TcpKeepaliveSection>,
    /// HTTP/1.1 pipelining: answer requests a client sends before reading the previous
    /// response, in order. Off (Pingora's default): the first is answered, the connection
    /// closes and the client resends the rest on a new one.
    pub http1_pipelining: bool,
    /// WebSocket over HTTP/2 (RFC 8441): browsers on an HTTP/2 connection open WebSockets as
    /// streams on it (an extended CONNECT) instead of new HTTP/1.1 connections. conduit
    /// passes each one to the upstream as an ordinary HTTP/1.1 WebSocket upgrade.
    pub h2_websocket: bool,
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProxyProtocolSection {
    /// The listening addresses (as written under `http` or `https`) that expect a header.
    pub listeners: Vec<String>,
    /// The balancers' addresses (CIDRs, or `cloudflare`): connections from anyone else to
    /// these listeners are closed.
    pub trusted: Vec<String>,
    /// How long a connection may take to send its header.
    #[serde(default = "proxy_protocol_timeout")]
    pub timeout: Dur,
}

fn proxy_protocol_timeout() -> Dur {
    Dur(Duration::from_secs(5))
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct TcpKeepaliveSection {
    /// Idle time before the first probe.
    pub idle: Dur,
    /// Time between probes.
    pub interval: Dur,
    /// Unanswered probes before the connection is closed.
    pub count: usize,
    /// TCP_USER_TIMEOUT: how long sent data may stay unacknowledged before the connection
    /// is closed; 0 leaves the system default.
    pub user_timeout: Dur,
}

impl Default for TcpKeepaliveSection {
    fn default() -> Self {
        TcpKeepaliveSection {
            idle: Dur(Duration::from_secs(60)),
            interval: Dur(Duration::from_secs(10)),
            count: 6,
            user_timeout: Dur(Duration::ZERO),
        }
    }
}

/// `listen`: listener options that refer to the listed addresses.
pub fn check_listen(l: &ListenSection) -> Result<(), String> {
    let all: Vec<&String> = l.http.iter().chain(&l.https).collect();
    if let Some(p) = &l.proxy_protocol {
        let e = |why: String| format!("listen.proxy_protocol: {why}");
        if p.listeners.is_empty() {
            return Err(e("listeners names none of the listen addresses".into()));
        }
        for a in &p.listeners {
            if !all.contains(&a) {
                return Err(e(format!(
                    "{a:?} is not one of the listen.http or listen.https addresses"
                )));
            }
            a.parse::<std::net::SocketAddr>()
                .map_err(|_| e(format!("{a:?} must be ip:port to be matched")))?;
        }
        if p.trusted.is_empty() {
            return Err(e(
                "trusted is empty: list the load balancers' addresses, or any client could \
                 name its own address"
                    .into(),
            ));
        }
        if p.trusted
            .iter()
            .any(|t| t.eq_ignore_ascii_case("cloudflare"))
        {
            // Cloudflare's ranges carry every Cloudflare customer's traffic: another
            // customer's Spectrum application without PROXY protocol could pass bytes of its
            // choosing, a forged header included, from those addresses.
            return Err(e(
                "trusted must not be `cloudflare`: those addresses carry every Cloudflare \
                 customer's traffic, and another customer's Spectrum application could send a \
                 header of its choosing; list addresses only your own balancers use (BYOIP \
                 or dedicated egress)"
                    .into(),
            ));
        }
        let cidrs =
            crate::realip::parse_list(&p.trusted).map_err(|w| e(format!("trusted: {w}")))?;
        if cidrs.iter().any(|c| c.prefix() == 0) {
            return Err(e(
                "trusted must not include every address (0.0.0.0/0, ::/0): any client could \
                 name its own address"
                    .into(),
            ));
        }
        if p.timeout.0.is_zero() || p.timeout.0 > Duration::from_secs(60) {
            return Err(e("timeout must be between 1ms and 60s".into()));
        }
    }
    if l.h2c && l.http.is_empty() {
        return Err("listen.h2c needs listen.http addresses".into());
    }
    if let Some(k) = &l.tcp_keepalive {
        let secs = |d: &Dur| d.0.as_secs();
        if secs(&k.idle) == 0 || secs(&k.interval) == 0 {
            return Err(
                "listen.tcp_keepalive: idle and interval are whole seconds, at least 1s".into(),
            );
        }
        if !(1..=127).contains(&k.count) {
            return Err("listen.tcp_keepalive: count must be between 1 and 127".into());
        }
    }
    Ok(())
}

/// Operator endpoints: `/metrics` (Prometheus), `/healthz`, `/status` (JSON), and with
/// `management` the authenticated management API under `/api/v1`.
#[derive(Debug, Deserialize, Clone, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct AdminSection {
    /// e.g. `127.0.0.1:9180`. Off when unset. Never expose it publicly.
    pub listen: Option<String>,
    /// Serve the admin listener over TLS. Read at start; a new certificate needs a restart
    /// or graceful upgrade.
    pub tls: Option<AdminTls>,
    /// Accounts, sessions, configuration revisions and audit. Headless without it.
    pub management: Option<ManagementSection>,
    /// `Strict-Transport-Security` on responses a browser receives over HTTPS (TLS on this
    /// listener, or `management.public_url` on `https://`).
    pub hsts: AdminHsts,
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AdminTls {
    pub cert: String,
    pub key: String,
    /// CA certificates (PEM) for client certificates. Set: every connection must present a
    /// certificate they sign, or the handshake fails (mutual TLS), so only the reverse proxy
    /// and the clients given one can reach the listener at all.
    #[serde(default)]
    pub client_ca: Option<String>,
    /// With `client_ca`: accept only certificates naming one of these, as a DNS name or a URI
    /// (a SPIFFE ID) in the subject alternative names, or as the common name when the
    /// certificate has neither. Empty: any certificate the CAs sign.
    #[serde(default)]
    pub client_names: Vec<String>,
}

/// `admin.hsts`: a `Strict-Transport-Security` value (`max-age=…`, optionally
/// `includeSubDomains` and `preload`), or `false` for none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminHsts(pub Option<String>);

impl Default for AdminHsts {
    fn default() -> Self {
        AdminHsts(Some("max-age=31536000".into()))
    }
}

impl AdminHsts {
    /// A header value as RFC 6797 defines it: `max-age` once (seconds), `includeSubDomains`
    /// and `preload` at most once each, nothing else.
    pub fn parse(v: &str) -> Result<AdminHsts, String> {
        let e = |why: &str| format!("admin.hsts {v:?}: {why}");
        let (mut age, mut sub, mut preload) = (None, false, false);
        for d in v.split(';').map(str::trim).filter(|d| !d.is_empty()) {
            let lower = d.to_ascii_lowercase();
            if let Some(n) = lower.strip_prefix("max-age=") {
                let n: u64 = n
                    .trim_matches('"')
                    .parse()
                    .map_err(|_| e("max-age is a number of seconds"))?;
                if age.replace(n).is_some() {
                    return Err(e("max-age is given twice"));
                }
            } else if lower == "includesubdomains" && !sub {
                sub = true;
            } else if lower == "preload" && !preload {
                preload = true;
            } else {
                return Err(e(&format!(
                    "{d:?} is not max-age=…, includeSubDomains or preload (each once)"
                )));
            }
        }
        if age.is_none() {
            return Err(e("max-age=… is required"));
        }
        Ok(AdminHsts(Some(v.trim().to_string())))
    }
}

impl<'de> Deserialize<'de> for AdminHsts {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Text(String),
        }
        match Raw::deserialize(d)? {
            Raw::Bool(false) => Ok(AdminHsts(None)),
            Raw::Bool(true) => Ok(AdminHsts::default()),
            Raw::Text(t) => AdminHsts::parse(&t).map_err(serde::de::Error::custom),
        }
    }
}

/// Who may read `/metrics` and `/healthz` once management is on.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum MonitoringAccess {
    /// No credentials, as without management (existing scrapers keep working).
    #[default]
    Open,
    /// A session or API token with at least the viewer role.
    Authenticated,
}

/// Who writes the live configuration file once management is on.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ConfigOwnership {
    /// Direct edits still apply through the watcher and are recorded as external revisions.
    #[default]
    Shared,
    /// Only the management API and CLI change it; direct edits are recorded and not applied.
    Exclusive,
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct ManagementSection {
    /// The SQLite file (created with mode 0600). Its directory must exist.
    pub database: String,
    pub monitoring: MonitoringAccess,
    pub config_ownership: ConfigOwnership,
    /// Absolute lifetime of a browser session.
    pub session_lifetime: Dur,
    /// A session unused this long ends.
    pub session_idle_timeout: Dur,
    /// Audit records older than this are deleted.
    pub audit_retention: Dur,
    /// Revisions whose full YAML is kept (for rollback and diffs); older ones keep metadata.
    pub revision_retention: u32,
    /// Allow management over plain HTTP on a non-loopback address. Credentials and session
    /// cookies then cross the network unencrypted.
    pub allow_insecure_http: bool,
    /// Host names the admin listener answers management requests for, besides IP addresses
    /// and `localhost` (e.g. `conduit-admin.example.com`). Other `Host` headers are refused,
    /// which stops DNS rebinding from a hostile web page.
    pub allowed_hosts: Vec<String>,
    /// Serve the web console under `/console/` (needs a binary built with the `console`
    /// feature).
    pub console: bool,
    /// Sign-in through an OpenID Connect provider (Authentik, ZITADEL, …), next to local
    /// accounts.
    pub oidc: Option<OidcSection>,
    /// Who may sign in with a username and password: `true`, `false` (single sign-on only)
    /// or `loopback` (only from this host, e.g. through an SSH tunnel).
    pub password_login: PasswordLogin,
    /// Where people open the console when a reverse proxy, load balancer or tunnel stands in
    /// front of the admin listener and speaks to browsers for it (e.g.
    /// `https://conduit-admin.example.com`). Unset: browsers reach the listener directly.
    pub public_url: Option<PublicUrl>,
    /// The client address of requests that come through that proxy.
    pub real_ip: ManagementRealIp,
    /// Copies of the audit log for a SIEM or log pipeline: every record, in order, at least
    /// once, from the database (which stays the record of truth).
    pub audit_export: Vec<AuditExport>,
}

/// One destination for the audit log: exactly one of `file` and `syslog`.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuditExport {
    /// Names the destination's progress in the database: renaming it starts over.
    pub name: String,
    #[serde(default)]
    pub file: Option<AuditFile>,
    #[serde(default)]
    pub syslog: Option<AuditSyslog>,
}

/// JSON Lines appended to a file, for a log shipper (Fluent Bit, Vector, Filebeat, the
/// Splunk forwarder…). Rotating it by renaming (logrotate `create`) is noticed.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuditFile {
    /// Absolute path; created owner-only. Its directory must exist.
    pub path: String,
}

/// Syslog (RFC 5424) to a collector or a SIEM.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AuditSyslog {
    /// `host:port` (an IPv6 address in brackets).
    pub address: String,
    #[serde(default)]
    pub transport: SyslogTransport,
    /// `tls`: CA certificates (PEM) for the collector instead of the system store.
    #[serde(default)]
    pub ca: Option<String>,
    /// `tls`: the name the collector's certificate must carry; the address's host by default.
    #[serde(default)]
    pub server_name: Option<String>,
    /// `tls`: a client certificate and key (PEM) for collectors that require one.
    #[serde(default)]
    pub client_cert: Option<String>,
    #[serde(default)]
    pub client_key: Option<String>,
    #[serde(default)]
    pub facility: SyslogFacility,
    /// APP-NAME in each message.
    #[serde(default = "syslog_default_app_name")]
    pub app_name: String,
    /// Allow `tcp` or `udp` to an address other than loopback: the audit log (names,
    /// addresses, what changed) then crosses the network unencrypted.
    #[serde(default)]
    pub allow_insecure: bool,
}

fn syslog_default_app_name() -> String {
    "conduit".into()
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SyslogTransport {
    /// RFC 5425: octet-counted messages over TLS.
    #[default]
    Tls,
    /// RFC 6587 octet counting over plain TCP.
    Tcp,
    /// RFC 5426: one message per datagram; lost without notice when the network or the
    /// collector drops it.
    Udp,
}

impl SyslogTransport {
    pub fn name(self) -> &'static str {
        match self {
            SyslogTransport::Tls => "tls",
            SyslogTransport::Tcp => "tcp",
            SyslogTransport::Udp => "udp",
        }
    }
}

/// Syslog facilities that suit an audit trail.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum SyslogFacility {
    User,
    Daemon,
    Auth,
    #[default]
    Authpriv,
    Local0,
    Local1,
    Local2,
    Local3,
    Local4,
    Local5,
    Local6,
    Local7,
}

impl SyslogFacility {
    pub fn code(self) -> u8 {
        match self {
            SyslogFacility::User => 1,
            SyslogFacility::Daemon => 3,
            SyslogFacility::Auth => 4,
            SyslogFacility::Authpriv => 10,
            SyslogFacility::Local0 => 16,
            SyslogFacility::Local1 => 17,
            SyslogFacility::Local2 => 18,
            SyslogFacility::Local3 => 19,
            SyslogFacility::Local4 => 20,
            SyslogFacility::Local5 => 21,
            SyslogFacility::Local6 => 22,
            SyslogFacility::Local7 => 23,
        }
    }
}

/// The origin browsers use for management behind a reverse proxy: `https://host`, with a
/// port when it is not the scheme's default, published at the root of the host (the console
/// lives at `/console/` and the API at `/api/`). State-changing requests from a page there
/// pass the `Origin` check, its host passes the `Host` check, session cookies get `Secure`
/// and the `__Host-` name on `https://`, and single sign-on's callback defaults to it.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(try_from = "String")]
pub struct PublicUrl {
    https: bool,
    /// Lower case; an IPv6 literal keeps its brackets.
    host: String,
    /// Only when it is not the scheme's default.
    port: Option<u16>,
}

impl TryFrom<String> for PublicUrl {
    type Error = String;
    fn try_from(s: String) -> Result<PublicUrl, String> {
        PublicUrl::parse(&s)
    }
}

impl PublicUrl {
    pub fn parse(s: &str) -> Result<PublicUrl, String> {
        let e = |why: &str| format!("public_url {s:?}: {why}");
        if s.contains('#') {
            return Err(e("must not have a fragment"));
        }
        let u: http::Uri = s.parse().map_err(|_| {
            e("is not a URL (write an internationalised host name in its xn-- form)")
        })?;
        let https = match u.scheme_str() {
            Some(x) if x.eq_ignore_ascii_case("https") => true,
            Some(x) if x.eq_ignore_ascii_case("http") => false,
            _ => return Err(e("must start with https://")),
        };
        let authority = u.authority().ok_or_else(|| e("has no host"))?;
        if authority.as_str().contains('@') {
            return Err(e("must not hold a user name or password"));
        }
        let host = authority.host().to_ascii_lowercase();
        if host.is_empty() || host == "[]" {
            return Err(e("has no host"));
        }
        if u.query().is_some() {
            return Err(e("must not have a query"));
        }
        if !matches!(u.path(), "" | "/") {
            return Err(e(
                "must be the root of a host: the console lives at /console/ and the API at \
                 /api/, so the proxy must publish the admin listener at a host's root, not \
                 under a path",
            ));
        }
        let default = if https { 443 } else { 80 };
        let port = match authority.port() {
            Some(p) => Some(p.as_u16()).filter(|p| *p != default),
            None if authority.as_str().ends_with(':') => return Err(e("has an empty port")),
            None => None,
        };
        Ok(PublicUrl { https, host, port })
    }

    pub fn https(&self) -> bool {
        self.https
    }

    /// The host, lower case (an IPv6 literal in brackets).
    pub fn host(&self) -> &str {
        &self.host
    }

    fn default_port(&self) -> u16 {
        if self.https { 443 } else { 80 }
    }

    /// `https://host[:port]`, as browsers send it in `Origin`.
    pub fn origin(&self) -> String {
        let scheme = if self.https { "https" } else { "http" };
        match self.port {
            Some(p) => format!("{scheme}://{}:{p}", self.host),
            None => format!("{scheme}://{}", self.host),
        }
    }

    /// Single sign-on's callback on this origin.
    pub fn callback_url(&self) -> String {
        format!("{}/api/v1/auth/oidc/callback", self.origin())
    }

    /// Whether an `Origin` header is this origin.
    pub fn is_origin(&self, origin: &str) -> bool {
        PublicUrl::parse(origin.trim()).is_ok_and(|o| o == *self)
    }

    /// Whether a `Host` header names this host and port.
    pub fn is_host(&self, host_header: &str) -> bool {
        let h = host_header.trim();
        let (name, port) = if h.starts_with('[') {
            match h.split_once(']') {
                Some((n, rest)) => (format!("{n}]"), rest.strip_prefix(':')),
                None => return false,
            }
        } else {
            match h.rsplit_once(':') {
                Some((n, p)) => (n.to_string(), Some(p)),
                None => (h.to_string(), None),
            }
        };
        let port = match port {
            None => self.default_port(),
            Some(p) => match p.parse::<u16>() {
                Ok(p) => p,
                Err(_) => return false,
            },
        };
        name.eq_ignore_ascii_case(&self.host) && port == self.port.unwrap_or(self.default_port())
    }

    /// Whether the host is this machine (`localhost` or a loopback address).
    pub fn is_loopback(&self) -> bool {
        let h = self.host.trim_start_matches('[').trim_end_matches(']');
        h == "localhost"
            || h.parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }
}

/// The client address of management requests that come through a reverse proxy, read as
/// the proxy's own `real_ip` reads it: from `header`, only when the connection comes from a
/// `trusted` address. It is what the audit log records, what sign-in throttling counts and
/// what `password_login: loopback` checks. With nothing trusted, the connection's address is
/// the client's and the header is ignored.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct ManagementRealIp {
    /// The header the proxy adds; `X-Forwarded-For` (what nginx, HAProxy, Traefik, Caddy and
    /// cloudflared send) by default.
    pub header: String,
    /// The proxies' addresses: CIDRs, or `cloudflare` for Cloudflare's published ranges.
    pub trusted: Vec<String>,
    /// Walk a comma-separated header from the right, skipping trusted addresses, so a chain
    /// of proxies reports the first address none of them is.
    pub recursive: bool,
}

impl Default for ManagementRealIp {
    fn default() -> Self {
        ManagementRealIp {
            header: "X-Forwarded-For".into(),
            trusted: Vec::new(),
            recursive: true,
        }
    }
}

/// Password sign-in to management: the console's form and `POST /api/v1/auth/login`, and the
/// sessions it creates. API tokens, single sign-on and `conduit manage` are never affected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PasswordLogin {
    #[default]
    On,
    /// Only from a loopback address (an SSH tunnel to the admin listener): everyone else signs
    /// in through the provider, and a password stays as the way in when it is down.
    Loopback,
    /// Never; single sign-on only. Local accounts are kept for when it is turned on again.
    Off,
}

impl PasswordLogin {
    /// Whether a client at `ip` may sign in with a password or use such a session.
    pub fn allows(self, ip: &str) -> bool {
        match self {
            PasswordLogin::On => true,
            PasswordLogin::Off => false,
            PasswordLogin::Loopback => ip
                .parse::<std::net::IpAddr>()
                .is_ok_and(|a| a.to_canonical().is_loopback()),
        }
    }
}

impl<'de> Deserialize<'de> for PasswordLogin {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Word(String),
        }
        match Raw::deserialize(d)? {
            Raw::Bool(true) => Ok(PasswordLogin::On),
            Raw::Bool(false) => Ok(PasswordLogin::Off),
            Raw::Word(w) if w == "loopback" => Ok(PasswordLogin::Loopback),
            Raw::Word(w) => Err(serde::de::Error::custom(format!(
                "password_login is true, false or loopback, not {w:?}"
            ))),
        }
    }
}

/// An OpenID Connect provider for management sign-in: Authorization Code with PKCE; the ID
/// token is checked (signature, issuer, audience, lifetime, nonce) and its claims mapped to
/// a role. The identity is bound to issuer + subject, never to a name or e-mail address.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OidcSection {
    /// The issuer identifier, exactly as the provider's discovery document states it.
    pub issuer: String,
    pub client_id: String,
    /// Not needed with `client_auth: none` (a public client: PKCE only).
    #[serde(default)]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub client_auth: OidcClientAuth,
    /// This listener's callback, registered at the provider exactly:
    /// `https://<admin host>/api/v1/auth/oidc/callback`. Defaults to the callback on
    /// `public_url` when that is set.
    #[serde(default)]
    pub redirect_url: String,
    /// Requested scopes; `openid` is always added.
    #[serde(default = "oidc_default_scopes")]
    pub scopes: Vec<String>,
    /// The claim that names the account in conduit (made unique if a local account has it).
    #[serde(default = "oidc_default_username_claim")]
    pub username_claim: String,
    pub roles: OidcRoles,
    /// When set, the ID token's `acr` must be one of these (and they are requested).
    #[serde(default)]
    pub require_acr: Vec<String>,
    /// When set, the ID token's `amr` must contain one of these (e.g. `mfa`, `otp`, `hwk`).
    #[serde(default)]
    pub require_amr: Vec<String>,
    /// How long a session from this provider lasts: the longest a role removed at the
    /// provider keeps working here. At most `session_lifetime`.
    #[serde(default = "oidc_default_session_lifetime")]
    pub session_lifetime: Dur,
    /// Shown on the sign-in button ("Sign in with …").
    #[serde(default)]
    pub label: Option<String>,
    /// CA certificates for the provider's TLS (default: the system store).
    #[serde(default)]
    pub ca_file: Option<String>,
    /// Also read claims from the userinfo endpoint (some providers put groups only there).
    #[serde(default)]
    pub userinfo: bool,
    /// Signing out also ends the provider's session (RP-initiated logout), when the
    /// provider supports it.
    #[serde(default)]
    pub provider_logout: bool,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OidcClientAuth {
    #[default]
    ClientSecretBasic,
    ClientSecretPost,
    /// A public client: no secret, PKCE only.
    None,
}

/// Which claim values grant which role. Admin wins when both match; no match is refused.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OidcRoles {
    /// A claim name (`groups`, `urn:zitadel:iam:org:project:roles`) or a dotted path into
    /// nested claims (`realm_access.roles`). Strings, lists of strings and objects (their
    /// keys) are understood.
    pub claim: String,
    #[serde(default)]
    pub admin: Vec<String>,
    #[serde(default)]
    pub viewer: Vec<String>,
}

fn oidc_default_scopes() -> Vec<String> {
    vec!["openid".into(), "profile".into(), "email".into()]
}

fn oidc_default_username_claim() -> String {
    "preferred_username".into()
}

fn oidc_default_session_lifetime() -> Dur {
    Dur(Duration::from_secs(8 * 3600))
}

impl Default for ManagementSection {
    fn default() -> Self {
        ManagementSection {
            database: String::new(),
            monitoring: MonitoringAccess::Open,
            config_ownership: ConfigOwnership::Shared,
            session_lifetime: Dur(Duration::from_secs(12 * 3600)),
            session_idle_timeout: Dur(Duration::from_secs(30 * 60)),
            audit_retention: Dur(Duration::from_secs(365 * 86_400)),
            revision_retention: 200,
            allow_insecure_http: false,
            allowed_hosts: Vec::new(),
            console: false,
            oidc: None,
            password_login: PasswordLogin::On,
            public_url: None,
            real_ip: ManagementRealIp::default(),
            audit_export: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct Defaults {
    pub connect_timeout: Dur,
    pub read_timeout: Dur,
    pub write_timeout: Dur,
    /// How long an idle upstream connection waits in the pool for reuse.
    pub upstream_idle_timeout: Dur,
    /// How long an idle HTTP/1.1 client connection waits for its next request. A client's
    /// own `Keep-Alive: timeout=` is not followed.
    pub keepalive_timeout: Dur,
    pub max_body_size: Size,
    /// How much of a request body conduit reads before it connects to the upstream
    /// (nginx's `proxy_request_buffering`). Default `off`: the body streams.
    pub request_buffering: RequestBuffering,
    /// A buffered body larger than this goes to a file in `request_body_temp_dir` instead of
    /// memory (nginx's `client_body_buffer_size`). `0`: always memory.
    pub request_body_memory: Size,
    /// Where those files go (nginx's `client_body_temp_path`). Default: the system's
    /// temporary directory (`$TMPDIR`, else `/tmp`). The files have no name: nothing is left
    /// behind, even after a crash.
    pub request_body_temp_dir: Option<String>,
    /// gzip text-like responses the upstream left uncompressed.
    pub compression: bool,
    /// `Server` header of every response, sent exactly as written (no version is added). It
    /// replaces the upstream's own. Default `conduit`; `off`: conduit's responses carry none
    /// and the upstream's passes through.
    pub server_header: ServerHeader,
    /// What `X-Forwarded-For` the upstream gets: the client's entries followed by the real
    /// client address (`append`, nginx's `$proxy_add_x_forwarded_for`), or the real client
    /// address alone (`replace`, nginx's `$remote_addr`).
    pub forwarded_for: ForwardedFor,
    /// The page a client gets when a security plugin refuses it (403) or a limit holds it
    /// back (429, 503). A site's `block_page` overrides the keys it sets.
    pub block_page: BlockPageConfig,
}

/// `defaults.block_page` and a site's `block_page`: `off`, `false`, or settings. Keys left
/// out come from `defaults.block_page`, then from the built-in defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlockPageConfig {
    /// `false` (or `block_page: off`): the plain status page instead.
    pub enabled: Option<bool>,
    /// Who to contact, shown with the request id: an email address, an `https://` URL or text.
    pub contact: Option<String>,
    /// An HTML file used instead of the built-in page, with `{{placeholders}}`.
    pub template: Option<String>,
    /// `auto` (from `Accept-Language`), `en` or `id`.
    pub language: Option<BlockPageLanguage>,
}

/// The language of the block page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockPageLanguage {
    /// The client's `Accept-Language`, English when it names neither.
    #[default]
    Auto,
    En,
    Id,
}

impl<'de> Deserialize<'de> for BlockPageConfig {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Settings {
            #[serde(default)]
            enabled: Option<bool>,
            #[serde(default)]
            contact: Option<String>,
            #[serde(default)]
            template: Option<String>,
            #[serde(default)]
            language: Option<BlockPageLanguage>,
        }
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = BlockPageConfig;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("off, true or a map of block page settings")
            }
            fn visit_bool<E: de::Error>(self, on: bool) -> Result<BlockPageConfig, E> {
                Ok(BlockPageConfig {
                    enabled: Some(on),
                    ..BlockPageConfig::default()
                })
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<BlockPageConfig, E> {
                match v {
                    "off" | "false" => self.visit_bool(false),
                    "on" | "true" => self.visit_bool(true),
                    _ => Err(E::custom(format!(
                        "block_page: expected off, true or a map, got {v:?}"
                    ))),
                }
            }
            fn visit_unit<E: de::Error>(self) -> Result<BlockPageConfig, E> {
                Ok(BlockPageConfig::default())
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<BlockPageConfig, A::Error> {
                let s: Settings = from_map(map)?;
                Ok(BlockPageConfig {
                    enabled: s.enabled,
                    contact: s.contact,
                    template: s.template,
                    language: s.language,
                })
            }
        }
        d.deserialize_any(V)
    }
}

impl BlockPageConfig {
    /// This site's settings over `defaults`: each key the site sets wins.
    pub fn over(&self, defaults: &BlockPageConfig) -> BlockPageConfig {
        BlockPageConfig {
            enabled: self.enabled.or(defaults.enabled),
            contact: self.contact.clone().or_else(|| defaults.contact.clone()),
            template: self.template.clone().or_else(|| defaults.template.clone()),
            language: self.language.or(defaults.language),
        }
    }
}

/// `defaults.forwarded_for` and a site's `forwarded_for`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForwardedFor {
    /// The client's own `X-Forwarded-For` values, then the real client address.
    #[default]
    Append,
    /// Only the real client address (after `real_ip`): entries a client wrote are dropped,
    /// so an upstream that counts proxies from the right cannot be handed a forged address.
    Replace,
}

/// `defaults.server_header`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerHeader {
    /// `off` (or `false`): no `Server` from conduit.
    Off,
    /// The value as written; `runtime::build` checks it.
    Value(String),
}

impl Default for ServerHeader {
    fn default() -> Self {
        ServerHeader::Value("conduit".into())
    }
}

impl<'de> Deserialize<'de> for ServerHeader {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // Read as a string, so the YAML reader hands `false` over as the word, like `off`.
        let v = String::deserialize(d)?;
        Ok(match v.as_str() {
            "off" | "false" => ServerHeader::Off,
            _ => ServerHeader::Value(v),
        })
    }
}

impl Default for Defaults {
    fn default() -> Self {
        Defaults {
            connect_timeout: Dur(Duration::from_secs(10)),
            read_timeout: Dur(Duration::from_secs(90)),
            write_timeout: Dur(Duration::from_secs(90)),
            upstream_idle_timeout: Dur(Duration::from_secs(60)),
            keepalive_timeout: Dur(Duration::from_secs(75)),
            max_body_size: Size(Some(2000 << 20)),
            request_buffering: RequestBuffering::default(),
            request_body_memory: Size(Some(1 << 20)),
            request_body_temp_dir: None,
            compression: true,
            server_header: ServerHeader::default(),
            forwarded_for: ForwardedFor::Append,
            block_page: BlockPageConfig::default(),
        }
    }
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct AccessLogSection {
    /// File receiving one JSON object per request. Logging is off when unset.
    pub path: Option<String>,
    /// Lines buffered in memory before new lines are dropped (counted and reported), split
    /// evenly across the worker threads, at least 1024 each.
    pub queue_capacity: usize,
}

impl Default for AccessLogSection {
    fn default() -> Self {
        AccessLogSection {
            path: None,
            queue_capacity: 65536,
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct RealIpSection {
    /// Header carrying the client address, read only from trusted peers.
    pub header: String,
    /// Trusted peers: CIDRs, or `cloudflare` for Cloudflare's published ranges.
    pub trusted: Vec<String>,
    /// Walk a comma-separated header from the right, skipping trusted addresses.
    pub recursive: bool,
}

impl Default for RealIpSection {
    fn default() -> Self {
        RealIpSection {
            header: "X-Real-IP".into(),
            trusted: vec![],
            recursive: true,
        }
    }
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields, default)]
pub struct TlsSection {
    pub certs: Vec<CertConfig>,
    /// Certificate served when the SNI matches nothing. Without it such handshakes fail.
    pub default_cert: Option<String>,
    /// Directory served at `/.well-known/acme-challenge/` on every host (HTTP-01 webroot).
    pub acme_webroot: Option<String>,
    /// How often certificate, config and file mtimes are checked for changes.
    pub watch_interval: Dur,
    /// Certificates obtained and renewed automatically for sites with `acme: true`.
    pub acme: Option<AcmeSection>,
    /// Session ticket keys shared by the processes of a graceful upgrade (and kept across
    /// restarts), so clients resume their TLS sessions instead of a full handshake.
    pub session_tickets: SessionTickets,
    /// Staple OCSP answers for certificates that name an OCSP responder.
    pub ocsp_stapling: bool,
}

/// `tls.session_tickets`.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct SessionTickets {
    /// Where the keys are kept (created, mode 0700). Default `$STATE_DIRECTORY/tls-tickets`
    /// under systemd's `StateDirectory=`; without either, the keys stay in memory.
    pub dir: Option<String>,
    /// A new key this often; tickets under the previous one still resume.
    pub rotate: Dur,
}

impl Default for SessionTickets {
    fn default() -> Self {
        SessionTickets {
            dir: None,
            rotate: Dur(Duration::from_secs(12 * 3600)),
        }
    }
}

impl Default for TlsSection {
    fn default() -> Self {
        TlsSection {
            certs: vec![],
            default_cert: None,
            acme_webroot: None,
            watch_interval: Dur(Duration::from_secs(60)),
            acme: None,
            session_tickets: SessionTickets::default(),
            ocsp_stapling: true,
        }
    }
}

pub const LETSENCRYPT: &str = "https://acme-v02.api.letsencrypt.org/directory";
pub const LETSENCRYPT_STAGING: &str = "https://acme-staging-v02.api.letsencrypt.org/directory";

/// ACME (RFC 8555): HTTP-01 validation answered by conduit itself on `listen.http`, or DNS-01
/// through a DNS provider's API (`dns`). Enabling it accepts the CA's terms of service.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct AcmeSection {
    /// Directory URL, or `letsencrypt` / `letsencrypt-staging`.
    pub directory: String,
    /// Contact address for the account (expiry and policy mail from the CA).
    pub email: Option<String>,
    /// Account keys and issued certificates (key and chain in one PEM file per site).
    pub storage: String,
    /// CA certificate (PEM) trusted for the directory's HTTPS instead of the system store,
    /// e.g. a test CA.
    pub ca_file: Option<String>,
    /// Certificate profile offered by the CA, e.g. `tlsserver` or `shortlived`.
    pub profile: Option<String>,
    /// Renew this long before expiry when the CA suggests no renewal window (ARI).
    /// Default: when a third of the lifetime is left. Capped at half the lifetime.
    pub renew_before: Option<Dur>,
    /// DNS-01 validation through a DNS provider, for sites with `acme_challenge: dns` (and
    /// the only way to prove a wildcard name).
    pub dns: Option<AcmeDns>,
}

impl Default for AcmeSection {
    fn default() -> Self {
        AcmeSection {
            directory: "letsencrypt".into(),
            email: None,
            storage: "/var/lib/conduit/acme".into(),
            ca_file: None,
            profile: None,
            renew_before: None,
            dns: None,
        }
    }
}

/// How DNS-01 answers (`_acme-challenge` TXT records) are published.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AcmeDns {
    /// `cloudflare` (its API), `rfc2136` (DNS UPDATE to a primary server, signed with TSIG)
    /// or `exec` (a command of yours adds and removes the record).
    pub provider: String,
    /// cloudflare: file holding the API token (Zone → Zone → Read and Zone → DNS → Edit).
    #[serde(default)]
    pub api_token_file: Option<String>,
    /// cloudflare: the API base URL; for tests.
    #[serde(default)]
    pub api_url: Option<String>,
    /// rfc2136: the primary server taking the updates (`ip` or `ip:port`).
    #[serde(default)]
    pub server: Option<String>,
    /// rfc2136: the zone to update. Default: found by asking `server` for SOA records.
    #[serde(default)]
    pub zone: Option<String>,
    /// rfc2136: TSIG key name; the updates are unsigned without one.
    #[serde(default)]
    pub tsig_key: Option<String>,
    /// rfc2136: `hmac-sha256` (default), `hmac-sha384` or `hmac-sha512`.
    #[serde(default)]
    pub tsig_algorithm: Option<String>,
    /// rfc2136: file holding the key's secret in base64 (as in BIND's `key` statement).
    #[serde(default)]
    pub tsig_secret_file: Option<String>,
    /// exec: the command and its first arguments; conduit appends `add` or `remove`, the
    /// record name and its value.
    #[serde(default)]
    pub command: Vec<String>,
    /// DNS servers (`ip` or `ip:port`) asked whether the record is visible before the CA is
    /// told to look. Default: the zone's own name servers, as the provider names them.
    #[serde(default)]
    pub nameservers: Vec<String>,
    /// How long to wait for the record to be visible on all of them.
    #[serde(default = "AcmeDns::default_propagation_timeout")]
    pub propagation_timeout: Dur,
}

impl AcmeDns {
    fn default_propagation_timeout() -> Dur {
        Dur(Duration::from_secs(120))
    }
}

/// How the CA validates a site's names.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AcmeChallenge {
    /// HTTP-01, answered by conduit on `listen.http`.
    Http,
    /// DNS-01, through `tls.acme.dns`.
    Dns,
}

impl AcmeSection {
    pub fn directory_url(&self) -> &str {
        match self.directory.as_str() {
            "letsencrypt" => LETSENCRYPT,
            "letsencrypt-staging" => LETSENCRYPT_STAGING,
            url => url,
        }
    }
}

/// CrowdSec bouncer: decisions pulled from the local API every `update_interval` and held
/// in memory, so checking a client costs no network round trip.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct CrowdSecSection {
    /// Local API (LAPI) base URL.
    pub lapi_url: String,
    /// Bouncer key (`cscli bouncers add conduit`). Give it inline or in a file.
    pub api_key: Option<String>,
    pub api_key_file: Option<String>,
    /// How often new and expired decisions are pulled.
    pub update_interval: Dur,
    /// Only decisions from these origins (`crowdsec`, `cscli`, `CAPI`, `lists`, ...).
    pub origins: Vec<String>,
    /// Only decisions whose scenario contains / does not contain one of these strings.
    pub scenarios_containing: Vec<String>,
    pub scenarios_not_containing: Vec<String>,
    /// CA certificate (PEM) for an `https://` LAPI or AppSec URL, instead of the system store.
    pub ca_file: Option<String>,
    /// HTML returned with 403 to blocked clients. A built-in page by default.
    pub ban_page: Option<String>,
    /// The AppSec component (WAF), for sites with `crowdsec: { appsec: true }`.
    pub appsec: Option<AppSecSection>,
    /// Close connections from addresses with a decision before TLS or HTTP, for every site
    /// on the listeners (not only those with the `crowdsec` plugin). Cheaper than a 403 per
    /// request under attack; the client sees the connection closed instead of the ban page.
    pub drop_connections: bool,
    /// Watcher admin credentials file (YAML) containing `login` and `password` for
    /// CrowdSec LAPI management operations (unban, ban).
    pub admin_credentials_file: Option<String>,
    /// CrowdSec whitelist YAML file for viewing and editing allowlisted IPs/CIDRs.
    pub whitelist_file: Option<String>,
}

impl Default for CrowdSecSection {
    fn default() -> Self {
        CrowdSecSection {
            lapi_url: "http://127.0.0.1:8080".into(),
            api_key: None,
            api_key_file: None,
            update_interval: Dur(Duration::from_secs(10)),
            origins: vec![],
            scenarios_containing: vec![],
            scenarios_not_containing: vec![],
            ca_file: None,
            ban_page: None,
            appsec: None,
            drop_connections: false,
            admin_credentials_file: None,
            whitelist_file: None,
        }
    }
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct AppSecSection {
    pub url: String,
    /// The request waits at most this long for the verdict.
    pub timeout: Dur,
    /// When AppSec cannot answer (timeout, error): `allow` the request or `block` it.
    pub failure_action: FailureAction,
    /// Request bodies of known length up to this size are inspected too (at most 64k).
    /// Larger or chunked bodies are not: the request is inspected by its headers alone.
    pub body_limit: Size,
}

impl Default for AppSecSection {
    fn default() -> Self {
        AppSecSection {
            url: "http://127.0.0.1:7422".into(),
            timeout: Dur(Duration::from_millis(200)),
            failure_action: FailureAction::Allow,
            body_limit: Size(Some(64 << 10)),
        }
    }
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FailureAction {
    Allow,
    Block,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct CertConfig {
    pub name: String,
    /// PEM chain, leaf first.
    pub cert: String,
    pub key: String,
}

#[derive(Debug, Deserialize, Clone, Default)]
#[serde(deny_unknown_fields, default)]
pub struct DefaultSite {
    /// HTML file returned with 200 for GET/HEAD on unknown hosts. Otherwise they get 404.
    pub page: Option<String>,
    /// Close connections for unknown hosts without an answer, as nginx's
    /// `server_name _; return 444;`. ACME challenges are still answered.
    pub close: bool,
    /// When set, only these host names (exact, or `*.example.com` for its subdomains) get
    /// the page or the 404; any other host no site serves gets no answer, as with `close`.
    pub hosts: Vec<String>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct SiteConfig {
    /// Stable identifier, used in logs and metrics.
    pub id: String,
    /// Exact names, or `*.example.com` for any subdomain.
    pub hosts: Vec<String>,
    /// A pool name from `upstreams:`, a URL (`http://10.0.0.1:3000`), or an inline pool.
    /// Optional for a site that only serves `files`.
    #[serde(default)]
    pub upstream: Option<UpstreamRef>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Certificate name for these hosts, when SNI-based selection would pick another one.
    #[serde(default)]
    pub cert: Option<String>,
    /// Obtain and renew one certificate for all hosts of this site over ACME (`tls.acme`).
    #[serde(default)]
    pub acme: bool,
    /// How the CA validates this site's names. Default: `dns` when a host is a wildcard,
    /// otherwise `http`.
    #[serde(default)]
    pub acme_challenge: Option<AcmeChallenge>,
    #[serde(default)]
    pub force_https: bool,
    /// `Strict-Transport-Security` value added to HTTPS responses.
    #[serde(default)]
    pub hsts: Option<String>,
    #[serde(default)]
    pub max_body_size: Option<Size>,
    /// Overrides `defaults.request_buffering` for this site.
    #[serde(default)]
    pub request_buffering: Option<RequestBuffering>,
    /// Overrides `defaults.request_body_memory` for this site.
    #[serde(default)]
    pub request_body_memory: Option<Size>,
    #[serde(default)]
    pub connect_timeout: Option<Dur>,
    #[serde(default)]
    pub read_timeout: Option<Dur>,
    #[serde(default)]
    pub write_timeout: Option<Dur>,
    /// Which HTTP/1.1 protocol upgrades (`Upgrade` answered by `101 Switching Protocols`)
    /// reach the upstream.
    #[serde(default)]
    pub upgrade: UpgradeMode,
    /// An upgraded connection is closed after this long with no data in either direction.
    /// Default: `read_timeout`.
    #[serde(default)]
    pub upgrade_idle_timeout: Option<Dur>,
    /// Overrides `real_ip.header` for this site, e.g. `CF-Connecting-IP`.
    #[serde(default)]
    pub real_ip_header: Option<String>,
    /// This site's own `real_ip`: `false` believes no proxy, a mapping replaces the
    /// top-level keys it names.
    #[serde(default)]
    pub real_ip: Option<SiteRealIp>,
    #[serde(default)]
    pub compression: Option<bool>,
    /// Overrides `defaults.forwarded_for` for this site.
    #[serde(default)]
    pub forwarded_for: Option<ForwardedFor>,
    /// Overrides the keys of `defaults.block_page` it sets.
    #[serde(default)]
    pub block_page: BlockPageConfig,
    /// `Host` sent upstream. By default the client's own `Host` is passed through.
    #[serde(default)]
    pub upstream_host: Option<String>,
    /// Client certificates (mutual TLS) for this site.
    #[serde(default)]
    pub mtls: Option<MtlsConfig>,
    /// Run in order on every request of this site.
    #[serde(default)]
    pub plugins: Vec<PluginConfig>,
    /// Serve GET and HEAD requests from a directory.
    #[serde(default)]
    pub files: Option<FilesConfig>,
    /// Keep upstream responses in the shared cache (`cache:` section).
    #[serde(default)]
    pub cache: Option<SiteCacheConfig>,
}

/// `request_buffering`: `off` (or `false`, `0`), or a size such as `1m`. A request body up to
/// that size is read whole before the upstream is connected (in memory up to
/// `request_body_memory`, beyond that in a temporary file); a larger one is sent from where
/// the reading stopped, streamed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestBuffering(pub Option<u64>);

impl<'de> Deserialize<'de> for RequestBuffering {
    fn deserialize<D: de::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Num(u64),
            Str(String),
        }
        let bytes = match Raw::deserialize(d)? {
            Raw::Bool(false) => 0,
            Raw::Bool(true) => {
                return Err(de::Error::custom(
                    "request_buffering takes a size such as 1m, or off",
                ));
            }
            Raw::Num(n) => n,
            Raw::Str(s) if matches!(s.trim(), "off" | "false") => 0,
            Raw::Str(s) => crate::units::parse_size(&s).map_err(de::Error::custom)?,
        };
        Ok(RequestBuffering((bytes != 0).then_some(bytes)))
    }
}

/// A site's `upgrade:` setting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpgradeMode {
    /// WebSocket handshakes (`Upgrade: websocket`) only, with the hop-by-hop headers
    /// normalized; any other upgrade reaches the upstream as an ordinary request.
    #[default]
    Websocket,
    /// Every upgrade, its handshake headers as the client sent them: also Tailscale's control
    /// protocol (headscale), DERP and other non-WebSocket protocols, like nginx with
    /// `proxy_set_header Upgrade $http_upgrade`.
    Any,
    /// None: the upstream sees an ordinary request and cannot switch protocols.
    Off,
}

/// A static file server: requests map to files under `root`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesConfig {
    pub root: String,
    /// Only these requests are served from files; others go upstream. Default: all.
    #[serde(rename = "match", default)]
    pub matcher: Option<MatchConfig>,
    /// Removed from the request path before it is looked up under `root`.
    #[serde(default)]
    pub strip_prefix: Option<String>,
    /// Files served for a directory, first found wins.
    #[serde(default = "default_index")]
    pub index: Vec<String>,
    /// Paths tried in order, `{path}` being the request path; e.g. `["{path}", "/index.html"]`
    /// for a single-page app. A path ending in `/` is a directory (its index file).
    #[serde(default)]
    pub try_files: Vec<String>,
    /// List directories that have no index file.
    #[serde(default)]
    pub browse: bool,
    /// Serve `<file>.br`, `.zst` or `.gz` next to a file when the client accepts that
    /// encoding, in the order given: any of `br`, `zstd`, `gzip`.
    #[serde(default)]
    pub precompressed: Vec<String>,
    /// File or directory names never served, like dotfiles: exact names or `*.ext`.
    #[serde(default)]
    pub hide: Vec<String>,
    /// A file that does not exist goes to the upstream instead of a 404.
    #[serde(default)]
    pub pass_thru: bool,
}

fn default_index() -> Vec<String> {
    vec!["index.html".into(), "index.txt".into()]
}

/// `cache:` of a site: `true`, or settings.
#[derive(Debug, Clone, Default)]
pub struct SiteCacheConfig {
    /// Only these requests use the cache. Default: every GET and HEAD.
    pub matcher: Option<MatchConfig>,
    /// Freshness for responses that state none (no `Cache-Control` max-age, no `Expires`),
    /// for statuses cacheable by default (200, 301, 404, ...). Off unless set.
    pub default_ttl: Option<Dur>,
    /// How long a stale response may stand in when the upstream fails, unless the response
    /// says otherwise (`stale-if-error`).
    pub stale_if_error: Option<Dur>,
}

impl<'de> Deserialize<'de> for SiteCacheConfig {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Settings {
            #[serde(rename = "match", default)]
            matcher: Option<MatchConfig>,
            #[serde(default)]
            default_ttl: Option<Dur>,
            #[serde(default)]
            stale_if_error: Option<Dur>,
        }
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = SiteCacheConfig;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("true or a map of cache settings")
            }
            fn visit_bool<E: de::Error>(self, on: bool) -> Result<SiteCacheConfig, E> {
                match on {
                    true => Ok(SiteCacheConfig::default()),
                    false => Err(E::custom(
                        "cache: false is the same as leaving it out; remove it",
                    )),
                }
            }
            fn visit_unit<E: de::Error>(self) -> Result<SiteCacheConfig, E> {
                Ok(SiteCacheConfig::default())
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<SiteCacheConfig, A::Error> {
                let s: Settings = from_map(map)?;
                Ok(SiteCacheConfig {
                    matcher: s.matcher,
                    default_ttl: s.default_ttl,
                    stale_if_error: s.stale_if_error,
                })
            }
        }
        d.deserialize_any(V)
    }
}

/// Memory for cached responses, shared by every site with `cache:`.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct CacheSection {
    /// Bodies and headers kept, all sites together; least recently used go first.
    pub max_size: Size,
    /// Larger responses are passed through without being stored.
    pub max_object_size: Size,
    /// How long requests for something being fetched wait for that fetch instead of all
    /// going upstream at once.
    pub lock_timeout: Dur,
}

impl Default for CacheSection {
    fn default() -> Self {
        CacheSection {
            max_size: Size(Some(64 << 20)),
            max_object_size: Size(Some(8 << 20)),
            lock_timeout: Dur(Duration::from_secs(5)),
        }
    }
}

/// Mutual TLS: the site asks clients for a certificate signed by one of `ca`.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MtlsConfig {
    /// PEM file with the CA certificates that sign client certificates.
    pub ca: String,
    /// Let clients without a certificate through (upstream sees `X-Client-Verify: NONE`).
    /// A certificate that fails verification is refused either way.
    #[serde(default)]
    pub optional: bool,
}

/// `upstream:` of a site: written as a pool name, a URL, or a pool definition.
#[derive(Debug, Clone)]
pub enum UpstreamRef {
    Named(String),
    Inline(Box<PoolConfig>),
}

impl<'de> Deserialize<'de> for UpstreamRef {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = UpstreamRef;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a pool name, a URL, or a pool definition")
            }
            fn visit_str<E: de::Error>(self, s: &str) -> Result<UpstreamRef, E> {
                Ok(match s.contains("://") {
                    true => UpstreamRef::Inline(Box::new(PoolConfig::single(s.to_owned()))),
                    false => UpstreamRef::Named(s.to_owned()),
                })
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<UpstreamRef, A::Error> {
                Ok(UpstreamRef::Inline(Box::new(from_map(map)?)))
            }
        }
        d.deserialize_any(V)
    }
}

/// A set of interchangeable backends.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct PoolConfig {
    /// `http://`, `https://` or `h2c://host:port`, or `{ url: ..., weight: 3 }`. A host name
    /// becomes one backend per address it resolves to.
    pub backends: Vec<BackendConfig>,
    #[serde(default)]
    pub balance: Balance,
    /// With `balance: hash`: `client_ip`, `uri`, `path`, `header:<name>` or `cookie:<name>`.
    #[serde(default)]
    pub hash_key: Option<String>,
    #[serde(default)]
    pub health_check: Option<HealthCheckConfig>,
    #[serde(default)]
    pub passive: PassiveConfig,
    /// Further backends tried when connecting fails (the request was not sent, so this is
    /// safe for every method).
    #[serde(default = "one")]
    pub retries: usize,
    /// Verify certificates of `https://` backends.
    #[serde(default = "yes")]
    pub verify_tls: bool,
    /// SNI and certificate name for `https://` backends; defaults to the URL's host.
    #[serde(default)]
    pub sni: Option<String>,
    /// Upstream protocol: 1.1 (default), 2 (required), or auto (TLS negotiation).
    #[serde(default)]
    pub http_version: Option<UpstreamHttpVersion>,
    /// Concurrent streams allowed on one HTTP/2 upstream connection.
    #[serde(default = "default_h2_streams")]
    pub http2_max_streams: usize,
    /// CA certificates (PEM) that sign the `https://` backends' certificates, instead of the
    /// system store: a private PKI.
    #[serde(default)]
    pub ca: Option<String>,
    /// Certificate chain (PEM) and key conduit presents to `https://` backends that ask for
    /// one (mutual TLS). Both or neither; reloaded when the files change.
    #[serde(default)]
    pub client_cert: Option<String>,
    #[serde(default)]
    pub client_key: Option<String>,
    /// Resolve the backends' host names again this often, adding addresses that appear and
    /// dropping those that are gone (containers whose address changes on restart). Unset:
    /// names are resolved when the configuration loads.
    #[serde(default)]
    pub resolve_interval: Option<Dur>,
}

/// `opentelemetry:` where traces go and which requests are traced.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct OpenTelemetrySection {
    /// The collector's OTLP/HTTP address (`http://collector:4318`); `/v1/traces` is added
    /// when it has no path of its own.
    pub endpoint: String,
    #[serde(default = "otel_service_name")]
    pub service_name: String,
    /// The share of requests traced when the client sent no sampling decision of its own
    /// (a `traceparent`, whose decision is followed). 0 to 1.
    #[serde(default = "otel_sample")]
    pub sample: f64,
    /// Send the upstream a `traceparent` naming conduit's span, so the application's spans
    /// join the trace.
    #[serde(default = "yes")]
    pub propagate: bool,
    /// Request headers for the collector (an API key, for one).
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Further resource attributes (`deployment.environment: production`).
    #[serde(default)]
    pub resource: BTreeMap<String, String>,
    /// CA certificate (PEM) for an `https://` collector, instead of the system store.
    #[serde(default)]
    pub ca_file: Option<String>,
}

fn otel_service_name() -> String {
    "conduit".into()
}

fn otel_sample() -> f64 {
    1.0
}

/// One `streams:` entry: connections (TCP) or datagrams (UDP) on `listen` go to `upstream`.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StreamConfig {
    pub id: String,
    /// `ip:port` addresses, as the HTTP listeners.
    pub listen: Vec<String>,
    /// `host:port`, or several: tried in turn from a rotating start, the next on a failed
    /// connection (TCP).
    #[serde(deserialize_with = "one_or_many")]
    pub upstream: Vec<String>,
    #[serde(default)]
    pub protocol: StreamProtocol,
    /// Only these clients (addresses or CIDR ranges); every client when empty.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Without a byte either way for this long, a TCP connection or a UDP session ends.
    /// Default 10 minutes for TCP (nginx's `proxy_timeout`), 30 seconds for UDP.
    #[serde(default)]
    pub idle_timeout: Option<Dur>,
    #[serde(default = "stream_connect_timeout")]
    pub connect_timeout: Dur,
    /// TCP: send the backend a PROXY protocol v1 line first, with the client's address
    /// (nginx's `proxy_protocol on` in `stream`).
    #[serde(default)]
    pub proxy_protocol: bool,
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn stream_connect_timeout() -> Dur {
    Dur(Duration::from_secs(10))
}

#[derive(Debug, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum StreamProtocol {
    #[default]
    Tcp,
    Udp,
    Both,
}

impl StreamProtocol {
    pub fn tcp(self) -> bool {
        matches!(self, StreamProtocol::Tcp | StreamProtocol::Both)
    }
    pub fn udp(self) -> bool {
        matches!(self, StreamProtocol::Udp | StreamProtocol::Both)
    }
}

fn one_or_many<'de, D: de::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Raw::deserialize(d)? {
        Raw::One(s) => vec![s],
        Raw::Many(v) => v,
    })
}

/// `notify:` where messages about events go.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NotifySection {
    /// This conduit's name in messages; the machine's host name by default.
    #[serde(default)]
    pub name: Option<String>,
    /// A certificate with less than this left is reported (once a day until it is replaced).
    #[serde(default = "notify_certificate_expiry")]
    pub certificate_expiry: Dur,
    /// CA certificate (PEM) for `https://` targets, instead of the system store.
    #[serde(default)]
    pub ca_file: Option<String>,
    pub targets: Vec<NotifyTarget>,
}

fn notify_certificate_expiry() -> Dur {
    Dur(Duration::from_secs(14 * 86_400))
}

#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NotifyTarget {
    /// Where messages are POSTed. `url_file` instead keeps a URL that is itself a secret (a
    /// Slack or Discord webhook) out of the configuration.
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub url_file: Option<String>,
    #[serde(default)]
    pub format: NotifyFormat,
    /// Only these events; every event when empty.
    #[serde(default)]
    pub events: Vec<NotifyEvent>,
    /// Sent as `Authorization: Bearer <token>` (an ntfy access token, for one).
    #[serde(default)]
    pub token_file: Option<String>,
    /// Further request headers.
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum NotifyFormat {
    /// `{"name": ..., "events": [{"event": ..., "title": ..., "message": ..., ...}]}`.
    #[default]
    Json,
    /// An ntfy topic URL: the message as the body, `Title`, `Priority` and `Tags` headers.
    Ntfy,
    /// `{"text": ...}`: Slack, Mattermost, Rocket.Chat, Discord's `/slack` endpoint.
    Slack,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum NotifyEvent {
    BackendDown,
    BackendUp,
    ReloadFailed,
    CertificateOrderFailed,
    CertificateExpiring,
}

/// `resolver:` DNS servers asked for backend host names.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ResolverSection {
    /// `ip` or `ip:port` (port 53 by default), asked in order.
    pub addresses: Vec<String>,
    /// How long one server gets to answer one question.
    #[serde(default = "resolver_timeout")]
    pub timeout: Dur,
    /// Ask for IPv6 addresses (AAAA) besides IPv4 (A).
    #[serde(default = "yes")]
    pub ipv6: bool,
}

fn resolver_timeout() -> Dur {
    Dur(Duration::from_secs(2))
}

impl PoolConfig {
    pub fn single(url: String) -> PoolConfig {
        PoolConfig {
            backends: vec![BackendConfig { url, weight: 1 }],
            balance: Balance::default(),
            hash_key: None,
            health_check: None,
            passive: PassiveConfig::default(),
            retries: 1,
            verify_tls: true,
            sni: None,
            http_version: None,
            http2_max_streams: default_h2_streams(),
            ca: None,
            client_cert: None,
            client_key: None,
            resolve_interval: None,
        }
    }
}

fn default_h2_streams() -> usize {
    128
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum UpstreamHttpVersion {
    #[default]
    Http1,
    Http2,
    Auto,
}

impl UpstreamHttpVersion {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http1 => "1.1",
            Self::Http2 => "2",
            Self::Auto => "auto",
        }
    }
}

impl<'de> Deserialize<'de> for UpstreamHttpVersion {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = UpstreamHttpVersion;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("upstream HTTP version 1.1, 2, or auto")
            }

            fn visit_str<E: de::Error>(self, s: &str) -> Result<Self::Value, E> {
                match s {
                    "1.1" => Ok(UpstreamHttpVersion::Http1),
                    "2" => Ok(UpstreamHttpVersion::Http2),
                    "auto" => Ok(UpstreamHttpVersion::Auto),
                    _ => Err(E::custom("http_version must be 1.1, 2, or auto")),
                }
            }

            fn visit_u64<E: de::Error>(self, n: u64) -> Result<Self::Value, E> {
                if n == 2 {
                    Ok(UpstreamHttpVersion::Http2)
                } else {
                    Err(E::custom("http_version must be 1.1, 2, or auto"))
                }
            }

            fn visit_f64<E: de::Error>(self, n: f64) -> Result<Self::Value, E> {
                if n == 1.1 {
                    Ok(UpstreamHttpVersion::Http1)
                } else {
                    Err(E::custom("http_version must be 1.1, 2, or auto"))
                }
            }
        }
        d.deserialize_any(V)
    }
}

fn one() -> usize {
    1
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendConfig {
    pub url: String,
    pub weight: usize,
}

impl<'de> Deserialize<'de> for BackendConfig {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Full {
            url: String,
            #[serde(default = "one")]
            weight: usize,
        }
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = BackendConfig;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a URL or { url, weight }")
            }
            fn visit_str<E: de::Error>(self, url: &str) -> Result<BackendConfig, E> {
                Ok(BackendConfig {
                    url: url.to_owned(),
                    weight: 1,
                })
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<BackendConfig, A::Error> {
                let f: Full = from_map(map)?;
                Ok(BackendConfig {
                    url: f.url,
                    weight: f.weight,
                })
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Debug, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Balance {
    #[default]
    RoundRobin,
    Random,
    /// Fewest requests in flight relative to weight.
    LeastConn,
    /// Consistent (ketama) hashing of `hash_key`: the same key keeps the same backend.
    Hash,
}

#[derive(Debug, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProbeType {
    #[default]
    Http,
    Tcp,
}

/// Active checks: each backend is probed every `interval`.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct HealthCheckConfig {
    #[serde(rename = "type")]
    pub kind: ProbeType,
    pub path: String,
    /// `Host` of the probe; defaults to the backend URL's host.
    pub host: Option<String>,
    /// Accepted status codes; any 2xx or 3xx when empty.
    pub expect: Vec<u16>,
    pub interval: Dur,
    pub timeout: Dur,
    /// Consecutive successes that bring a backend back.
    pub rise: usize,
    /// Consecutive failures that take a backend out.
    pub fall: usize,
}

impl Default for HealthCheckConfig {
    fn default() -> Self {
        HealthCheckConfig {
            kind: ProbeType::Http,
            path: "/".into(),
            host: None,
            expect: vec![],
            interval: Dur(Duration::from_secs(5)),
            timeout: Dur(Duration::from_secs(2)),
            rise: 2,
            fall: 3,
        }
    }
}

/// Taking a backend out after errors seen on real traffic.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields, default)]
pub struct PassiveConfig {
    /// Consecutive connect or upstream errors before ejection; 0 turns it off.
    pub failures: u32,
    /// How long an ejected backend is skipped.
    pub eject: Dur,
}

impl Default for PassiveConfig {
    fn default() -> Self {
        PassiveConfig {
            failures: 3,
            eject: Dur(Duration::from_secs(30)),
        }
    }
}

/// One entry of `plugins:`, written as `{ <name>: <settings> }`.
#[derive(Debug, Clone)]
pub enum PluginConfig {
    /// Conditions on the request and a local response for the first match.
    Rules(Vec<RuleConfig>),
    /// Set or remove request and response headers.
    Headers(HeadersConfig),
    /// Allow or deny clients by address.
    IpFilter(IpFilterConfig),
    /// Refuse clients with a CrowdSec decision; optionally inspect requests with AppSec.
    CrowdSec(CrowdSecPluginConfig),
    /// Requests per time window, per client (or another key).
    RateLimit(RateLimitConfig),
    /// Requests in flight at once, per client (or another key).
    Concurrency(ConcurrencyConfig),
    /// Username and password, checked against bcrypt hashes.
    BasicAuth(BasicAuthConfig),
    /// Ask an auth service (Authelia, Authentik, oauth2-proxy, ...) about each request.
    ForwardAuth(ForwardAuthConfig),
    /// Replace strings in upstream response bodies.
    BodyReplace(BodyReplaceConfig),
    /// Refuse requests that carry common exploit payloads (like an nginx block-exploits include).
    BlockExploits(BlockExploitsConfig),
    /// Allow, log or refuse known bots by kind (AI crawlers, SEO tools, scripts), and refuse
    /// clients that pretend to be a search engine.
    Bots(BotsConfig),
}

impl<'de> Deserialize<'de> for PluginConfig {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        const ONE_KEY: &str = "each plugin is a map with one key: the plugin name";
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = PluginConfig;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str(ONE_KEY)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<PluginConfig, A::Error> {
                use de::Error;
                let Some(name) = m.next_key::<String>()? else {
                    return Err(A::Error::custom(ONE_KEY));
                };
                let plugin = match name.as_str() {
                    "rules" => PluginConfig::Rules(m.next_value()?),
                    "headers" => PluginConfig::Headers(m.next_value()?),
                    "ip_filter" => PluginConfig::IpFilter(m.next_value()?),
                    // `- crowdsec:` with nothing after it reads as null: all defaults.
                    "crowdsec" => {
                        PluginConfig::CrowdSec(m.next_value::<Option<_>>()?.unwrap_or_default())
                    }
                    "rate_limit" => PluginConfig::RateLimit(m.next_value()?),
                    "concurrency" => PluginConfig::Concurrency(m.next_value()?),
                    "basic_auth" => PluginConfig::BasicAuth(m.next_value()?),
                    "forward_auth" => PluginConfig::ForwardAuth(m.next_value()?),
                    "body_replace" => PluginConfig::BodyReplace(m.next_value()?),
                    // `- block_exploits:` alone, like `crowdsec`: all defaults.
                    "block_exploits" => PluginConfig::BlockExploits(
                        m.next_value::<Option<_>>()?.unwrap_or_default(),
                    ),
                    // `- bots:` alone: the defaults (AI training crawlers refused).
                    "bots" => PluginConfig::Bots(m.next_value::<Option<_>>()?.unwrap_or_default()),
                    other => {
                        return Err(A::Error::custom(format!(
                            "unknown plugin {other:?}: expected rules, headers, ip_filter, \
                             crowdsec, rate_limit, concurrency, basic_auth, forward_auth, \
                             body_replace, block_exploits or bots"
                        )));
                    }
                };
                match m.next_key::<IgnoredAny>()? {
                    Some(_) => Err(A::Error::custom(ONE_KEY)),
                    None => Ok(plugin),
                }
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Debug, Deserialize, Clone, Default)]
#[serde(deny_unknown_fields, default)]
pub struct HeadersConfig {
    /// Applied to the request sent upstream.
    pub request: HeaderOps,
    /// Applied to every response of the site, including local ones.
    pub response: HeaderOps,
    /// Only requests that match get these changes, on the request and on its response.
    #[serde(rename = "match")]
    pub matcher: Option<MatchConfig>,
}

/// A site's `real_ip:`: `false`, or the top-level keys it replaces for this site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SiteRealIp {
    /// No forwarding header is believed: the connection's address is the client.
    Off,
    Own {
        header: Option<String>,
        trusted: Option<Vec<String>>,
        recursive: Option<bool>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SiteRealIpKeys {
    #[serde(default)]
    header: Option<String>,
    #[serde(default)]
    trusted: Option<Vec<String>>,
    #[serde(default)]
    recursive: Option<bool>,
}

impl<'de> Deserialize<'de> for SiteRealIp {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = SiteRealIp;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("false, or a mapping with header, trusted and recursive")
            }
            fn visit_bool<E: de::Error>(self, b: bool) -> Result<SiteRealIp, E> {
                if b {
                    return Err(E::custom(
                        "real_ip: true is what a site does without the key (the top-level \
                         real_ip); write false, or the keys that differ",
                    ));
                }
                Ok(SiteRealIp::Off)
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<SiteRealIp, A::Error> {
                let k = SiteRealIpKeys::deserialize(MapAccessDeserializer::new(map))?;
                Ok(SiteRealIp::Own {
                    header: k.header,
                    trusted: k.trusted,
                    recursive: k.recursive,
                })
            }
        }
        d.deserialize_any(V)
    }
}

#[derive(Debug, Deserialize, Clone, Default)]
#[serde(deny_unknown_fields, default)]
pub struct HeaderOps {
    /// Replace or add.
    pub set: BTreeMap<String, String>,
    pub remove: Vec<String>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct IpFilterConfig {
    /// When given, only these CIDRs pass.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Always refused, even when also allowed.
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default = "forbidden")]
    pub status: u16,
}

#[derive(Debug, Deserialize, Clone, Default)]
#[serde(deny_unknown_fields, default)]
pub struct CrowdSecPluginConfig {
    /// Also send each request to the AppSec component (`crowdsec.appsec`) before proxying.
    pub appsec: bool,
}

/// `rate_limit`: a sliding window of `per`. Only admitted requests use up the allowance, so a
/// client sending faster than the limit still gets the limit through.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct RateLimitConfig {
    pub requests: u32,
    #[serde(default = "one_second")]
    pub per: Dur,
    /// `client_ip` (IPv6 by /64), `host`, or `header:<name>` (requests without the header
    /// count by client address).
    #[serde(default = "client_ip")]
    pub key: String,
    /// Only matching requests are counted and limited.
    #[serde(rename = "match", default)]
    pub matcher: Option<MatchConfig>,
    #[serde(default = "too_many_requests")]
    pub status: u16,
    /// `block` refuses requests over the limit; `log` lets them through, counted and logged,
    /// to try a limit out first.
    #[serde(default)]
    pub mode: ExploitMode,
    /// Once over the limit, refuse that key for this long (a penalty, like a mitigation
    /// timeout), instead of only the requests over the limit.
    #[serde(default)]
    pub block_for: Option<Dur>,
}

/// `basic_auth`: bcrypt hashes (`$2a$`, `$2b$`, `$2y$`) as `htpasswd -nB` or
/// `caddy hash-password` print them.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BasicAuthConfig {
    /// Username -> hash.
    #[serde(default)]
    pub users: BTreeMap<String, String>,
    /// An htpasswd file of `user:hash` lines, re-read when it changes.
    #[serde(default)]
    pub htpasswd: Option<String>,
    #[serde(default = "restricted")]
    pub realm: String,
    /// Only matching requests need a password.
    #[serde(rename = "match", default)]
    pub matcher: Option<MatchConfig>,
}

fn restricted() -> String {
    "restricted".into()
}

/// `forward_auth`: a GET to `url` with the client's headers and `X-Forwarded-Method`,
/// `-Uri`, `-Host`, `-Proto` and `-For`. A 2xx answer lets the request through; any other
/// answer goes back to the client as it is (a redirect to a login page, a 401).
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ForwardAuthConfig {
    /// The auth service's verification endpoint.
    pub url: String,
    /// Headers of a 2xx answer set on the request sent upstream (`Remote-User`, ...). Absent
    /// from the answer, they are removed, so clients cannot set them.
    #[serde(default)]
    pub copy_headers: Vec<String>,
    #[serde(default = "five_seconds")]
    pub timeout: Dur,
    /// CA file for an https:// url; default: the system store.
    #[serde(default)]
    pub ca_file: Option<String>,
    /// Only matching requests are checked.
    #[serde(rename = "match", default)]
    pub matcher: Option<MatchConfig>,
}

fn five_seconds() -> Dur {
    Dur(Duration::from_secs(5))
}

/// `body_replace`: strings replaced in the bodies of upstream responses, as they stream.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BodyReplaceConfig {
    /// Tried at each position in the order written; the first that matches is replaced.
    pub replace: Vec<ReplacePair>,
    /// Response content types (without parameters) whose bodies are changed.
    #[serde(default = "html_only")]
    pub types: Vec<String>,
    /// Only matching requests have their responses changed.
    #[serde(rename = "match", default)]
    pub matcher: Option<MatchConfig>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReplacePair {
    pub from: String,
    pub to: String,
}

fn html_only() -> Vec<String> {
    vec!["text/html".into()]
}

/// `block_exploits`: requests carrying common exploit payloads in the query, the path or
/// the headers are refused (`block`) or only counted and logged (`log`).
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct BlockExploitsConfig {
    pub mode: ExploitMode,
    pub status: u16,
    /// Categories checked; default: all but `spam`.
    pub categories: Option<Vec<String>>,
    /// Rule ids switched off (they appear in the log line of each detection).
    pub disable: Vec<String>,
    /// Query parameters left out of the inspection (a search box, say).
    pub skip_params: Vec<String>,
    /// Only matching requests are inspected.
    #[serde(rename = "match")]
    pub matcher: Option<MatchConfig>,
    /// Matching requests skip the categories given (all when none are given).
    pub except: Vec<ExploitException>,
}

impl Default for BlockExploitsConfig {
    fn default() -> Self {
        BlockExploitsConfig {
            mode: ExploitMode::Block,
            status: 403,
            categories: None,
            disable: Vec::new(),
            skip_params: Vec::new(),
            matcher: None,
            except: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ExploitMode {
    /// Refuse the request.
    #[default]
    Block,
    /// Let it through; count and log it only.
    Log,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExploitException {
    #[serde(rename = "match")]
    pub matcher: MatchConfig,
    #[serde(default)]
    pub categories: Vec<String>,
}

/// `concurrency`: requests being processed at once.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ConcurrencyConfig {
    pub max: u32,
    #[serde(default = "client_ip")]
    pub key: String,
    #[serde(rename = "match", default)]
    pub matcher: Option<MatchConfig>,
    #[serde(default = "too_many_requests")]
    pub status: u16,
    /// `block` refuses requests over the limit; `log` only counts and logs them.
    #[serde(default)]
    pub mode: ExploitMode,
}

/// What `bots` does with one kind of bot.
#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum BotAction {
    Allow,
    /// Let it through; count and log it.
    Log,
    Block,
}

/// `bots`: known bots by kind, recognised by their User-Agent. A User-Agent is easy to
/// fake, so this keeps out the bots that say who they are; `verify_search_engines` also
/// refuses clients that claim to be a search engine from an address that is not its.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct BotsConfig {
    /// Crawlers that collect pages to train AI models (GPTBot, ClaudeBot, CCBot, Bytespider).
    pub ai_training: BotAction,
    /// Fetchers acting for a person or an AI search (ChatGPT-User, Claude-User, PerplexityBot).
    pub ai_assistants: BotAction,
    /// Search engines (Googlebot, Bingbot, Applebot, YandexBot, Baiduspider).
    pub search_engines: BotAction,
    /// SEO and marketing crawlers (AhrefsBot, SemrushBot, MJ12bot, DotBot).
    pub seo: BotAction,
    /// HTTP libraries and tools (curl, Wget, python-requests, Go-http-client, Scrapy).
    pub scripts: BotAction,
    /// Requests without a User-Agent.
    pub no_user_agent: BotAction,
    /// Refuse a client that names a search engine in its User-Agent when the address's
    /// reverse DNS name is not that engine's (checked forward too, as Google documents).
    pub verify_search_engines: bool,
    pub status: u16,
    /// Only matching requests are looked at.
    #[serde(rename = "match")]
    pub matcher: Option<MatchConfig>,
}

impl Default for BotsConfig {
    fn default() -> Self {
        BotsConfig {
            ai_training: BotAction::Block,
            ai_assistants: BotAction::Allow,
            search_engines: BotAction::Allow,
            seo: BotAction::Allow,
            scripts: BotAction::Allow,
            no_user_agent: BotAction::Allow,
            verify_search_engines: true,
            status: 403,
            matcher: None,
        }
    }
}

fn one_second() -> Dur {
    Dur(Duration::from_secs(1))
}

fn client_ip() -> String {
    "client_ip".into()
}

fn too_many_requests() -> u16 {
    429
}

fn forbidden() -> u16 {
    403
}

fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RuleConfig {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "match", default)]
    pub matcher: MatchConfig,
    pub action: ActionConfig,
}

/// All given conditions must hold.
#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct MatchConfig {
    /// Any of these methods.
    pub method: Vec<String>,
    /// The decoded, normalized path (`%5F` becomes `_`, `//` and `..` are resolved).
    pub path: Option<StrMatch>,
    /// The raw request target as received, path and query.
    pub uri: Option<StrMatch>,
    /// The raw query string.
    pub query: Option<StrMatch>,
    pub scheme: Option<String>,
    pub headers: BTreeMap<String, HeaderMatch>,
}

impl MatchConfig {
    /// A one-line description for the console: "POST · path starts /login · header x-key".
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.method.is_empty() {
            parts.push(self.method.join(", "));
        }
        for (what, m) in [
            ("path", &self.path),
            ("uri", &self.uri),
            ("query", &self.query),
        ] {
            if let Some(m) = m {
                parts.push(match m {
                    StrMatch::Exact(v) => format!("{what} = {v}"),
                    StrMatch::Prefix(v) => format!("{what} starts {v}"),
                    StrMatch::Regex(v) => format!("{what} ~ {v}"),
                });
            }
        }
        if let Some(s) = &self.scheme {
            parts.push(s.clone());
        }
        if !self.headers.is_empty() {
            let names: Vec<&str> = self.headers.keys().map(String::as_str).collect();
            parts.push(format!("header {}", names.join(", ")));
        }
        parts.join(" · ")
    }
}

/// Written as `{ exact: ... }`, `{ prefix: ... }` or `{ regex: ... }`.
#[derive(Debug, Deserialize, Clone, PartialEq)]
#[serde(try_from = "StrMatchRaw")]
pub enum StrMatch {
    Exact(String),
    Prefix(String),
    Regex(String),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StrMatchRaw {
    exact: Option<String>,
    prefix: Option<String>,
    regex: Option<String>,
}

impl TryFrom<StrMatchRaw> for StrMatch {
    type Error = String;

    fn try_from(r: StrMatchRaw) -> Result<Self, String> {
        match (r.exact, r.prefix, r.regex) {
            (Some(s), None, None) => Ok(StrMatch::Exact(s)),
            (None, Some(s), None) => Ok(StrMatch::Prefix(s)),
            (None, None, Some(s)) => Ok(StrMatch::Regex(s)),
            _ => Err("give exactly one of exact, prefix, regex".into()),
        }
    }
}

#[derive(Debug, Deserialize, Clone, Default, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct HeaderMatch {
    /// `true`: present and non-empty. `false`: missing or empty.
    pub present: Option<bool>,
    pub equals: Option<String>,
    pub regex: Option<String>,
}

/// Written as `{ deny: 403 }`, `{ redirect: {...} }`, `{ respond: {...} }`, `{ file: {...} }`
/// or `{ proxy: {...} }`.
#[derive(Debug, Deserialize, Clone)]
#[serde(try_from = "ActionRaw")]
pub enum ActionConfig {
    /// Answer with this status and no body.
    Deny(u16),
    Redirect(RedirectConfig),
    Respond(RespondConfig),
    File(FileConfig),
    /// Proxy the request, to another upstream or with another path; later plugins still run.
    Proxy(ProxyConfig),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionRaw {
    deny: Option<u16>,
    redirect: Option<RedirectConfig>,
    respond: Option<RespondConfig>,
    file: Option<FileConfig>,
    proxy: Option<ProxyConfig>,
}

impl TryFrom<ActionRaw> for ActionConfig {
    type Error = String;

    fn try_from(r: ActionRaw) -> Result<Self, String> {
        let given = [
            r.deny.is_some(),
            r.redirect.is_some(),
            r.respond.is_some(),
            r.file.is_some(),
            r.proxy.is_some(),
        ];
        if given.iter().filter(|g| **g).count() != 1 {
            return Err("give exactly one of deny, redirect, respond, file, proxy".into());
        }
        Ok(if let Some(s) = r.deny {
            ActionConfig::Deny(s)
        } else if let Some(x) = r.redirect {
            ActionConfig::Redirect(x)
        } else if let Some(x) = r.respond {
            ActionConfig::Respond(x)
        } else if let Some(x) = r.file {
            ActionConfig::File(x)
        } else {
            ActionConfig::Proxy(r.proxy.unwrap_or_default())
        })
    }
}

/// `proxy:` action: where a matching request goes and with which path. The path changes
/// work on the normalized path (as rules see it); the result is sent percent-encoded where
/// needed, followed by the original query string.
#[derive(Debug, Deserialize, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct ProxyConfig {
    /// A pool name, a URL or a pool definition, as a site's `upstream:`. Default: the site's.
    #[serde(default)]
    pub upstream: Option<UpstreamRef>,
    /// Removed from the start of the path when present (`/api` turns `/api/x` into `/x`).
    #[serde(default)]
    pub strip_prefix: Option<String>,
    /// Put in front of the path, after `strip_prefix`.
    #[serde(default)]
    pub add_prefix: Option<String>,
    /// The first match of `regex` in the path is replaced by `to` (`$1`, `${name}`).
    #[serde(default)]
    pub rewrite: Option<RewriteConfig>,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RewriteConfig {
    pub regex: String,
    pub to: String,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RedirectConfig {
    #[serde(default = "found")]
    pub status: u16,
    /// Target; `{scheme}`, `{host}`, `{path}` and `{request_uri}` are substituted.
    pub to: String,
}

fn found() -> u16 {
    302
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RespondConfig {
    pub status: u16,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    pub path: String,
    pub content_type: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_hsts_values() {
        let a: AdminSection = yaml("listen: \"127.0.0.1:9180\"").unwrap();
        assert_eq!(a.hsts.0.as_deref(), Some("max-age=31536000"));
        let a: AdminSection = yaml("hsts: false").unwrap();
        assert_eq!(a.hsts.0, None);
        let a: AdminSection =
            yaml("hsts: \"max-age=63072000; includeSubDomains; preload\"").unwrap();
        assert_eq!(
            a.hsts.0.as_deref(),
            Some("max-age=63072000; includeSubDomains; preload")
        );
        for (bad, why) in [
            ("includeSubDomains", "max-age=… is required"),
            ("max-age=year", "number of seconds"),
            ("max-age=1; max-age=2", "twice"),
            ("max-age=1; preload; preload", "each once"),
            ("max-age=1; report-uri=x", "is not max-age"),
        ] {
            let e = yaml::<AdminSection>(&format!("hsts: \"{bad}\"")).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn public_url_is_an_origin_at_a_host_root() {
        let p = PublicUrl::parse("HTTPS://Conduit-Admin.Example.com/").unwrap();
        assert_eq!(p.origin(), "https://conduit-admin.example.com");
        assert_eq!(
            p.callback_url(),
            "https://conduit-admin.example.com/api/v1/auth/oidc/callback"
        );
        // The scheme's default port is the same origin; another is not.
        assert_eq!(
            PublicUrl::parse("https://conduit-admin.example.com:443").unwrap(),
            p
        );
        let other = PublicUrl::parse("https://conduit-admin.example.com:8443").unwrap();
        assert_eq!(other.origin(), "https://conduit-admin.example.com:8443");
        assert_ne!(other, p);
        let v6 = PublicUrl::parse("https://[2001:db8::1]:8443").unwrap();
        assert_eq!(v6.origin(), "https://[2001:db8::1]:8443");
        assert!(v6.is_host("[2001:DB8::1]:8443") && !v6.is_host("[2001:db8::1]"));
        for (bad, why) in [
            ("conduit-admin.example.com", "https://"),
            ("ftp://conduit-admin.example.com", "https://"),
            ("https://", "not a URL"),
            ("https://conduit-admin.example.com/admin", "root of a host"),
            ("https://conduit-admin.example.com/?a=1", "query"),
            ("https://conduit-admin.example.com/#top", "fragment"),
            ("https://ops:secret@conduit-admin.example.com", "user name"),
            ("https://conduit-admin.example.com:", "empty port"),
            ("https://bücher.example", "xn--"),
        ] {
            let e = PublicUrl::parse(bad).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
    }

    #[test]
    fn public_url_matches_origin_and_host_headers() {
        let p = PublicUrl::parse("https://conduit-admin.example.com").unwrap();
        assert!(p.is_origin("https://conduit-admin.example.com"));
        assert!(p.is_origin("https://Conduit-Admin.example.com:443"));
        for o in [
            "http://conduit-admin.example.com",
            "https://conduit-admin.example.com:8443",
            "https://evil.example.com",
            "https://conduit-admin.example.com.evil.example",
            "null",
            "",
        ] {
            assert!(!p.is_origin(o), "{o}");
        }
        assert!(p.is_host("conduit-admin.example.com"));
        assert!(p.is_host("CONDUIT-ADMIN.example.com:443"));
        for h in [
            "conduit-admin.example.com:80",
            "conduit-admin.example.com:9180",
            "127.0.0.1:9180",
            "conduit-admin.example.com:x",
            "",
        ] {
            assert!(!p.is_host(h), "{h}");
        }
        assert!(!p.is_loopback());
        assert!(
            PublicUrl::parse("http://localhost:8080")
                .unwrap()
                .is_loopback()
        );
        assert!(
            PublicUrl::parse("http://127.0.0.1:8080")
                .unwrap()
                .is_loopback()
        );
    }

    #[cfg(feature = "management")]
    fn admin_with(extra: &str) -> Result<(), String> {
        let text =
            format!("listen: \"127.0.0.1:9180\"\nmanagement:\n  database: /tmp/m.db\n{extra}");
        let admin: AdminSection = yaml(&text)?;
        check_admin(&admin)
    }

    #[cfg(feature = "management")]
    #[test]
    fn audit_export_is_checked() {
        let tmp = std::env::temp_dir().display().to_string();
        admin_with(&format!(
            "  audit_export:\n\
             \x20   - name: siem\n\
             \x20     syslog: {{ address: \"siem.example:6514\", facility: local4 }}\n\
             \x20   - name: archive\n\
             \x20     file: {{ path: {tmp}/conduit-audit.jsonl }}\n\
             \x20   - name: relay\n\
             \x20     syslog: {{ address: \"[::1]:514\", transport: udp }}\n"
        ))
        .unwrap();
        let one = |x: &str| admin_with(&format!("  audit_export:\n    - {x}\n"));
        for (bad, why) in [
            ("{ name: Siem, file: { path: /tmp/a } }", "name is 1 to 64"),
            ("{ name: siem }", "exactly one of file and syslog"),
            (
                "{ name: siem, file: { path: audit.jsonl } }",
                "not absolute",
            ),
            (
                "{ name: siem, file: { path: /nowhere/at/all/a } }",
                "does not exist",
            ),
            (
                "{ name: siem, syslog: { address: \"siem.example:514\", transport: tcp } }",
                "unencrypted",
            ),
            (
                "{ name: siem, syslog: { address: \"10.1.2.3:514\", transport: udp } }",
                "unencrypted",
            ),
            (
                "{ name: siem, syslog: { address: siem.example } }",
                "host:port",
            ),
            (
                "{ name: siem, syslog: { address: \"siem.example:0\" } }",
                "port",
            ),
            (
                "{ name: siem, syslog: { address: \"127.0.0.1:514\", transport: tcp, ca: /x } }",
                "ca is for transport: tls",
            ),
            (
                "{ name: siem, syslog: { address: \"siem.example:6514\", client_cert: /x } }",
                "go together",
            ),
            (
                "{ name: siem, syslog: { address: \"siem.example:6514\", ca: /nowhere.pem } }",
                "ca ",
            ),
            (
                "{ name: siem, syslog: { address: \"siem.example:6514\", app_name: \"a b\" } }",
                "app_name",
            ),
            (
                "{ name: siem, syslog: { address: \"siem.example:6514\", facility: kern } }",
                "unknown variant",
            ),
        ] {
            let e = one(bad).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
        // Plain TCP across the network is an explicit choice.
        one("{ name: siem, syslog: { address: \"10.1.2.3:514\", transport: tcp, allow_insecure: true } }")
            .unwrap();
        let e = admin_with(
            "  audit_export:\n    - { name: a, file: { path: /tmp/a } }\n    - { name: a, file: { path: /tmp/b } }\n",
        )
        .unwrap_err();
        assert!(e.contains("used twice"), "{e}");
    }

    #[cfg(feature = "management")]
    #[test]
    fn management_behind_a_proxy_is_checked() {
        admin_with("  public_url: https://conduit-admin.example.com\n").unwrap();
        // A typo is refused when the file is read, with the reason.
        let e =
            admin_with("  public_url: https://conduit-admin.example.com/console/\n").unwrap_err();
        assert!(e.contains("root of a host"), "{e}");
        // Plain HTTP between browsers and the proxy needs the same opt-in as on the listener.
        let e = admin_with("  public_url: http://conduit-admin.example.com\n").unwrap_err();
        assert!(e.contains("unencrypted"), "{e}");
        admin_with("  public_url: http://conduit-admin.example.com\n  allow_insecure_http: true\n")
            .unwrap();
        admin_with("  public_url: http://localhost:8080\n").unwrap();

        // Loopback-only password sign-in behind a public URL must know the proxy.
        let e = admin_with(
            "  public_url: https://conduit-admin.example.com\n  password_login: loopback\n",
        )
        .unwrap_err();
        assert!(e.contains("needs real_ip.trusted"), "{e}");
        admin_with(
            "  public_url: https://conduit-admin.example.com\n  password_login: loopback\n  real_ip: { trusted: [127.0.0.1/32] }\n",
        )
        .unwrap();
        admin_with("  public_url: http://localhost:8080\n  password_login: loopback\n").unwrap();
        admin_with("  real_ip: { trusted: [127.0.0.1/32, 10.0.0.0/8, \"::1\", cloudflare] }\n")
            .unwrap();
        // Through Cloudflare, only a forged header names a loopback client.
        for extra in [
            "  password_login: loopback\n  real_ip: { trusted: [cloudflare] }\n",
            "  public_url: https://conduit-admin.example.com\n  password_login: loopback\n  real_ip: { trusted: [127.0.0.1/32, CloudFlare] }\n",
        ] {
            let e = admin_with(extra).unwrap_err();
            assert!(e.contains("cannot be combined with real_ip.trusted"), "{e}");
        }
        for (bad, why) in [
            (
                "  real_ip: { trusted: [0.0.0.0/0] }\n",
                "trusts every address",
            ),
            (
                "  real_ip: { trusted: [\"::/0\"] }\n",
                "trusts every address",
            ),
            ("  real_ip: { trusted: [10.0.0.0/40] }\n", "invalid prefix"),
            (
                "  real_ip: { trusted: [proxy.example] }\n",
                "invalid address",
            ),
            (
                "  real_ip: { header: \"bad header\", trusted: [127.0.0.1] }\n",
                "header",
            ),
            (
                "  real_ip: { trusted: [127.0.0.1], hops: 2 }\n",
                "unknown field",
            ),
        ] {
            let e = admin_with(bad).unwrap_err();
            assert!(e.contains(why), "{bad}: {e}");
        }
        let r: ManagementRealIp = yaml("trusted: [127.0.0.1]").unwrap();
        assert_eq!((r.header.as_str(), r.recursive), ("X-Forwarded-For", true));
    }

    #[cfg(feature = "management")]
    #[test]
    fn single_sign_on_callback_follows_the_public_url() {
        let oidc = "  oidc:\n    issuer: https://id.example.com\n    client_id: conduit\n    client_secret: s\n    roles: { claim: groups, admin: [ops] }\n";
        // Without a public URL the callback must be given.
        let e = admin_with(oidc).unwrap_err();
        assert!(e.contains("redirect_url is required"), "{e}");
        // With one, it defaults to the callback there.
        admin_with(&format!(
            "  public_url: https://conduit-admin.example.com\n{oidc}"
        ))
        .unwrap();
        admin_with(&format!(
            "  public_url: https://conduit-admin.example.com\n{oidc}    redirect_url: https://conduit-admin.example.com:443/api/v1/auth/oidc/callback\n"
        ))
        .unwrap();
        // Given elsewhere, the sign-in could never finish: the binding cookie stays behind.
        let e = admin_with(&format!(
            "  public_url: https://conduit-admin.example.com\n{oidc}    redirect_url: https://other.example.com/api/v1/auth/oidc/callback\n"
        ))
        .unwrap_err();
        assert!(e.contains("must be on public_url"), "{e}");
    }

    #[test]
    fn password_login_by_address() {
        use PasswordLogin::*;
        for ip in ["127.0.0.1", "127.8.9.10", "::1", "::ffff:127.0.0.1"] {
            assert!(Loopback.allows(ip), "{ip}");
        }
        for ip in [
            "10.0.0.5",
            "192.168.1.2",
            "2001:db8::1",
            "::ffff:10.0.0.5",
            "",
            "nonsense",
        ] {
            assert!(!Loopback.allows(ip), "{ip}");
        }
        assert!(On.allows("203.0.113.9") && !Off.allows("127.0.0.1"));
    }

    #[test]
    fn minimal_config() {
        let c = parse(
            r#"
listen: { http: ["127.0.0.1:8080"] }
sites:
  - id: "1"
    hosts: [a.example.com]
    upstream: http://127.0.0.1:3000
"#,
        )
        .unwrap();
        assert_eq!(c.sites.len(), 1);
        assert!(c.sites[0].enabled);
        assert_eq!(c.server.threads, 2);
        assert_eq!(c.defaults.max_body_size.0, Some(2000 << 20));
        assert!(c.admin.listen.is_none());
        // Big enough for header and a typical body to share one packet.
        assert_eq!(c.server.write_buffer.0, Some(16 << 10));
        assert!(!c.server.transparent_huge_pages);
    }

    #[test]
    fn request_buffering_values() {
        for (text, want) in [
            ("off", None),
            ("false", None),
            ("0", None),
            ("1m", Some(1 << 20)),
            ("512k", Some(512 << 10)),
            ("4096", Some(4096)),
        ] {
            let b: RequestBuffering = yaml(text).unwrap();
            assert_eq!(b.0, want, "{text}");
        }
        for bad in ["true", "on", "1t", "-1"] {
            assert!(yaml::<RequestBuffering>(bad).is_err(), "{bad}");
        }
        let c = parse(
            r#"
listen: { http: ["127.0.0.1:8080"] }
defaults: { request_buffering: 1m }
sites:
  - id: a
    hosts: [a.example.com]
    upstream: http://127.0.0.1:3000
  - id: b
    hosts: [b.example.com]
    upstream: http://127.0.0.1:3000
    request_buffering: off
"#,
        )
        .unwrap();
        assert_eq!(c.defaults.request_buffering.0, Some(1 << 20));
        assert_eq!(c.sites[0].request_buffering, None);
        assert_eq!(c.sites[1].request_buffering, Some(RequestBuffering(None)));
        assert_eq!(Defaults::default().request_buffering.0, None);
    }

    #[test]
    fn plugins_parse() {
        let c = parse(
            r#"
sites:
  - id: "66"
    hosts: [x.example.com]
    upstream: http://10.0.0.1:80
    plugins:
      - ip_filter: { deny: [192.0.2.0/24] }
      - rules:
          - match: { path: { regex: "(?i)^/_(/|$)" } }
            action: { deny: 403 }
          - match:
              method: [GET, HEAD]
              headers: { user-agent: { regex: "(?i)mozilla" } }
            action: { redirect: { to: "https://new.example.com{request_uri}" } }
      - headers: { response: { set: { X-Frame-Options: DENY }, remove: [Server] } }
"#,
        )
        .unwrap();
        let p = &c.sites[0].plugins;
        assert!(matches!(&p[0], PluginConfig::IpFilter(f) if f.status == 403));
        let PluginConfig::Rules(rules) = &p[1] else {
            panic!("{p:?}")
        };
        assert!(matches!(rules[0].action, ActionConfig::Deny(403)));
        assert!(matches!(&rules[1].action, ActionConfig::Redirect(r) if r.status == 302));
        assert!(matches!(&p[2], PluginConfig::Headers(h) if h.response.remove == ["Server"]));

        let err = parse("sites:\n  - { id: a, hosts: [a], upstream: x, plugins: [{ waf: {} }] }\n")
            .unwrap_err();
        assert!(err.contains("unknown plugin"), "{err}");
        let err = parse(
            "sites:\n  - { id: a, hosts: [a], upstream: x, plugins: [{ ip_filter: { alow: [] } }] }\n",
        )
        .unwrap_err();
        assert!(err.contains("alow"), "{err}");
    }

    #[test]
    fn upstream_forms() {
        let c = parse(
            r#"
upstreams:
  app:
    backends: [http://10.0.0.1:3000, { url: "http://10.0.0.2:3000", weight: 3 }]
    balance: hash
    hash_key: client_ip
    health_check: { path: /healthz, interval: 2s }
sites:
  - { id: a, hosts: [a], upstream: app }
  - { id: b, hosts: [b], upstream: "https://10.0.0.3:8443" }
  - id: c
    hosts: [c]
    upstream: { backends: ["https://10.0.0.4"], verify_tls: false }
"#,
        )
        .unwrap();
        let app = &c.upstreams["app"];
        assert_eq!(app.backends[1].weight, 3);
        assert_eq!(app.balance, Balance::Hash);
        let hc = app.health_check.as_ref().unwrap();
        assert_eq!((hc.path.as_str(), hc.fall), ("/healthz", 3));
        assert!(matches!(&c.sites[0].upstream, Some(UpstreamRef::Named(n)) if n == "app"));
        assert!(
            matches!(&c.sites[1].upstream, Some(UpstreamRef::Inline(p)) if p.verify_tls && p.retries == 1)
        );
        assert!(matches!(&c.sites[2].upstream, Some(UpstreamRef::Inline(p)) if !p.verify_tls));
        let err = parse(
            "sites:\n  - { id: a, hosts: [a], upstream: { backends: [], balanse: random } }\n",
        )
        .unwrap_err();
        assert!(err.contains("balanse"), "{err}");
    }

    #[test]
    fn example_config_builds() {
        let mut cfg = parse(include_str!("../conduit.example.yaml")).unwrap();
        assert_eq!(cfg.sites.len(), 17);
        assert_eq!(cfg.upstreams.len(), 3);
        assert_eq!(cfg.cache.max_object_size, Size(Some(8 << 20)));
        // Certificates and served files do not exist here; everything else must compile.
        cfg.tls.certs.clear();
        cfg.tls.acme_webroot = None;
        let cs = cfg.crowdsec.as_mut().unwrap();
        assert!(cs.api_key_file.take().is_some());
        cs.api_key = Some("example".into());
        // Nor do the CA and htpasswd files.
        let hash = bcrypt::hash("x", 4).unwrap();
        let www = std::env::temp_dir().to_string_lossy().into_owned();
        for site in &mut cfg.sites {
            if site.mtls.take().is_some() {
                assert_eq!(site.id, "internal");
            }
            if let Some(f) = &mut site.files {
                f.root = www.clone();
            }
            for p in &mut site.plugins {
                match p {
                    PluginConfig::Rules(rules) => {
                        rules.retain(|r| !matches!(r.action, ActionConfig::File(_)))
                    }
                    PluginConfig::BasicAuth(b) => {
                        assert!(b.htpasswd.take().is_some());
                        b.users.insert("staff".into(), hash.clone());
                    }
                    _ => {}
                }
            }
        }
        let built = crate::runtime::build(&cfg, None, None).unwrap();
        assert_eq!(built.runtime.sites.len(), 17);
        let docs = built.runtime.router.lookup("docs.example.com").unwrap();
        assert!(docs.pool.is_none() && docs.files.is_some());
        let cms = built.runtime.router.lookup("cms.example.com").unwrap();
        assert!(cms.cache.is_some());
        let app = built.runtime.router.lookup("app.example.com").unwrap();
        assert_eq!(
            app.plugins.names(),
            ["block_exploits", "bots", "crowdsec", "headers"]
        );
        assert!(app.plugins.appsec());
        let pb = built.runtime.router.lookup("pb.example.com").unwrap();
        assert_eq!(pb.plugins.names(), ["rate_limit", "rate_limit", "rules"]);
        let portal = built.runtime.router.lookup("portal.example.com").unwrap();
        assert_eq!(portal.plugins.names(), ["rules", "body_replace"]);
        let pools: Vec<_> = portal.plugins.pools().iter().map(|p| &*p.name).collect();
        assert_eq!(pools, ["site:portal:rule1.1", "site:portal:rule1.2"]);
        assert!(portal.plugins.uses_site_pool());
        let internal = built.runtime.router.lookup("internal.example.com").unwrap();
        assert_eq!(internal.plugins.names(), ["rate_limit", "basic_auth"]);
        let grafana = built.runtime.router.lookup("grafana.example.com").unwrap();
        assert_eq!(grafana.plugins.names(), ["forward_auth"]);
        assert_eq!(grafana.upgrade, UpgradeMode::Websocket);
        let headscale = built
            .runtime
            .router
            .lookup("headscale.example.com")
            .unwrap();
        assert_eq!(headscale.upgrade, UpgradeMode::Any);
        assert_eq!(headscale.upgrade_idle_timeout, Duration::from_secs(900));
        // the default is the site's read_timeout
        assert_eq!(grafana.upgrade_idle_timeout, grafana.read_timeout);
        let academy = built.runtime.router.lookup("academy.example.com").unwrap();
        let b = academy.request_buffering.as_ref().unwrap();
        assert_eq!((b.size, b.memory), (2 << 20, Some(1 << 20)));
        assert!(b.spills());
        assert!(grafana.request_buffering.is_none());
        // 3 named pools, 11 written in sites and 2 in proxy rules
        assert_eq!(built.runtime.pools.len(), 16);
        let w: Vec<_> = built
            .warnings
            .iter()
            .filter(|w| !w.contains("no certificate covers") && !w.contains("waiting for an ACME"))
            .collect();
        assert!(w.is_empty(), "{w:?}");
    }

    #[test]
    fn acme_section() {
        let c = parse(
            "tls: { acme: {} }\nsites:\n  - { id: a, hosts: [a], upstream: x, acme: true }\n",
        )
        .unwrap();
        let a = c.tls.acme.unwrap();
        assert_eq!(a.directory_url(), LETSENCRYPT);
        assert_eq!(a.storage, "/var/lib/conduit/acme");
        assert!(c.sites[0].acme);
        let c = parse("tls: { acme: { directory: letsencrypt-staging, renew_before: 30d } }\n")
            .unwrap();
        let a = c.tls.acme.unwrap();
        assert_eq!(a.directory_url(), LETSENCRYPT_STAGING);
        assert_eq!(a.renew_before.unwrap().0, Duration::from_secs(30 * 86_400));
        let err = parse("tls: { acme: { emial: a@b.c } }\n").unwrap_err();
        assert!(err.contains("emial"), "{err}");
        let c = parse(
            "tls: { acme: { dns: { provider: cloudflare, api_token_file: /t } } }\n\
             sites:\n  - { id: a, hosts: [\"*.a\"], upstream: x, acme: true, acme_challenge: dns }\n",
        )
        .unwrap();
        let d = c.tls.acme.unwrap().dns.unwrap();
        assert_eq!(d.propagation_timeout.0, Duration::from_secs(120));
        assert!(d.nameservers.is_empty() && d.api_url.is_none());
        assert_eq!(c.sites[0].acme_challenge, Some(AcmeChallenge::Dns));
        let err = parse("sites:\n  - { id: a, hosts: [a], upstream: x, acme_challenge: tls }\n")
            .unwrap_err();
        assert!(err.contains("tls"), "{err}");
    }

    #[test]
    fn typos_are_rejected() {
        let err = parse("sites:\n  - id: a\n    hosts: [a]\n    upstream: http://1.2.3.4:1\n    force_http: true\n")
            .unwrap_err();
        assert!(err.contains("force_http"), "{err}");
    }

    #[test]
    fn yaml_rules() {
        let site =
            |extra: &str| format!("sites:\n  - {{ id: a, hosts: [a], upstream: x{extra} }}\n");
        // YAML 1.2: `yes` is not a boolean, and `off` stays a word for enums.
        let err = parse(&site(", acme: yes")).unwrap_err();
        assert!(
            err.contains("true/false") && err.contains("line 2"),
            "{err}"
        );
        assert_eq!(
            parse(&site(", upgrade: off")).unwrap().sites[0].upgrade,
            UpgradeMode::Off
        );
        let err = parse(&format!(
            "{}  - {{ id: b, id: c, hosts: [b], upstream: x }}\n",
            site("")
        ))
        .unwrap_err();
        assert_eq!(err, "duplicate key id at line 3, column 14");
        let err = parse(&site(", cache: false")).unwrap_err();
        assert!(err.contains("remove it"), "{err}");
        let err = parse(&site(", plugins: [{ headers: {}, rules: [] }]")).unwrap_err();
        assert!(err.contains("one key"), "{err}");
        // Errors inside a plugin point at the line in the file.
        let err = parse("sites:\n  - id: a\n    hosts: [a]\n    upstream: x\n    plugins:\n      - ip_filter: { alow: [] }\n")
            .unwrap_err();
        assert!(err.contains("alow") && err.contains("line 6"), "{err}");
        // A section with everything commented out is the section's defaults.
        let c = parse("default_site:\n  # page: /x.html\nlisten:\nsites:\n").unwrap();
        assert!(c.default_site.page.is_none() && c.sites.is_empty());
        // Anchors and merge keys.
        let c = parse("sites:\n  - &base { id: a, hosts: [a], upstream: x, upgrade: any }\n  - { <<: *base, id: b, hosts: [b] }\n")
            .unwrap();
        assert_eq!(
            (c.sites[1].id.as_str(), c.sites[1].upgrade),
            ("b", UpgradeMode::Any)
        );
    }
}
