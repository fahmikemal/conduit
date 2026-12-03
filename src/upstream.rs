//! Upstream pools: backends, load balancing, active health checks and passive ejection.
//!
//! Selection (round robin, random, consistent hashing) and active health state come from
//! pingora-load-balancing. On top of that every backend carries counters shared with the
//! request path: requests in flight (for `least_conn`), consecutive errors seen on live
//! traffic (passive ejection) and its Prometheus handles. A pool whose definition did not
//! change is carried over by a reload together with all of that state.
//!
//! Backend host names are resolved when the configuration loads, and again every
//! `resolve_interval` for pools that set one: addresses that appear become backends,
//! addresses that are gone leave, and a backend whose address stays keeps its state.

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;

use async_trait::async_trait;
use futures::FutureExt;
use http::{HeaderName, header};
use log::{info, warn};
use pingora::connectors::TransportConnector;
use pingora::connectors::http::Connector as HttpConnector;
use pingora::http::RequestHeader;
use pingora::lb::discovery::ServiceDiscovery;
use pingora::lb::health_check::HealthCheck;
use pingora::lb::selection::{BackendIter, BackendSelection, Consistent, Random, RoundRobin};
use pingora::lb::{Backend, Backends, LoadBalancer};
use pingora::protocols::tls::CaType;
use pingora::server::ShutdownWatch;
use pingora::services::background::BackgroundService;
use pingora::upstreams::peer::HttpPeer;
use pingora::utils::tls::CertKey;
use pingora::{Error, ErrorType, Result};
use prometheus::IntCounter;

use crate::config::{Balance, HealthCheckConfig, PoolConfig, ProbeType, UpstreamHttpVersion};
use crate::dns::Resolver;
use crate::metrics;
use crate::proxy::Shared;

/// Bound on how many candidates one selection looks at.
const MAX_ITERATIONS: usize = 256;

static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Milliseconds on a monotonic clock; never 0, so 0 can mean "not set".
fn now_ms() -> u64 {
    EPOCH.elapsed().as_millis() as u64 + 1
}

/// One address of a pool, with the state the request path updates.
pub struct Target {
    pub addr: SocketAddr,
    pub tls: bool,
    /// SNI and certificate name for TLS backends; empty otherwise.
    pub sni: String,
    pub verify: bool,
    pub http_version: UpstreamHttpVersion,
    pub http2_max_streams: usize,
    pub weight: usize,
    /// The pool's CA and client certificate for TLS backends, swapped when the files change.
    tls_identity: Arc<ArcSwap<TlsIdentity>>,
    /// `ip:port`, as logged and used as the metrics label.
    pub label: Arc<str>,
    /// Host of the backend URL, sent by health probes.
    host: String,
    in_flight: AtomicUsize,
    consecutive_errors: AtomicU32,
    ejected_until: AtomicU64,
    requests: IntCounter,
    failures: IntCounter,
}

/// Bits of `HttpPeer::group_key`, which Pingora's connection reuse key includes:
/// 0-1 the protocol preference ([`Target::peer`]), 2-15 free, 16-61 the CA backends are
/// verified with, 62-63 the protocol again when the proxy puts a worker group in 0-15.
pub const GROUP_PROTOCOL: u64 = 0b11;
pub const GROUP_TRUST: u64 = ((1 << 62) - 1) & !0xffff;

impl Target {
    /// Protocol preferences are part of the pool group: Pingora's reuse hash does not
    /// include ALPN, so strict H2 must not borrow a previously pooled H1 connection. Nor does
    /// it include the CA (`ca`): a connection verified with one pool's CA must not serve a
    /// pool that trusts another, so the CA's fingerprint is in the group too.
    pub fn peer(&self) -> HttpPeer {
        let mut peer = HttpPeer::new(self.addr, self.tls, self.sni.clone());
        let (max, min, group) = match self.http_version {
            UpstreamHttpVersion::Http1 => (1, 1, 0),
            UpstreamHttpVersion::Http2 => (2, 2, 2),
            UpstreamHttpVersion::Auto if self.tls => (2, 1, 1),
            UpstreamHttpVersion::Auto => (1, 1, 1),
        };
        peer.group_key = group;
        peer.options.set_http_version(max, min);
        if max == 2 {
            peer.options.max_h2_streams = self.http2_max_streams;
        }
        peer.options.verify_cert = self.verify;
        peer.options.verify_hostname = self.verify;
        if self.tls {
            let id = self.tls_identity.load();
            peer.group_key |= id.ca_group;
            peer.options.ca = id.ca.clone();
            // Part of Pingora's reuse key (by serial number): a renewed certificate gets
            // connections of its own, and old ones age out of the pool.
            peer.client_cert_key = id.client.clone();
        }
        peer
    }

    fn ejected(&self, now: u64) -> bool {
        self.ejected_until.load(Relaxed) > now
    }
}

/// What a pool's TLS backends are verified with and what conduit presents to them.
#[derive(Default)]
pub struct TlsIdentity {
    ca: Option<Arc<CaType>>,
    /// The CA file's fingerprint in the [`GROUP_TRUST`] bits; 0 for the system store.
    ca_group: u64,
    client: Option<Arc<CertKey>>,
    /// The client certificate's serial number, for the log.
    serial: Option<String>,
}

impl TlsIdentity {
    /// Load `ca`, `client_cert` and `client_key`; the files to watch go into `files`.
    fn load(cfg: &PoolConfig, files: &mut Vec<PathBuf>) -> Result<TlsIdentity, String> {
        use openssl::pkey::PKey;
        use openssl::x509::X509;
        let read = |what: &str, f: &str| std::fs::read(f).map_err(|e| format!("{what} {f}: {e}"));
        let mut id = TlsIdentity::default();
        if let Some(ca) = &cfg.ca {
            files.push(ca.into());
            let pem = read("ca", ca)?;
            let certs = X509::stack_from_pem(&pem).map_err(|e| format!("ca {ca}: {e}"))?;
            if certs.is_empty() {
                return Err(format!("ca {ca}: no certificate in it"));
            }
            let digest = openssl::sha::sha256(&pem);
            let fp = u64::from_be_bytes(digest[..8].try_into().expect("8 bytes"));
            // Never 0, which stands for the system store.
            id.ca_group = (fp & GROUP_TRUST).max(1 << 16);
            id.ca = Some(Arc::new(certs.into_boxed_slice()));
        }
        match (&cfg.client_cert, &cfg.client_key) {
            (None, None) => {}
            (Some(cert), Some(key)) => {
                files.push(cert.into());
                files.push(key.into());
                let chain = X509::stack_from_pem(&read("client_cert", cert)?)
                    .map_err(|e| format!("client_cert {cert}: {e}"))?;
                let Some(leaf) = chain.first() else {
                    return Err(format!("client_cert {cert}: no certificate in it"));
                };
                let pkey = PKey::private_key_from_pem(&read("client_key", key)?)
                    .map_err(|e| format!("client_key {key}: {e}"))?;
                let public = leaf
                    .public_key()
                    .map_err(|e| format!("client_cert {cert}: {e}"))?;
                if !public.public_eq(&pkey) {
                    return Err(format!(
                        "client_key {key} does not match client_cert {cert}"
                    ));
                }
                if !client_auth_allowed(leaf) {
                    return Err(format!(
                        "client_cert {cert}: its extended key usage does not allow client \
                         authentication, so a backend that checks it refuses the handshake"
                    ));
                }
                let now = openssl::asn1::Asn1Time::days_from_now(0).map_err(|e| e.to_string())?;
                if leaf.not_after() < now {
                    warn!("client_cert {cert}: expired on {}", leaf.not_after());
                } else if leaf.not_before() > now {
                    warn!("client_cert {cert}: not valid before {}", leaf.not_before());
                }
                id.serial = leaf
                    .serial_number()
                    .to_bn()
                    .and_then(|b| b.to_hex_str().map(|h| h.to_string()))
                    .ok();
                id.client = Some(Arc::new(CertKey::new(chain, pkey)));
            }
            _ => return Err("client_cert and client_key go together".into()),
        }
        Ok(id)
    }
}

/// A carried-over pool's TLS identity as the new configuration loaded it, applied on publish.
pub struct TlsSwap {
    pool: Arc<str>,
    live: Arc<ArcSwap<TlsIdentity>>,
    next: Arc<TlsIdentity>,
}

impl TlsSwap {
    pub fn apply(self) {
        let old = self.live.swap(self.next.clone());
        if old.serial != self.next.serial {
            info!(
                "upstream {}: client certificate {} now (was {})",
                self.pool,
                self.next.serial.as_deref().unwrap_or("none"),
                old.serial.as_deref().unwrap_or("none")
            );
        }
    }
}

/// A certificate without extended key usage may authenticate a client; one with it must
/// list clientAuth (or anyExtendedKeyUsage).
fn client_auth_allowed(cert: &openssl::x509::X509Ref) -> bool {
    // SAFETY: `cert` is a valid X509 for the call; X509_get_extension_flags and
    // X509_get_extended_key_usage only read it (and cache the parsed extensions).
    unsafe {
        let x = foreign_types::ForeignTypeRef::as_ptr(cert);
        let flags = openssl_sys::X509_get_extension_flags(x);
        if flags & openssl_sys::EXFLAG_XKUSAGE == 0 {
            return true;
        }
        let xku = openssl_sys::X509_get_extended_key_usage(x);
        xku & (openssl_sys::XKU_SSL_CLIENT | openssl_sys::XKU_ANYEKU) != 0
    }
}

/// A request's use of a backend; counts toward `least_conn` until dropped.
pub struct Lease(Arc<Target>);

impl Lease {
    fn new(t: Arc<Target>) -> Lease {
        t.in_flight.fetch_add(1, Relaxed);
        t.requests.inc();
        Lease(t)
    }

    pub fn target(&self) -> &Target {
        &self.0
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.in_flight.fetch_sub(1, Relaxed);
    }
}

/// What `balance: hash` hashes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HashKey {
    None,
    ClientIp,
    Uri,
    Path,
    Header(HeaderName),
    Cookie(String),
}

impl HashKey {
    fn parse(s: Option<&str>, balance: Balance) -> Result<HashKey, String> {
        let Some(s) = s else {
            return if balance == Balance::Hash {
                Ok(HashKey::ClientIp)
            } else {
                Ok(HashKey::None)
            };
        };
        if balance != Balance::Hash {
            return Err("hash_key is only used with balance: hash".into());
        }
        Ok(match s.split_once(':') {
            None if s == "client_ip" => HashKey::ClientIp,
            None if s == "uri" => HashKey::Uri,
            None if s == "path" => HashKey::Path,
            Some(("header", h)) => HashKey::Header(
                HeaderName::try_from(h.trim()).map_err(|_| format!("invalid header {h:?}"))?,
            ),
            Some(("cookie", c)) if !c.trim().is_empty() => HashKey::Cookie(c.trim().to_string()),
            _ => {
                return Err(format!(
                    "invalid hash_key {s:?}: use client_ip, uri, path, header:<name> or cookie:<name>"
                ));
            }
        })
    }
}

/// Object-safe view of a `LoadBalancer<S>` for any selection algorithm.
trait Select: Send + Sync {
    fn pick(&self, key: &[u8], accept: &dyn Fn(&Backend, bool) -> bool) -> Option<Backend>;
    fn backends(&self) -> &Backends;
    /// Take the membership the pool's discovery now holds: Pingora keeps the health of
    /// backends that stay and rebuilds the selection (the hash ring for `balance: hash`).
    fn refresh(&self) -> Result<(), String>;
}

impl<S> Select for LoadBalancer<S>
where
    S: BackendSelection + Send + Sync + 'static,
    S::Iter: BackendIter,
{
    fn pick(&self, key: &[u8], accept: &dyn Fn(&Backend, bool) -> bool) -> Option<Backend> {
        self.select_with(key, MAX_ITERATIONS, accept)
    }

    fn backends(&self) -> &Backends {
        LoadBalancer::backends(self)
    }

    fn refresh(&self) -> Result<(), String> {
        // The pool's discovery hands over a set it already holds, without awaiting.
        self.update()
            .now_or_never()
            .ok_or("backend discovery did not complete")?
            .map_err(|e| format!("backend discovery: {e}"))
    }
}

/// The backend set the pool hands Pingora's load balancer, replaced when names resolve to
/// other addresses.
struct SharedDiscovery(Arc<ArcSwap<BTreeSet<Backend>>>);

#[async_trait]
impl ServiceDiscovery for SharedDiscovery {
    async fn discover(&self) -> Result<(BTreeSet<Backend>, HashMap<u64, bool>)> {
        Ok((BTreeSet::clone(&self.0.load()), HashMap::new()))
    }
}

#[derive(Clone)]
struct Member {
    backend: Backend,
    target: Arc<Target>,
}

/// A pool's current backends: sorted by address, with the resolution they came from.
struct Members {
    list: Vec<Member>,
    resolved: Vec<Resolved>,
}

impl Members {
    fn find(&self, addr: &SocketAddr) -> Option<&Member> {
        self.list
            .binary_search_by(|m| m.target.addr.cmp(addr))
            .ok()
            .map(|i| &self.list[i])
    }
}

/// How a pool with `resolve_interval` refreshes its addresses.
struct Dynamic {
    interval: Duration,
    specs: Vec<Spec>,
    resolver: Arc<Resolver>,
    next: AtomicU64,
    running: AtomicBool,
    /// When names last resolved without an error (ms on [`now_ms`]'s clock; 0: never).
    last_ok: AtomicU64,
    last_error: Mutex<Option<String>>,
    changes: IntCounter,
    failures: IntCounter,
}

/// The `resolve_interval` side of `/status`.
pub struct ResolveStatus {
    pub interval: Duration,
    /// Milliseconds since names last resolved without an error; `None`: not yet.
    pub ok_ms_ago: Option<u64>,
    pub last_error: Option<String>,
}

/// State of one backend, for `/status` and metrics.
pub struct MemberStatus {
    pub label: Arc<str>,
    pub weight: usize,
    pub healthy: bool,
    pub ejected: bool,
    pub in_flight: usize,
    pub http_version: &'static str,
    /// Milliseconds until an ejected backend is tried again (0 when not ejected).
    pub ejected_ms: u64,
    pub tls: bool,
    /// Requests sent and failures since the pool was built.
    pub requests: u64,
    pub failures: u64,
}

/// What a pool checks, for the status page.
#[derive(Clone, Debug)]
pub struct CheckInfo {
    pub tcp: bool,
    pub path: String,
    pub interval: Duration,
    pub timeout: Duration,
}

pub struct Pool {
    pub name: Arc<str>,
    pub balance: Balance,
    hash_key: HashKey,
    lb: Box<dyn Select>,
    /// What the load balancer selects from; replaced as a whole when addresses change.
    membership: Arc<ArcSwap<BTreeSet<Backend>>>,
    members: Arc<ArcSwap<Members>>,
    dynamic: Option<Dynamic>,
    verify_tls: bool,
    http2_max_streams: usize,
    pub retries: usize,
    passive_failures: u32,
    passive_eject: Duration,
    probe_interval: Option<Duration>,
    pub check: Option<CheckInfo>,
    next_probe: AtomicU64,
    probing: AtomicBool,
    rotor: AtomicUsize,
    retries_total: IntCounter,
    /// The resolved definition; equal signatures mean the pool can be reused.
    signature: String,
    tls_identity: Arc<ArcSwap<TlsIdentity>>,
    /// `ca`, `client_cert` and `client_key`, watched for changes.
    pub tls_files: Vec<PathBuf>,
}

/// A backend URL resolved to one address.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Resolved {
    addr: SocketAddr,
    weight: usize,
    tls: bool,
    host: String,
    sni: String,
    http_version: UpstreamHttpVersion,
    /// Index of the backend URL in the pool definition.
    spec: usize,
}

/// One backend URL, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Spec {
    url: String,
    weight: usize,
    tls: bool,
    http_version: UpstreamHttpVersion,
    /// Without brackets for IPv6.
    host: String,
    port: u16,
    sni: String,
    /// The host is an IP address: no lookup.
    literal: Option<IpAddr>,
}

fn specs(cfg: &PoolConfig) -> Result<Vec<Spec>, String> {
    if cfg.backends.is_empty() {
        return Err("no backends".into());
    }
    let mut out = Vec::with_capacity(cfg.backends.len());
    for b in &cfg.backends {
        let url = b.url.as_str();
        if b.weight == 0 {
            return Err(format!("backend {url:?}: weight must be at least 1"));
        }
        let (tls, h2c, rest) = if let Some(r) = url.strip_prefix("http://") {
            (false, false, r)
        } else if let Some(r) = url.strip_prefix("https://") {
            (true, false, r)
        } else if let Some(r) = url.strip_prefix("h2c://") {
            (false, true, r)
        } else {
            return Err(format!(
                "backend {url:?} must start with http://, https:// or h2c://"
            ));
        };
        if h2c
            && cfg
                .http_version
                .is_some_and(|v| v != UpstreamHttpVersion::Http2)
        {
            return Err("h2c:// requires http_version: 2 or an unset http_version".into());
        }
        let http_version = if h2c {
            UpstreamHttpVersion::Http2
        } else {
            cfg.http_version.unwrap_or_default()
        };
        let authority = rest.trim_end_matches('/');
        if authority.is_empty() || authority.contains('/') {
            return Err(format!("backend {url:?} must be scheme://host[:port]"));
        }
        let explicit = authority
            .rsplit_once(':')
            .and_then(|(h, p)| p.parse::<u16>().ok().map(|p| (h, p)))
            .filter(|_| !authority.ends_with(']'));
        let (host, port) = match explicit {
            Some((h, p)) => (h, p),
            None => (authority, if tls { 443 } else { 80 }),
        };
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        if host.is_empty() {
            return Err(format!("backend {url:?} must be scheme://host[:port]"));
        }
        let sni = if tls {
            cfg.sni.clone().unwrap_or_else(|| host.clone())
        } else {
            String::new()
        };
        out.push(Spec {
            url: url.to_string(),
            weight: b.weight,
            tls,
            http_version,
            literal: host.parse::<IpAddr>().ok(),
            host,
            port,
            sni,
        });
    }
    Ok(out)
}

/// Resolve every backend URL.
///
/// Strict (a pool without `resolve_interval`, at load): a name that does not resolve and an
/// address listed twice are errors. Lenient (`resolve_interval`): a name that does not
/// resolve keeps the addresses it had in `prev` (none at first), a repeated address is
/// skipped, and each such event is described in `notes`.
fn resolve_specs(
    specs: &[Spec],
    resolver: &Resolver,
    lenient: Option<&[Resolved]>,
    notes: &mut Vec<String>,
) -> Result<Vec<Resolved>, String> {
    let mut out: Vec<Resolved> = Vec::new();
    for (i, spec) in specs.iter().enumerate() {
        let addrs = match spec.literal {
            Some(ip) => Ok(vec![SocketAddr::new(ip, spec.port)]),
            None => resolver.lookup(&spec.host, spec.port),
        };
        let addrs = match (addrs, lenient) {
            (Ok(a), _) => a,
            (Err(e), None) => {
                return Err(format!("cannot resolve backend {:?}: {e}", spec.url));
            }
            (Err(e), Some(prev)) => {
                let kept: Vec<SocketAddr> = prev
                    .iter()
                    .filter(|r| r.spec == i)
                    .map(|r| r.addr)
                    .collect();
                notes.push(if kept.is_empty() {
                    format!("backend {:?} does not resolve yet ({e})", spec.url)
                } else {
                    format!(
                        "backend {:?} did not resolve ({e}); keeping {}",
                        spec.url,
                        join(&kept)
                    )
                });
                kept
            }
        };
        for addr in addrs {
            if out.iter().any(|r| r.addr == addr) {
                if lenient.is_none() {
                    return Err(format!("backend address {addr} is listed twice"));
                }
                notes.push(format!(
                    "backend {:?}: address {addr} is already a backend of this pool",
                    spec.url
                ));
                continue;
            }
            out.push(Resolved {
                addr,
                weight: spec.weight,
                tls: spec.tls,
                host: spec.host.clone(),
                sni: spec.sni.clone(),
                http_version: spec.http_version,
                spec: i,
            });
        }
    }
    out.sort();
    Ok(out)
}

/// Strict resolution with the system resolver (tests).
#[cfg(test)]
fn resolve(cfg: &PoolConfig) -> Result<Vec<Resolved>, String> {
    resolve_specs(&specs(cfg)?, &Resolver::System, None, &mut Vec::new())
}

fn join(addrs: &[SocketAddr]) -> String {
    let v: Vec<String> = addrs.iter().map(|a| a.to_string()).collect();
    if v.is_empty() {
        "none".into()
    } else {
        v.join(", ")
    }
}

/// What building a pool needs from the configuration around it.
pub struct BuildEnv<'a> {
    pub resolver: &'a Arc<Resolver>,
    /// TLS identities of carried-over pools, applied on publish ([`TlsSwap::apply`]).
    pub swaps: &'a mut Vec<TlsSwap>,
    /// Shown by `conduit check` and logged by a reload.
    pub warnings: &'a mut Vec<String>,
}

impl Pool {
    /// Build a pool, or return `prev` when its definition is unchanged so health and
    /// ejection state carry over. For a pool without `resolve_interval` the definition
    /// includes the addresses its names resolve to now; with it, the names themselves (the
    /// carried pool keeps refreshing them).
    ///
    /// A renewed client certificate or CA for a carried-over pool goes into `env.swaps`
    /// rather than into the pool: it takes effect when the runtime is published
    /// ([`TlsSwap::apply`]), so a configuration that is only validated, or a reload that
    /// fails later, changes nothing.
    pub fn build(
        name: &str,
        cfg: &PoolConfig,
        prev: Option<&Arc<Pool>>,
        env: &mut BuildEnv<'_>,
    ) -> Result<Arc<Pool>, String> {
        if cfg.http2_max_streams == 0 || cfg.http2_max_streams > u32::MAX as usize {
            return Err("http2_max_streams must be between 1 and 4294967295".into());
        }
        let specs = specs(cfg)?;
        if let Some(i) = cfg.resolve_interval {
            if i.0 < Duration::from_secs(1) || i.0 > Duration::from_secs(86400) {
                return Err("resolve_interval must be between 1s and 24h".into());
            }
            if specs.iter().all(|s| s.literal.is_some()) {
                return Err(
                    "resolve_interval has no effect: every backend is an IP address".into(),
                );
            }
        }
        let hash_key = HashKey::parse(cfg.hash_key.as_deref(), cfg.balance)?;
        if let Some(hc) = &cfg.health_check {
            if hc.rise == 0 || hc.fall == 0 {
                return Err("health_check: rise and fall must be at least 1".into());
            }
            if hc.kind == ProbeType::Http && !hc.path.starts_with('/') {
                return Err(format!(
                    "health_check: path {:?} must start with /",
                    hc.path
                ));
            }
        }
        let tls_backends = specs.iter().any(|r| r.tls);
        if !tls_backends
            && let Some(k) = [
                ("ca", cfg.ca.is_some()),
                ("client_cert", cfg.client_cert.is_some()),
                ("client_key", cfg.client_key.is_some()),
            ]
            .iter()
            .find_map(|(k, set)| set.then_some(k))
        {
            return Err(format!(
                "{k} is for https:// backends, and this pool has none"
            ));
        }
        if cfg.ca.is_some() && !cfg.verify_tls {
            return Err("ca has no effect with verify_tls: false".into());
        }
        let mut tls_files = Vec::new();
        let identity = TlsIdentity::load(cfg, &mut tls_files)?;
        let dynamic = cfg.resolve_interval.map(|i| i.0);
        // Resolve first: a carried pool with resolve_interval still reports names that do
        // not resolve now, and a pool without it changes with its addresses.
        let mut notes = Vec::new();
        let resolved = match dynamic {
            None => resolve_specs(&specs, env.resolver, None, &mut notes)?,
            Some(_) => {
                let live = prev.map(|p| p.members.load_full());
                let prior = live.as_ref().map(|m| m.resolved.as_slice()).unwrap_or(&[]);
                resolve_specs(&specs, env.resolver, Some(prior), &mut notes)?
            }
        };
        let first_error = (!notes.is_empty()).then(|| notes.join("; "));
        env.warnings
            .extend(notes.into_iter().map(|n| format!("upstream {name}: {n}")));
        // The files' names are part of the definition, their contents are not: a renewed
        // certificate is swapped into the pool, which keeps its health state.
        let what = match dynamic {
            None => format!("{resolved:?}"),
            Some(i) => format!("{specs:?}|every {i:?}|{:?}", env.resolver),
        };
        let signature = format!(
            "{what}|{:?}|{hash_key:?}|{:?}|{:?}|{}|{}|{}|{:?}|{:?}|{:?}",
            cfg.balance,
            cfg.health_check,
            cfg.passive,
            cfg.retries,
            cfg.verify_tls,
            cfg.http2_max_streams,
            cfg.ca,
            cfg.client_cert,
            cfg.client_key
        );
        if let Some(p) = prev
            && p.signature == signature
        {
            env.swaps.push(TlsSwap {
                pool: p.name.clone(),
                live: p.tls_identity.clone(),
                next: Arc::new(identity),
            });
            return Ok(p.clone());
        }
        let tls_identity = Arc::new(ArcSwap::from_pointee(identity));

        let name: Arc<str> = Arc::from(name);
        let mut list = Vec::with_capacity(resolved.len());
        for r in &resolved {
            list.push(new_member(
                &name,
                r,
                cfg.verify_tls,
                cfg.http2_max_streams,
                &tls_identity,
            )?);
        }
        let members = Arc::new(ArcSwap::from_pointee(Members { list, resolved }));
        let membership = Arc::new(ArcSwap::from_pointee(
            members
                .load()
                .list
                .iter()
                .map(|m| m.backend.clone())
                .collect::<BTreeSet<_>>(),
        ));
        let mut backends = Backends::new(Box::new(SharedDiscovery(membership.clone())));
        if let Some(hc) = &cfg.health_check {
            backends.set_health_check(Box::new(Probe::new(&name, hc, members.clone())));
        }
        let lb: Box<dyn Select> = match cfg.balance {
            Balance::RoundRobin | Balance::LeastConn => {
                Box::new(load_balancer::<RoundRobin>(backends)?)
            }
            Balance::Random => Box::new(load_balancer::<Random>(backends)?),
            Balance::Hash => Box::new(load_balancer::<Consistent>(backends)?),
        };
        let dynamic = dynamic.map(|interval| Dynamic {
            interval,
            specs,
            resolver: env.resolver.clone(),
            next: AtomicU64::new(now_ms() + interval.as_millis() as u64),
            running: AtomicBool::new(false),
            last_ok: AtomicU64::new(if first_error.is_none() { now_ms() } else { 0 }),
            last_error: Mutex::new(first_error),
            changes: metrics::UPSTREAM_RESOLVE.with_label_values(&[&*name, "changed"]),
            failures: metrics::UPSTREAM_RESOLVE.with_label_values(&[&*name, "failed"]),
        });

        Ok(Arc::new(Pool {
            retries_total: metrics::RETRIES.with_label_values(&[&*name]),
            name,
            balance: cfg.balance,
            hash_key,
            lb,
            membership,
            members,
            dynamic,
            verify_tls: cfg.verify_tls,
            http2_max_streams: cfg.http2_max_streams,
            retries: cfg.retries,
            passive_failures: cfg.passive.failures,
            passive_eject: cfg.passive.eject.0,
            probe_interval: cfg.health_check.as_ref().map(|h| h.interval.0),
            check: cfg.health_check.as_ref().map(|h| CheckInfo {
                tcp: h.kind == ProbeType::Tcp,
                path: h.path.clone(),
                interval: h.interval.0,
                timeout: h.timeout.0,
            }),
            next_probe: AtomicU64::new(0),
            probing: AtomicBool::new(false),
            rotor: AtomicUsize::new(0),
            signature,
            tls_identity,
            tls_files,
        }))
    }

    /// Start resolving the backends' names again if it is due and not running.
    fn resolve_if_due(self: &Arc<Self>) {
        let Some(d) = &self.dynamic else { return };
        let now = now_ms();
        if now < d.next.load(Relaxed) || d.running.swap(true, Relaxed) {
            return;
        }
        d.next.store(now + d.interval.as_millis() as u64, Relaxed);
        let pool = self.clone();
        tokio::spawn(async move {
            let job = pool.clone();
            // Lookups block (getaddrinfo, or the stub resolver's sockets).
            let result = tokio::task::spawn_blocking(move || job.resolve_now()).await;
            if let Ok(Some((resolved, notes))) = result {
                pool.apply_resolution(resolved, notes);
            }
            if let Some(d) = &pool.dynamic {
                d.running.store(false, Relaxed);
            }
        });
    }

    /// Resolve the names again (blocking), leniently: a name that fails keeps its addresses.
    fn resolve_now(&self) -> Option<(Vec<Resolved>, Vec<String>)> {
        let d = self.dynamic.as_ref()?;
        let prior = self.members.load_full();
        let mut notes = Vec::new();
        let r = resolve_specs(&d.specs, &d.resolver, Some(&prior.resolved), &mut notes).ok()?;
        Some((r, notes))
    }

    /// Resolve and apply now, as the refresh task does (tests).
    #[cfg(test)]
    fn refresh_now(&self) {
        if let Some((r, notes)) = self.resolve_now() {
            self.apply_resolution(r, notes);
        }
    }

    /// Take a new resolution: keep the members whose address and settings stay (with their
    /// counters, in-flight requests and ejection), add the new ones, drop the rest.
    fn apply_resolution(&self, resolved: Vec<Resolved>, notes: Vec<String>) {
        let Some(d) = &self.dynamic else { return };
        if notes.is_empty() {
            d.last_ok.store(now_ms(), Relaxed);
            *d.last_error.lock().unwrap() = None;
        } else {
            d.failures.inc();
            let mut last = d.last_error.lock().unwrap();
            let text = notes.join("; ");
            // Logged when it starts or changes, not on every interval.
            if last.as_deref() != Some(text.as_str()) {
                warn!("upstream {}: {text}", self.name);
            }
            *last = Some(text);
        }
        let cur = self.members.load_full();
        if cur.resolved == resolved {
            return;
        }
        let mut list = Vec::with_capacity(resolved.len());
        for r in &resolved {
            let kept = cur
                .resolved
                .iter()
                .position(|o| same_target(o, r))
                .map(|i| cur.list[i].clone());
            let m = match kept {
                Some(m) => m,
                None => match new_member(
                    &self.name,
                    r,
                    self.verify_tls,
                    self.http2_max_streams,
                    &self.tls_identity,
                ) {
                    Ok(m) => m,
                    Err(e) => {
                        warn!("upstream {}: {e}", self.name);
                        return;
                    }
                },
            };
            list.push(m);
        }
        let before: Vec<SocketAddr> = cur.list.iter().map(|m| m.target.addr).collect();
        let after: Vec<SocketAddr> = list.iter().map(|m| m.target.addr).collect();
        for m in cur.list.iter() {
            if !list.iter().any(|n| Arc::ptr_eq(&n.target, &m.target)) {
                // A container that moves leaves its address behind for good: drop its
                // series rather than keep one per address it ever had.
                let labels = [&*self.name, &*m.target.label];
                let _ = metrics::BACKEND_REQUESTS.remove_label_values(&labels);
                let _ = metrics::BACKEND_FAILURES.remove_label_values(&labels);
            }
        }
        let set = list
            .iter()
            .map(|m| m.backend.clone())
            .collect::<BTreeSet<_>>();
        self.members.store(Arc::new(Members { list, resolved }));
        self.membership.store(Arc::new(set));
        if let Err(e) = self.lb.refresh() {
            warn!("upstream {}: {e}", self.name);
        }
        d.changes.inc();
        info!(
            "upstream {}: backends now {} (were {})",
            self.name,
            join(&after),
            join(&before)
        );
    }

    /// For `/status`: how names are refreshed, when they last resolved, and why not.
    pub fn resolve_status(&self) -> Option<ResolveStatus> {
        let d = self.dynamic.as_ref()?;
        let ok = d.last_ok.load(Relaxed);
        Some(ResolveStatus {
            interval: d.interval,
            ok_ms_ago: (ok != 0).then(|| now_ms().saturating_sub(ok)),
            last_error: d.last_error.lock().unwrap().clone(),
        })
    }

    pub fn len(&self) -> usize {
        self.members.load().list.len()
    }

    /// The key `balance: hash` hashes for this request; empty for other algorithms.
    pub fn key(&self, req: &RequestHeader, client: Option<IpAddr>) -> Vec<u8> {
        match &self.hash_key {
            HashKey::None => Vec::new(),
            HashKey::ClientIp => match client {
                Some(IpAddr::V4(ip)) => ip.octets().to_vec(),
                Some(IpAddr::V6(ip)) => ip.octets().to_vec(),
                None => Vec::new(),
            },
            HashKey::Uri => req.uri.to_string().into_bytes(),
            HashKey::Path => req.uri.path().as_bytes().to_vec(),
            HashKey::Header(h) => req
                .headers
                .get(h)
                .map_or_else(Vec::new, |v| v.as_bytes().to_vec()),
            HashKey::Cookie(name) => req
                .headers
                .get_all(header::COOKIE)
                .iter()
                .flat_map(|v| v.as_bytes().split(|b| *b == b';'))
                .find_map(|kv| {
                    let kv = kv.trim_ascii();
                    let eq = kv.iter().position(|b| *b == b'=')?;
                    (kv[..eq] == *name.as_bytes()).then(|| kv[eq + 1..].to_vec())
                })
                .unwrap_or_default(),
        }
    }

    /// Choose a backend that is healthy, not ejected and not in `exclude`. When none is,
    /// fall back to any backend not in `exclude`: trying one beats failing every request
    /// when the health checks themselves are wrong.
    pub fn select(&self, key: &[u8], exclude: &[SocketAddr]) -> Option<Lease> {
        let now = now_ms();
        let fresh = |t: &Target| !exclude.contains(&t.addr);
        let good = |t: &Target, healthy: bool| healthy && !t.ejected(now) && fresh(t);
        let any = |t: &Target, _healthy: bool| fresh(t);
        let target = self.choose(key, &good).or_else(|| {
            let t = self.choose(key, &any);
            if let Some(t) = &t {
                log::debug!("pool {}: no healthy backend, trying {}", self.name, t.label);
            }
            t
        })?;
        Some(Lease::new(target))
    }

    fn choose(&self, key: &[u8], accept: &dyn Fn(&Target, bool) -> bool) -> Option<Arc<Target>> {
        // One snapshot per choice. While addresses change, the load balancer may still
        // offer a backend this snapshot lacks (or not yet one it has): such a backend is
        // passed over, and selection moves on.
        let members = self.members.load();
        if self.balance == Balance::LeastConn {
            return self.least_conn(&members, accept);
        }
        // One backend, the common case: Pingora's selection would allocate a "seen" set and
        // try the same backend up to its iteration limit before giving the same answer.
        if let [m] = members.list.as_slice() {
            let healthy = self.lb.backends().ready(&m.backend);
            return accept(&m.target, healthy).then(|| m.target.clone());
        }
        let member = |b: &Backend| b.addr.as_inet().and_then(|a| members.find(a));
        let b = self.lb.pick(key, &|b, healthy| {
            member(b).is_some_and(|m| accept(&m.target, healthy))
        })?;
        member(&b).map(|m| m.target.clone())
    }

    /// Fewest requests in flight per unit of weight; ties rotate.
    fn least_conn(
        &self,
        members: &Members,
        accept: &dyn Fn(&Target, bool) -> bool,
    ) -> Option<Arc<Target>> {
        let n = members.list.len();
        let start = self.rotor.fetch_add(1, Relaxed);
        let mut best: Option<(&Arc<Target>, usize)> = None;
        for i in 0..n {
            let m = &members.list[(start + i) % n];
            if !accept(&m.target, self.lb.backends().ready(&m.backend)) {
                continue;
            }
            let load = m.target.in_flight.load(Relaxed);
            let better = best.is_none_or(|(b, b_load)| load * b.weight < b_load * m.target.weight);
            if better {
                best = Some((&m.target, load));
            }
        }
        best.map(|(t, _)| t.clone())
    }

    pub fn note_retry(&self) {
        self.retries_total.inc();
    }

    /// A connect failure or an upstream error on live traffic.
    pub fn report_failure(&self, t: &Target) {
        t.failures.inc();
        if self.passive_failures == 0 {
            return;
        }
        let n = t.consecutive_errors.fetch_add(1, Relaxed) + 1;
        let now = now_ms();
        if n >= self.passive_failures && !t.ejected(now) {
            t.ejected_until
                .store(now + self.passive_eject.as_millis() as u64, Relaxed);
            t.consecutive_errors.store(0, Relaxed);
            warn!(
                "pool {}: backend {} ejected for {:?} after {n} consecutive errors",
                self.name, t.label, self.passive_eject
            );
        }
    }

    pub fn report_success(&self, t: &Target) {
        if t.consecutive_errors.load(Relaxed) != 0 {
            t.consecutive_errors.store(0, Relaxed);
        }
    }

    pub fn status(&self) -> Vec<MemberStatus> {
        let now = now_ms();
        let members = self.members.load();
        members
            .list
            .iter()
            .map(|m| MemberStatus {
                label: m.target.label.clone(),
                weight: m.target.weight,
                healthy: self.lb.backends().ready(&m.backend),
                ejected: m.target.ejected(now),
                in_flight: m.target.in_flight.load(Relaxed),
                http_version: m.target.http_version.as_str(),
                ejected_ms: m.target.ejected_until.load(Relaxed).saturating_sub(now),
                tls: m.target.tls,
                requests: m.target.requests.get(),
                failures: m.target.failures.get(),
            })
            .collect()
    }

    /// Consecutive errors that eject a backend (0: off) and for how long.
    pub fn passive(&self) -> (u32, Duration) {
        (self.passive_failures, self.passive_eject)
    }

    /// What `hash` balancing keys on, in configuration terms (`None` for other modes).
    pub fn hash_key(&self) -> Option<String> {
        match &self.hash_key {
            HashKey::None => None,
            HashKey::ClientIp => Some("client_ip".into()),
            HashKey::Uri => Some("uri".into()),
            HashKey::Path => Some("path".into()),
            HashKey::Header(h) => Some(format!("header:{h}")),
            HashKey::Cookie(c) => Some(format!("cookie:{c}")),
        }
    }

    /// Start a round of active checks if one is due and none is running.
    fn probe_if_due(self: &Arc<Self>) {
        let Some(interval) = self.probe_interval else {
            return;
        };
        let now = now_ms();
        if now < self.next_probe.load(Relaxed) || self.probing.swap(true, Relaxed) {
            return;
        }
        self.next_probe
            .store(now + interval.as_millis() as u64, Relaxed);
        let pool = self.clone();
        tokio::spawn(async move {
            pool.lb.backends().run_health_check(true).await;
            pool.probing.store(false, Relaxed);
        });
    }
}

fn load_balancer<S>(backends: Backends) -> Result<LoadBalancer<S>, String>
where
    S: BackendSelection + 'static,
    S::Iter: BackendIter,
{
    let lb = LoadBalancer::<S>::from_backends(backends);
    // Static discovery completes without awaiting anything.
    lb.update()
        .now_or_never()
        .ok_or("backend discovery did not complete")?
        .map_err(|e| format!("backend discovery: {e}"))?;
    Ok(lb)
}

fn new_member(
    pool: &Arc<str>,
    r: &Resolved,
    verify: bool,
    http2_max_streams: usize,
    tls_identity: &Arc<ArcSwap<TlsIdentity>>,
) -> Result<Member, String> {
    let label: Arc<str> = Arc::from(r.addr.to_string());
    let target = Arc::new(Target {
        addr: r.addr,
        tls: r.tls,
        sni: r.sni.clone(),
        verify,
        http_version: r.http_version,
        http2_max_streams,
        weight: r.weight,
        tls_identity: tls_identity.clone(),
        host: r.host.clone(),
        in_flight: AtomicUsize::new(0),
        consecutive_errors: AtomicU32::new(0),
        ejected_until: AtomicU64::new(0),
        requests: metrics::BACKEND_REQUESTS.with_label_values(&[&**pool, &*label]),
        failures: metrics::BACKEND_FAILURES.with_label_values(&[&**pool, &*label]),
        label,
    });
    let backend = Backend::new_with_weight(&r.addr.to_string(), r.weight)
        .map_err(|e| format!("backend {}: {e}", r.addr))?;
    Ok(Member { backend, target })
}

/// The same backend in two resolutions: what a request to it would do is unchanged.
fn same_target(a: &Resolved, b: &Resolved) -> bool {
    (a.addr, a.weight, a.tls, &a.host, &a.sni, a.http_version)
        == (b.addr, b.weight, b.tls, &b.host, &b.sni, b.http_version)
}

/// The health checks of all pools share these. Every connector owns OpenSSL contexts that
/// hold the system CA store (several hundred KB each, eagerly loaded), and probes close
/// their connections, so a connector per pool would only cost memory.
static PROBE_HTTP: LazyLock<HttpConnector> = LazyLock::new(|| HttpConnector::new(None));
static PROBE_TCP: LazyLock<TransportConnector> = LazyLock::new(|| TransportConnector::new(None));

/// Active health check for one pool, connecting the way proxied requests do (TLS and SNI
/// per backend).
struct Probe {
    pool: Arc<str>,
    kind: ProbeType,
    path: String,
    host: Option<String>,
    expect: Vec<u16>,
    timeout: Duration,
    rise: usize,
    fall: usize,
    /// The pool's members: probes find a backend's target there, also after it moved.
    members: Arc<ArcSwap<Members>>,
}

impl Probe {
    fn new(pool: &Arc<str>, hc: &HealthCheckConfig, members: Arc<ArcSwap<Members>>) -> Probe {
        Probe {
            pool: pool.clone(),
            kind: hc.kind,
            path: hc.path.clone(),
            host: hc.host.clone(),
            expect: hc.expect.clone(),
            timeout: hc.timeout.0,
            rise: hc.rise,
            fall: hc.fall,
            members,
        }
    }

    fn target(&self, b: &Backend) -> Option<Arc<Target>> {
        let addr = b.addr.as_inet()?;
        self.members.load().find(addr).map(|m| m.target.clone())
    }

    async fn run(&self, t: &Target) -> Result<()> {
        let mut peer = t.peer();
        let o = &mut peer.options;
        o.connection_timeout = Some(self.timeout);
        o.total_connection_timeout = Some(self.timeout);
        o.read_timeout = Some(self.timeout);
        o.write_timeout = Some(self.timeout);
        // A cancelled probe must own the last client reference to its connection. With
        // multiple streams Pingora inserts it into InUsePool before the probe finishes,
        // which could retain a connection when the outer probe timeout drops this future.
        o.max_h2_streams = 1;
        o.verify_cert = t.verify;
        o.verify_hostname = t.verify;
        if self.kind == ProbeType::Tcp {
            return PROBE_TCP.get_stream(&peer).await.map(|_| ());
        }
        let (mut session, _) = PROBE_HTTP.get_http_session(&peer).await?;
        if t.http_version == UpstreamHttpVersion::Http2 && session.as_http2().is_none() {
            return Error::e_explain(ErrorType::ConnectError, "upstream did not negotiate HTTP/2");
        }
        let mut req = RequestHeader::build("GET", self.path.as_bytes(), None)?;
        req.insert_header(header::HOST, self.host.as_deref().unwrap_or(&t.host))?;
        if session.as_http2().is_some() {
            let host = self.host.as_deref().unwrap_or(&t.host);
            let authority = if host.parse::<std::net::Ipv6Addr>().is_ok() {
                format!("[{host}]")
            } else {
                host.to_string()
            };
            req.insert_header(header::HOST, authority.as_str())?;
            let uri = http::Uri::builder()
                .scheme(if t.tls { "https" } else { "http" })
                .authority(authority)
                .path_and_query(self.path.as_str())
                .build()
                .map_err(|e| Error::because(ErrorType::InvalidHTTPHeader, "health check URI", e))?;
            req.set_uri(uri);
        }
        req.insert_header(header::USER_AGENT, "conduit-health-check")?;
        if session.as_http2().is_none() {
            req.insert_header(header::CONNECTION, "close")?;
        }
        session.write_request_header(Box::new(req)).await?;
        session.finish_request_body().await?;
        session.read_response_header().await?;
        let status = session.response_header().map_or(0, |r| r.status.as_u16());
        // Probes inspect only the response header. Cancel any unread stream and expire
        // its connection rather than leaving an active H2 entry in the shared connector.
        PROBE_HTTP
            .release_http_session(session, &peer, Some(Duration::ZERO))
            .await;
        let ok = if self.expect.is_empty() {
            (200..400).contains(&status)
        } else {
            self.expect.contains(&status)
        };
        if ok {
            Ok(())
        } else {
            Error::e_explain(
                ErrorType::CustomCode("unexpected status", status),
                "health check",
            )
        }
    }
}

#[async_trait]
impl HealthCheck for Probe {
    async fn check(&self, b: &Backend) -> Result<()> {
        let Some(t) = self.target(b) else {
            return Error::e_explain(ErrorType::InternalError, "unknown backend");
        };
        match tokio::time::timeout(self.timeout * 2, self.run(&t)).await {
            Ok(r) => r,
            Err(_) => Error::e_explain(ErrorType::ReadTimedout, "health check timed out"),
        }
    }

    async fn health_status_change(&self, b: &Backend, healthy: bool) {
        let addr = self
            .target(b)
            .map_or_else(|| b.addr.to_string(), |t| t.label.to_string());
        if healthy {
            info!("pool {}: backend {addr} is healthy again", self.pool);
        } else {
            warn!(
                "pool {}: backend {addr} failed its health checks",
                self.pool
            );
        }
        let (pool, backend) = (self.pool.to_string(), addr);
        crate::notify::emit(if healthy {
            crate::notify::Event::BackendUp { pool, backend }
        } else {
            crate::notify::Event::BackendDown { pool, backend }
        });
    }

    fn health_threshold(&self, success: bool) -> usize {
        if success { self.rise } else { self.fall }
    }
}

/// Runs the active checks of every pool in the current configuration on their intervals,
/// and resolves the names of pools with `resolve_interval` again.
pub struct HealthService {
    shared: Arc<Shared>,
}

impl HealthService {
    pub fn new(shared: Arc<Shared>) -> HealthService {
        HealthService { shared }
    }
}

#[async_trait]
impl BackgroundService for HealthService {
    async fn start(&self, mut shutdown: ShutdownWatch) {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = tick.tick() => {
                    for pool in self.shared.runtime.load().pools.values() {
                        pool.probe_if_due();
                        pool.resolve_if_due();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{BackendConfig, PassiveConfig};

    fn build_with(
        name: &str,
        c: &PoolConfig,
        prev: Option<&Arc<Pool>>,
        swaps: &mut Vec<TlsSwap>,
    ) -> Result<Arc<Pool>, String> {
        let resolver = Arc::new(Resolver::System);
        let mut warnings = Vec::new();
        Pool::build(
            name,
            c,
            prev,
            &mut BuildEnv {
                resolver: &resolver,
                swaps,
                warnings: &mut warnings,
            },
        )
    }

    fn pool_cfg(urls: &[&str], balance: Balance) -> PoolConfig {
        let mut c = PoolConfig::single(String::new());
        c.backends = urls
            .iter()
            .map(|u| BackendConfig {
                url: u.to_string(),
                weight: 1,
            })
            .collect();
        c.balance = balance;
        c
    }

    fn pick(p: &Pool, key: &[u8], exclude: &[SocketAddr]) -> Option<String> {
        p.select(key, exclude).map(|l| l.target().label.to_string())
    }

    #[test]
    fn urls() {
        let mut c = pool_cfg(
            &["http://127.0.0.1:3000", "https://localhost:8443/"],
            Balance::RoundRobin,
        );
        let r = resolve(&c).unwrap();
        assert!(
            r.iter()
                .any(|r| r.addr == "127.0.0.1:3000".parse().unwrap() && !r.tls)
        );
        let tls: Vec<_> = r.iter().filter(|r| r.tls).collect();
        assert!(!tls.is_empty() && tls.iter().all(|r| r.sni == "localhost"));
        c.sni = Some("app.internal".into());
        assert!(
            resolve(&c)
                .unwrap()
                .iter()
                .filter(|r| r.tls)
                .all(|r| r.sni == "app.internal")
        );
        assert_eq!(
            resolve(&pool_cfg(&["http://[::1]"], Balance::RoundRobin)).unwrap()[0]
                .addr
                .port(),
            80
        );
        for bad in ["10.0.0.1:80", "http://10.0.0.1:80/app", "http://"] {
            assert!(
                resolve(&pool_cfg(&[bad], Balance::RoundRobin)).is_err(),
                "{bad}"
            );
        }
        assert!(
            resolve(&pool_cfg(
                &["http://127.0.0.1:1", "http://127.0.0.1:1/"],
                Balance::Random
            ))
            .is_err()
        );
    }

    #[test]
    fn round_robin_spreads_and_skips_excluded() {
        let p = build_with(
            "rr",
            &pool_cfg(
                &[
                    "http://127.0.0.1:1",
                    "http://127.0.0.1:2",
                    "http://127.0.0.1:3",
                ],
                Balance::RoundRobin,
            ),
            None,
            &mut Vec::new(),
        )
        .unwrap();
        let mut seen: Vec<String> = (0..6).filter_map(|_| pick(&p, b"", &[])).collect();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 3);
        let ex: Vec<SocketAddr> = vec![
            "127.0.0.1:1".parse().unwrap(),
            "127.0.0.1:2".parse().unwrap(),
        ];
        for _ in 0..4 {
            assert_eq!(pick(&p, b"", &ex).as_deref(), Some("127.0.0.1:3"));
        }
        let all: Vec<SocketAddr> = (1..=3)
            .map(|i| format!("127.0.0.1:{i}").parse().unwrap())
            .collect();
        assert!(pick(&p, b"", &all).is_none());
    }

    #[test]
    fn passive_ejection_and_panic_mode() {
        let mut c = pool_cfg(
            &["http://127.0.0.1:1", "http://127.0.0.1:2"],
            Balance::RoundRobin,
        );
        c.passive = PassiveConfig {
            failures: 2,
            eject: crate::units::Dur(Duration::from_secs(60)),
        };
        let p = build_with("passive", &c, None, &mut Vec::new()).unwrap();
        let bad = p.members.load().list[0].target.clone();
        p.report_failure(&bad);
        assert!(!bad.ejected(now_ms()));
        p.report_failure(&bad);
        assert!(bad.ejected(now_ms()));
        for _ in 0..4 {
            assert_eq!(pick(&p, b"", &[]).as_deref(), Some("127.0.0.1:2"));
        }
        // The only other backend already failed this request: the ejected one is tried.
        let ex = ["127.0.0.1:2".parse().unwrap()];
        assert_eq!(pick(&p, b"", &ex).as_deref(), Some("127.0.0.1:1"));
        // A success resets the count before ejection.
        let other = p.members.load().list[1].target.clone();
        p.report_failure(&other);
        p.report_success(&other);
        p.report_failure(&other);
        assert!(!other.ejected(now_ms()));
    }

    #[test]
    fn least_conn_prefers_idle_backends() {
        let p = build_with(
            "lc",
            &pool_cfg(
                &["http://127.0.0.1:1", "http://127.0.0.1:2"],
                Balance::LeastConn,
            ),
            None,
            &mut Vec::new(),
        )
        .unwrap();
        let busy = p.select(b"", &[]).unwrap();
        let busy_addr = busy.target().label.to_string();
        for _ in 0..5 {
            let l = p.select(b"", &[]).unwrap();
            assert_ne!(l.target().label.to_string(), busy_addr);
        }
        drop(busy);
        let a = p.select(b"", &[]).unwrap();
        let b = p.select(b"", &[]).unwrap();
        assert_ne!(a.target().label, b.target().label);
    }

    #[test]
    fn hashing_is_sticky() {
        let urls: Vec<String> = (1..=5).map(|i| format!("http://127.0.0.1:{i}")).collect();
        let urls: Vec<&str> = urls.iter().map(String::as_str).collect();
        let mut c = pool_cfg(&urls, Balance::Hash);
        c.hash_key = Some("cookie:sid".into());
        let p = build_with("hash", &c, None, &mut Vec::new()).unwrap();
        let mut req = RequestHeader::build("GET", b"/", None).unwrap();
        req.insert_header("cookie", "a=1; sid=user-42; b=2")
            .unwrap();
        let key = p.key(&req, None);
        assert_eq!(key, b"user-42");
        let first = pick(&p, &key, &[]).unwrap();
        for _ in 0..10 {
            assert_eq!(pick(&p, &key, &[]).unwrap(), first);
        }
        let spread: std::collections::HashSet<String> = (0..50)
            .filter_map(|i| pick(&p, format!("user-{i}").as_bytes(), &[]))
            .collect();
        assert!(spread.len() >= 3, "{spread:?}");
        assert!(HashKey::parse(Some("client_ip"), Balance::RoundRobin).is_err());
        assert!(HashKey::parse(Some("cookie:"), Balance::Hash).is_err());
    }

    #[test]
    fn unchanged_pool_is_reused() {
        let c = pool_cfg(&["http://127.0.0.1:1"], Balance::RoundRobin);
        let a = build_with("reuse", &c, None, &mut Vec::new()).unwrap();
        let b = build_with("reuse", &c, Some(&a), &mut Vec::new()).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        let mut c2 = c.clone();
        c2.retries = 3;
        let d = build_with("reuse", &c2, Some(&a), &mut Vec::new()).unwrap();
        assert!(!Arc::ptr_eq(&a, &d));
    }

    /// A CA-signed certificate and key in `dir`, with the given extended key usage.
    fn issue(dir: &std::path::Path, name: &str, eku: Option<&str>) -> (String, String, String) {
        use openssl::asn1::Asn1Time;
        use openssl::bn::BigNum;
        use openssl::ec::{EcGroup, EcKey};
        use openssl::hash::MessageDigest;
        use openssl::nid::Nid;
        use openssl::pkey::PKey;
        use openssl::x509::extension::{BasicConstraints, ExtendedKeyUsage};
        use openssl::x509::{X509Builder, X509NameBuilder};
        let key = || {
            PKey::from_ec_key(
                EcKey::generate(&EcGroup::from_curve_name(Nid::X9_62_PRIME256V1).unwrap()).unwrap(),
            )
            .unwrap()
        };
        let named = |cn: &str| {
            let mut n = X509NameBuilder::new().unwrap();
            n.append_entry_by_nid(Nid::COMMONNAME, cn).unwrap();
            n.build()
        };
        let (ca_key, leaf_key) = (key(), key());
        let mut ca = X509Builder::new().unwrap();
        ca.set_version(2).unwrap();
        ca.set_subject_name(&named("ca")).unwrap();
        ca.set_issuer_name(&named("ca")).unwrap();
        ca.set_pubkey(&ca_key).unwrap();
        ca.set_not_before(&Asn1Time::days_from_now(0).unwrap())
            .unwrap();
        ca.set_not_after(&Asn1Time::days_from_now(2).unwrap())
            .unwrap();
        ca.append_extension(BasicConstraints::new().critical().ca().build().unwrap())
            .unwrap();
        ca.sign(&ca_key, MessageDigest::sha256()).unwrap();
        let ca = ca.build();
        let mut x = X509Builder::new().unwrap();
        x.set_version(2).unwrap();
        x.set_serial_number(
            &BigNum::from_u32(rand_serial())
                .unwrap()
                .to_asn1_integer()
                .unwrap(),
        )
        .unwrap();
        x.set_subject_name(&named(name)).unwrap();
        x.set_issuer_name(&named("ca")).unwrap();
        x.set_pubkey(&leaf_key).unwrap();
        x.set_not_before(&Asn1Time::days_from_now(0).unwrap())
            .unwrap();
        x.set_not_after(&Asn1Time::days_from_now(2).unwrap())
            .unwrap();
        match eku {
            Some("client") => {
                x.append_extension(ExtendedKeyUsage::new().client_auth().build().unwrap())
                    .unwrap();
            }
            Some("server") => {
                x.append_extension(ExtendedKeyUsage::new().server_auth().build().unwrap())
                    .unwrap();
            }
            _ => {}
        }
        x.sign(&ca_key, MessageDigest::sha256()).unwrap();
        let x = x.build();
        let path = |f: &str| dir.join(format!("{name}-{f}")).display().to_string();
        std::fs::write(path("cert.pem"), x.to_pem().unwrap()).unwrap();
        std::fs::write(
            path("key.pem"),
            leaf_key.private_key_to_pem_pkcs8().unwrap(),
        )
        .unwrap();
        std::fs::write(path("ca.pem"), ca.to_pem().unwrap()).unwrap();
        (path("cert.pem"), path("key.pem"), path("ca.pem"))
    }

    fn rand_serial() -> u32 {
        let mut b = [0u8; 4];
        openssl::rand::rand_bytes(&mut b).unwrap();
        u32::from_be_bytes(b) | 1
    }

    #[test]
    fn upstream_tls_identity_is_checked_and_swapped_on_renewal() {
        let dir = std::env::temp_dir().join(format!("conduit-upstream-tls-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (cert, key, ca) = issue(&dir, "edge", Some("client"));
        let mut c = pool_cfg(&["https://127.0.0.1:8443"], Balance::RoundRobin);
        c.ca = Some(ca.clone());
        c.client_cert = Some(cert.clone());
        c.client_key = Some(key.clone());
        let a = build_with("mtls", &c, None, &mut Vec::new()).unwrap();
        assert_eq!(a.tls_files.len(), 3);
        let peer = a.members.load().list[0].target.peer();
        assert!(peer.client_cert_key.is_some());
        assert_eq!(peer.options.ca.as_ref().map(|c| c.len()), Some(1));
        let first = a.tls_identity.load().serial.clone();

        // A renewed certificate at the same paths: same pool (health state kept), new identity.
        issue(&dir, "edge", Some("client"));
        let mut swaps = Vec::new();
        let b = build_with("mtls", &c, Some(&a), &mut swaps).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        // Nothing changes until the runtime is published.
        assert_eq!(a.tls_identity.load().serial, first);
        assert_eq!(swaps.len(), 1);
        swaps.into_iter().for_each(TlsSwap::apply);
        assert_ne!(a.tls_identity.load().serial, first);
        let renewed = b.members.load().list[0].target.peer();
        assert_ne!(
            renewed.client_cert_key.as_ref().map(Arc::as_ptr),
            peer.client_cert_key.as_ref().map(Arc::as_ptr)
        );

        // No EKU is fine; serverAuth only is refused, as a key that is not the certificate's.
        let (plain, plain_key, _) = issue(&dir, "plain", None);
        let mut ok = c.clone();
        ok.client_cert = Some(plain.clone());
        ok.client_key = Some(plain_key.clone());
        build_with("plain", &ok, None, &mut Vec::new()).unwrap();
        let (server, server_key, _) = issue(&dir, "server", Some("server"));
        let mut bad = c.clone();
        bad.client_cert = Some(server);
        bad.client_key = Some(server_key);
        let e = build_with("bad", &bad, None, &mut Vec::new())
            .err()
            .unwrap();
        assert!(e.contains("client authentication"), "{e}");
        let mut bad = c.clone();
        bad.client_key = Some(plain_key);
        let e = build_with("bad", &bad, None, &mut Vec::new())
            .err()
            .unwrap();
        assert!(e.contains("does not match"), "{e}");
        let mut bad = c.clone();
        bad.client_key = None;
        assert!(
            build_with("bad", &bad, None, &mut Vec::new())
                .err()
                .unwrap()
                .contains("go together")
        );
        // Only for https:// backends, and ca needs verification on.
        let mut bad = pool_cfg(&["http://127.0.0.1:8080"], Balance::RoundRobin);
        bad.client_cert = Some(cert.clone());
        bad.client_key = Some(key.clone());
        let e = build_with("bad", &bad, None, &mut Vec::new())
            .err()
            .unwrap();
        assert!(e.contains("https:// backends"), "{e}");
        let mut bad = c.clone();
        bad.verify_tls = false;
        assert!(
            build_with("bad", &bad, None, &mut Vec::new())
                .err()
                .unwrap()
                .contains("no effect")
        );
        let mut bad = c.clone();
        bad.ca = Some(dir.join("missing.pem").display().to_string());
        assert!(
            build_with("bad", &bad, None, &mut Vec::new())
                .err()
                .unwrap()
                .contains("missing.pem")
        );
        // Pools that trust different CAs never share pooled connections (Pingora's reuse key
        // leaves the CA out; the group key carries it).
        use pingora::upstreams::peer::Peer;
        let (_, _, other_ca) = issue(&dir, "other", Some("client"));
        let mut d = c.clone();
        d.ca = Some(other_ca);
        let other = build_with("other", &d, None, &mut Vec::new()).unwrap();
        let mut sys = c.clone();
        sys.ca = None;
        let system = build_with("system", &sys, None, &mut Vec::new()).unwrap();
        let hash = |p: &Pool| {
            let mut peer = p.members.load().list[0].target.peer();
            peer.client_cert_key = None;
            peer.reuse_hash()
        };
        assert_ne!(hash(&b), hash(&other));
        assert_ne!(hash(&b), hash(&system));
        assert_eq!(
            system.members.load().list[0].target.peer().group_key & GROUP_TRUST,
            0
        );
        assert_eq!(
            b.members.load().list[0].target.peer().group_key & GROUP_PROTOCOL,
            0
        );
        // Plain http:// backends in a mixed pool get none of it.
        let mut mixed = pool_cfg(
            &["http://127.0.0.1:8080", "https://127.0.0.1:8443"],
            Balance::RoundRobin,
        );
        mixed.client_cert = Some(cert);
        mixed.client_key = Some(key);
        let m = build_with("mixed", &mixed, None, &mut Vec::new()).unwrap();
        for t in m.members.load().list.iter().map(|m| &m.target) {
            assert_eq!(t.peer().client_cert_key.is_some(), t.tls, "{}", t.label);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A DNS server whose answer for `app.test` the test changes, and a resolver asking it.
    fn changing_dns() -> (
        Arc<std::sync::Mutex<crate::dns::testserver::Reply>>,
        Arc<Resolver>,
    ) {
        use crate::dns::testserver::{Reply, spawn};
        let answer = Arc::new(std::sync::Mutex::new(Reply::NxDomain));
        let a = answer.clone();
        let server = spawn(move |name| {
            if name != "app.test" {
                return Reply::NxDomain;
            }
            match &*a.lock().unwrap() {
                Reply::Ips(ips) => Reply::Ips(ips.clone()),
                Reply::NxDomain => Reply::NxDomain,
                Reply::ServFail => Reply::ServFail,
                Reply::Silent => Reply::Silent,
                Reply::Names(n) => Reply::Names(n.clone()),
                Reply::Texts(t) => Reply::Texts(t.clone()),
            }
        });
        let resolver = Arc::new(Resolver::Servers {
            servers: vec![server],
            timeout: Duration::from_millis(300),
            ipv6: false,
        });
        (answer, resolver)
    }

    fn ips(list: &[&str]) -> crate::dns::testserver::Reply {
        crate::dns::testserver::Reply::Ips(list.iter().map(|i| i.parse().unwrap()).collect())
    }

    fn build_env(
        name: &str,
        c: &PoolConfig,
        prev: Option<&Arc<Pool>>,
        resolver: &Arc<Resolver>,
    ) -> (Result<Arc<Pool>, String>, Vec<String>) {
        let mut warnings = Vec::new();
        let r = Pool::build(
            name,
            c,
            prev,
            &mut BuildEnv {
                resolver,
                swaps: &mut Vec::new(),
                warnings: &mut warnings,
            },
        );
        (r, warnings)
    }

    fn addrs(p: &Pool) -> Vec<String> {
        p.status().iter().map(|b| b.label.to_string()).collect()
    }

    #[test]
    fn resolve_interval_follows_the_name_and_keeps_state() {
        let (answer, resolver) = changing_dns();
        let mut c = pool_cfg(&["http://app.test:8080"], Balance::RoundRobin);
        c.passive.failures = 1;

        // Without resolve_interval a name that does not resolve is an error, as before.
        let (r, _) = build_env("dyn", &c, None, &resolver);
        assert!(r.err().unwrap().contains("NXDOMAIN"));
        // With it the pool starts without that backend, says so, and answers nothing.
        c.resolve_interval = Some(crate::units::Dur(Duration::from_secs(5)));
        let (r, warnings) = build_env("dyn", &c, None, &resolver);
        let p = r.unwrap();
        assert!(warnings[0].contains("does not resolve yet"), "{warnings:?}");
        assert!(addrs(&p).is_empty() && pick(&p, b"", &[]).is_none());
        assert!(p.resolve_status().unwrap().last_error.is_some());

        // The name appears.
        *answer.lock().unwrap() = ips(&["127.0.0.2"]);
        p.refresh_now();
        assert_eq!(addrs(&p), ["127.0.0.2:8080"]);
        assert_eq!(pick(&p, b"", &[]).as_deref(), Some("127.0.0.2:8080"));
        let status = p.resolve_status().unwrap();
        assert!(status.last_error.is_none() && status.ok_ms_ago.is_some());

        // A second address: the first keeps its target, so its ejection carries on.
        let first = p.members.load().list[0].target.clone();
        p.report_failure(&first);
        assert!(first.ejected(now_ms()));
        *answer.lock().unwrap() = ips(&["127.0.0.3", "127.0.0.2"]);
        p.refresh_now();
        assert_eq!(addrs(&p), ["127.0.0.2:8080", "127.0.0.3:8080"]);
        assert!(Arc::ptr_eq(&p.members.load().list[0].target, &first));
        for _ in 0..4 {
            assert_eq!(pick(&p, b"", &[]).as_deref(), Some("127.0.0.3:8080"));
        }

        // The DNS server fails: the addresses stay, the error is reported.
        *answer.lock().unwrap() = crate::dns::testserver::Reply::ServFail;
        p.refresh_now();
        assert_eq!(addrs(&p), ["127.0.0.2:8080", "127.0.0.3:8080"]);
        assert!(
            p.resolve_status()
                .unwrap()
                .last_error
                .unwrap()
                .contains("keeping")
        );

        // The container moved: the old address leaves, its metric series with it.
        *answer.lock().unwrap() = ips(&["127.0.0.4"]);
        p.refresh_now();
        assert_eq!(addrs(&p), ["127.0.0.4:8080"]);
        assert_eq!(pick(&p, b"", &[]).as_deref(), Some("127.0.0.4:8080"));
        assert!(
            metrics::BACKEND_REQUESTS
                .remove_label_values(&["dyn", "127.0.0.2:8080"])
                .is_err()
        );

        // A reload with the same definition carries the live pool, whatever DNS says now.
        let (b, _) = build_env("dyn", &c, Some(&p), &resolver);
        assert!(Arc::ptr_eq(&b.unwrap(), &p));
    }

    #[test]
    fn resolve_interval_with_hashing_and_checks() {
        let (answer, resolver) = changing_dns();
        *answer.lock().unwrap() = ips(&["127.0.0.2", "127.0.0.3"]);
        let mut c = pool_cfg(
            &["http://app.test:8080", "http://127.0.0.9:8080"],
            Balance::Hash,
        );
        c.hash_key = Some("uri".into());
        c.resolve_interval = Some(crate::units::Dur(Duration::from_secs(5)));
        let (r, warnings) = build_env("dynhash", &c, None, &resolver);
        let p = r.unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(addrs(&p).len(), 3);
        // The ring is rebuilt: keys only ever land on current backends.
        *answer.lock().unwrap() = ips(&["127.0.0.3"]);
        p.refresh_now();
        assert_eq!(addrs(&p), ["127.0.0.3:8080", "127.0.0.9:8080"]);
        for k in 0..64u8 {
            let got = pick(&p, &[k], &[]).unwrap();
            assert!(got == "127.0.0.3:8080" || got == "127.0.0.9:8080", "{got}");
        }
        // Two names on one address are one backend (lenient), not an error.
        *answer.lock().unwrap() = ips(&["127.0.0.9"]);
        p.refresh_now();
        assert_eq!(addrs(&p), ["127.0.0.9:8080"]);
        assert!(
            p.resolve_status()
                .unwrap()
                .last_error
                .unwrap()
                .contains("already a backend")
        );
    }

    #[test]
    fn resolve_interval_needs_a_name_and_a_sane_interval() {
        let resolver = Arc::new(Resolver::System);
        let mut c = pool_cfg(&["http://127.0.0.1:1"], Balance::RoundRobin);
        c.resolve_interval = Some(crate::units::Dur(Duration::from_secs(5)));
        let (r, _) = build_env("lit", &c, None, &resolver);
        assert!(r.err().unwrap().contains("every backend is an IP address"));
        c.backends[0].url = "http://localhost:1".into();
        for bad in [Duration::from_millis(500), Duration::from_secs(90_000)] {
            c.resolve_interval = Some(crate::units::Dur(bad));
            let (r, _) = build_env("lit", &c, None, &resolver);
            assert!(r.err().unwrap().contains("between 1s and 24h"));
        }
    }
}
