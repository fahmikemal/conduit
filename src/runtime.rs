//! The compiled, immutable view of the configuration that each request reads.
//!
//! A reload builds a new `Runtime` and `CertStore` and swaps them in atomically; requests in
//! flight keep the snapshot they started with.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use http::{HeaderName, HeaderValue};

use crate::blockpage::{BlockPage, Templates};
use crate::cache::SiteCache;
use crate::config::{
    AcmeChallenge, AcmeSection, CacheSection, CertConfig, Config, ForwardedFor, ServerHeader,
    SiteConfig, SiteRealIp, UpgradeMode, UpstreamRef,
};
use crate::crowdsec;
use crate::files::Files;
use crate::metrics::SiteMetrics;
use crate::plugin::Chain;
use crate::realip::{Cidr, RealIp};
use crate::tls::{CertKey, CertStore, ClientTrust};
use crate::upstream::{BuildEnv, Pool, TlsSwap};

/// `request_buffering` of a site: up to `size` is read before the upstream is connected, in
/// memory up to `memory`, beyond that in an unnamed file in `temp_dir`.
#[derive(Debug, Clone)]
pub struct BodyBuffering {
    pub size: u64,
    pub memory: Option<u64>,
    pub temp_dir: Arc<Path>,
}

impl BodyBuffering {
    /// Whether a body can outgrow memory and need the directory.
    pub fn spills(&self) -> bool {
        self.memory.is_some_and(|m| m < self.size)
    }
}

pub struct Site {
    pub id: Arc<str>,
    /// `None` for a site that only serves files.
    pub pool: Option<Arc<Pool>>,
    pub force_https: bool,
    pub hsts: Option<HeaderValue>,
    pub max_body: Option<u64>,
    /// `request_buffering`: how much of a request body is read before the upstream is
    /// connected, and where it is held. `None`: the body streams.
    pub request_buffering: Option<BodyBuffering>,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub write_timeout: Duration,
    pub upgrade: UpgradeMode,
    pub upgrade_idle_timeout: Duration,
    /// This site's `real_ip`: the top-level one unless the site sets its own.
    pub realip: Arc<RealIp>,
    pub compression: bool,
    pub forwarded_for: ForwardedFor,
    /// What a refused client sees (`block_page`, over `defaults.block_page`).
    pub block_page: Arc<BlockPage>,
    pub upstream_host: Option<HeaderValue>,
    pub mtls: Option<Mtls>,
    pub plugins: Chain,
    pub files: Option<Arc<Files>>,
    pub cache: Option<SiteCache>,
    pub metrics: SiteMetrics,
}

/// A site's `mtls:` settings.
pub struct Mtls {
    pub trust: Arc<ClientTrust>,
    pub optional: bool,
}

/// What trusting `cloudflare` leaves open, as `conduit check` and reloads report it.
///
/// Cloudflare's addresses carry every Cloudflare account's requests. A Worker of any account
/// sets `CF-Connecting-IP`, `X-Real-IP` and `X-Forwarded-For` to what it likes on requests to
/// an origin outside Cloudflare, and an account's own zone can send any `Host` to any origin
/// (<https://developers.cloudflare.com/fundamentals/reference/http-headers/>). Only a client
/// certificate from the operator's own CA (zone-level or per-hostname Authenticated Origin
/// Pulls, checked by a site's required `mtls` or `admin.tls.client_ca`) shows that a request
/// came through the operator's zone; Cloudflare Tunnel avoids the question.
fn cloudflare_warnings(cfg: &Config, sites: &[Arc<Site>], warnings: &mut Vec<String>) {
    use crate::realip::trusts_cloudflare;
    let mut open = Vec::new();
    // `sites` holds the enabled ones, compiled in the order written.
    for (sc, site) in cfg.sites.iter().filter(|s| s.enabled).zip(sites) {
        if !site.realip.trusts_cloudflare() {
            continue;
        }
        let shared = site
            .mtls
            .as_ref()
            .is_some_and(|m| m.trust.cloudflare_shared());
        if shared {
            warnings.push(format!(
                "site {:?}: mtls.ca is Cloudflare's shared origin-pull certificate, which \
                 Cloudflare presents for every account; use zone-level or per-hostname \
                 Authenticated Origin Pulls with a CA of your own",
                site.id
            ));
        }
        if shared || site.mtls.as_ref().is_none_or(|m| m.optional) {
            open.push(format!("{:?}", site.id));
        }
        let header_chosen = sc.real_ip_header.is_some()
            || matches!(
                sc.real_ip,
                Some(SiteRealIp::Own {
                    header: Some(_),
                    ..
                })
            );
        if !header_chosen && site.realip.header.as_str() == "x-real-ip" {
            warnings.push(format!(
                "site {:?}: real_ip.trusted includes cloudflare but the site reads \
                 X-Real-IP, which Cloudflare removes; set real_ip_header: CF-Connecting-IP",
                site.id
            ));
        }
    }
    if !open.is_empty() {
        let more = open.len().saturating_sub(5);
        open.truncate(5);
        let tail = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        warnings.push(format!(
            "real_ip.trusted includes cloudflare: any Cloudflare account can send requests \
             to sites {}{tail} with a client address of its choosing (for ip_filter, limits, \
             CrowdSec and the access log); require Authenticated Origin Pulls with your own \
             CA through mtls, use Cloudflare Tunnel, or give sites Cloudflare does not proxy \
             real_ip: false",
            open.join(", ")
        ));
    }
    if let Some(m) = &cfg.admin.management
        && trusts_cloudflare(&m.real_ip.trusted)
    {
        let own_ca = cfg
            .admin
            .tls
            .as_ref()
            .and_then(|t| t.client_ca.as_deref())
            .and_then(|ca| crate::tls::read_cas(ca).ok())
            .is_some_and(|cas| !crate::tls::has_cloudflare_shared_origin_pull(&cas));
        if !own_ca {
            warnings.push(
                "admin.management.real_ip.trusted includes cloudflare: any Cloudflare account \
                 can choose the client address the audit log records and sign-in throttling \
                 counts; require admin.tls.client_ca with your own Authenticated Origin Pulls \
                 CA, or use Cloudflare Tunnel"
                    .into(),
            );
        }
    }
}

/// A site whose certificate conduit obtains and renews over ACME.
pub struct AcmeSite {
    pub id: Arc<str>,
    /// Lowercase, sorted: the certificate's names.
    pub hosts: Vec<String>,
    /// Private key and chain in one PEM file, replaced atomically.
    pub path: PathBuf,
    /// How the CA validates the names.
    pub challenge: AcmeChallenge,
}

/// What the ACME service works on; rebuilt with every reload.
pub struct AcmePlan {
    pub directory: String,
    pub email: Option<String>,
    /// Account and certificates for this directory.
    pub dir: PathBuf,
    /// Root of `tls.acme.storage`, holding the lock shared by all directories.
    pub storage: PathBuf,
    pub ca_file: Option<String>,
    pub profile: Option<String>,
    pub renew_before: Option<Duration>,
    /// `tls.acme.dns`, for sites validated over DNS-01.
    pub dns: Option<crate::acme_dns::DnsPlan>,
    pub sites: Vec<AcmeSite>,
}

/// 64-bit FNV-1a: a stable name for a directory URL across builds and processes.
fn fnv1a(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Storage directory of one ACME directory URL: its host and a hash of the whole URL, so
/// staging and production never mix accounts or certificates.
pub fn acme_dir(storage: &std::path::Path, url: &str) -> PathBuf {
    let host: String = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split('/')
        .next()
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    storage.join(format!("{host}-{:08x}", fnv1a(url) as u32))
}

fn acme_plan(a: &AcmeSection) -> Result<AcmePlan, String> {
    let directory = a.directory_url().to_string();
    if !directory.starts_with("https://") {
        return Err(format!(
            "tls.acme.directory {directory:?} must be an https:// URL"
        ));
    }
    let storage = PathBuf::from(&a.storage);
    Ok(AcmePlan {
        dir: acme_dir(&storage, &directory),
        directory,
        email: a.email.clone(),
        storage,
        ca_file: a.ca_file.clone(),
        profile: a.profile.clone(),
        renew_before: a.renew_before.map(|d| d.0),
        dns: a.dns.as_ref().map(crate::acme_dns::plan).transpose()?,
        sites: Vec::new(),
    })
}

/// Checks a site with `acme: true` and loads the certificate stored for it, if any.
fn acme_site(
    sc: &SiteConfig,
    cfg: &Config,
    plan: Option<&mut AcmePlan>,
    certs: &mut CertStore,
    watched: &mut Vec<PathBuf>,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let Some(plan) = plan else {
        return Err("acme: true needs a tls.acme section".into());
    };
    if sc.cert.is_some() {
        return Err("cert and acme cannot both be set".into());
    }
    let mut hosts = Vec::with_capacity(sc.hosts.len());
    for h in &sc.hosts {
        hosts.push(normalize_host(h)?);
    }
    let wildcard = hosts.iter().find(|h| h.starts_with("*."));
    let challenge = sc.acme_challenge.unwrap_or(if wildcard.is_some() {
        AcmeChallenge::Dns
    } else {
        AcmeChallenge::Http
    });
    match challenge {
        AcmeChallenge::Http => {
            if let Some(h) = wildcard {
                return Err(format!(
                    "{h}: HTTP-01 cannot prove a wildcard; use acme_challenge: dns \
                     (with tls.acme.dns) or a certificate file"
                ));
            }
            if cfg.listen.http.is_empty() {
                return Err(
                    "acme needs listen.http: the CA validates over HTTP on port 80 \
                     (or use acme_challenge: dns)"
                        .into(),
                );
            }
        }
        AcmeChallenge::Dns if plan.dns.is_none() => {
            return Err(format!(
                "{} needs tls.acme.dns: a DNS provider to publish the answers",
                match wildcard {
                    Some(h) => format!("{h} (a wildcard) is validated over DNS-01, which"),
                    None => "acme_challenge: dns".into(),
                }
            ));
        }
        AcmeChallenge::Dns => {}
    }
    hosts.sort();
    hosts.dedup();
    if hosts.len() > 100 {
        return Err("an ACME certificate holds at most 100 names; split the site".into());
    }
    let path = plan.dir.join(format!("{}.pem", sc.id));
    watched.push(path.clone());
    if path.exists() {
        let file = path.to_string_lossy().into_owned();
        let stored = CertConfig {
            name: format!("acme:{}", sc.id),
            cert: file.clone(),
            key: file,
        };
        match CertKey::load(&stored).and_then(|ck| certs.add_managed(ck, &hosts)) {
            Ok(missing) if missing.is_empty() => {}
            Ok(missing) => warnings.push(format!(
                "site {:?}: ACME certificate does not cover {} yet",
                sc.id,
                missing.join(", ")
            )),
            Err(e) => warnings.push(format!(
                "site {:?}: stored ACME certificate not used: {e}",
                sc.id
            )),
        }
    }
    plan.sites.push(AcmeSite {
        id: Arc::from(sc.id.as_str()),
        hosts,
        path,
        challenge,
    });
    Ok(())
}

pub struct Router {
    /// Keys come from the config, so a client's Host cannot crowd one bucket; a fast hash is
    /// enough, and it is looked up on every request.
    exact: HashMap<String, Arc<Site>, foldhash::fast::RandomState>,
    /// (".example.com", site), longest suffix first.
    wildcard: Vec<(String, Arc<Site>)>,
}

/// Host names, exact or `*.example.com` (its subdomains, not the name itself).
#[derive(Debug, Default)]
pub struct HostSet {
    exact: std::collections::HashSet<String>,
    /// ".example.com".
    suffixes: Vec<String>,
}

impl HostSet {
    pub fn new(names: &[String]) -> Result<HostSet, String> {
        let mut set = HostSet::default();
        for n in names {
            let h = normalize_host(n)?;
            match h.strip_prefix('*') {
                Some(suffix) => set.suffixes.push(suffix.to_owned()),
                None => {
                    set.exact.insert(h);
                }
            }
        }
        Ok(set)
    }

    pub fn contains(&self, host: &str) -> bool {
        self.exact.contains(host)
            || self
                .suffixes
                .iter()
                .any(|s| host.len() > s.len() && host.ends_with(s.as_str()))
    }
}

impl Runtime {
    /// Whether a request for `host`, which no site serves, gets no answer at all.
    pub fn closes_unknown(&self, host: &str) -> bool {
        self.default_close
            || self
                .default_hosts
                .as_ref()
                .is_some_and(|h| !h.contains(host))
    }
}

impl Router {
    pub fn lookup(&self, host: &str) -> Option<&Arc<Site>> {
        self.exact.get(host).or_else(|| {
            self.wildcard
                .iter()
                .find(|(suffix, _)| host.len() > suffix.len() && host.ends_with(suffix.as_str()))
                .map(|(_, s)| s)
        })
    }

    pub fn len(&self) -> usize {
        self.exact.len() + self.wildcard.len()
    }

    /// Every host name (`*.example.com` for wildcards) and the site it routes to.
    pub fn hosts(&self) -> impl Iterator<Item = (String, &Arc<Site>)> {
        self.exact.iter().map(|(h, s)| (h.clone(), s)).chain(
            self.wildcard
                .iter()
                .map(|(suffix, s)| (format!("*{suffix}"), s)),
        )
    }
}

pub struct Runtime {
    pub router: Router,
    pub sites: Vec<Arc<Site>>,
    /// Every pool, named ones and those written inline in a site (`site:<id>`).
    pub pools: BTreeMap<String, Arc<Pool>>,
    /// The top-level `real_ip`, for hosts that match no site.
    pub realip: Arc<RealIp>,
    /// Every range the top-level `real_ip` or any site's trusts.
    pub trusted_proxies: Vec<Cidr>,
    pub default_page: Option<Bytes>,
    /// `default_site.close`: unknown hosts get no answer (444).
    pub default_close: bool,
    /// `default_site.hosts`: the unknown hosts that still get the page (or 404); others 444.
    pub default_hosts: Option<HostSet>,
    /// `defaults.block_page`, for hosts that match no site.
    pub block_page: Arc<BlockPage>,
    /// Requests for hosts that match no site.
    pub default_metrics: SiteMetrics,
    pub acme_webroot: Option<PathBuf>,
    /// Sites with ACME certificates; `None` without `tls.acme`.
    pub acme: Option<Arc<AcmePlan>>,
    /// The `crowdsec:` section; the bouncer service pulls decisions while it is set.
    pub crowdsec: Option<Arc<crowdsec::Plan>>,
    /// The `notify:` section; events go nowhere without it.
    pub notify: Option<Arc<crate::notify::Plan>>,
    /// The `opentelemetry:` section; requests are not traced without it.
    pub otel: Option<Arc<crate::otel::Plan>>,
    /// `tls.ocsp_stapling`.
    pub ocsp_stapling: bool,
    /// `streams:` by id: the listeners look theirs up for every connection.
    pub streams: HashMap<String, Arc<crate::streams::Plan>>,
    /// Whether any site asks for client certificates; without, handshakes skip the lookup.
    pub mtls: bool,
    pub cache: CacheSection,
    pub upstream_idle_timeout: Duration,
    /// `defaults.keepalive_timeout` in whole seconds, at least 1.
    pub client_keepalive_secs: u64,
    /// `defaults.server_header`.
    pub server_header: Option<HeaderValue>,
    /// Files whose modification makes the reloader rebuild everything.
    pub watched: Vec<PathBuf>,
    pub loaded_at: SystemTime,
    /// SHA-256 of the configuration text this runtime was compiled from; all zero until the
    /// loader sets it (management matches it to a revision).
    pub config_sha256: [u8; 32],
}

impl Runtime {
    /// Whether the top-level `real_ip` or any site's trusts this peer.
    pub fn is_trusted_proxy(&self, ip: std::net::IpAddr) -> bool {
        let ip = crate::realip::canonical(ip);
        self.trusted_proxies.iter().any(|c| c.contains(ip))
    }
}

pub struct Built {
    pub runtime: Runtime,
    pub certs: CertStore,
    pub warnings: Vec<String>,
    /// Renewed TLS identities of carried-over upstream pools, applied on publish.
    pub tls_swaps: Vec<TlsSwap>,
}

pub(crate) fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn normalize_host(h: &str) -> Result<String, String> {
    let h = h.trim().trim_end_matches('.').to_ascii_lowercase();
    let body = h.strip_prefix("*.").unwrap_or(&h);
    if body.is_empty()
        || !body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
    {
        return Err(format!("invalid host name {h:?}"));
    }
    Ok(h)
}

// The build's accumulators (pools, client trusts, watched files, TLS renewals) travel as
// separate arguments, as everywhere else in this module.
/// A site's effective `real_ip`: the top-level one, changed by `real_ip_header` or the
/// site's own `real_ip:`.
fn site_real_ip(sc: &SiteConfig, top: &Arc<RealIp>) -> Result<Arc<RealIp>, String> {
    if let Some(h) = &sc.real_ip_header
        && HeaderName::try_from(h.as_str()).is_err()
    {
        return Err(format!("invalid real_ip_header {h:?}"));
    }
    Ok(match (&sc.real_ip, &sc.real_ip_header) {
        (None, None) => top.clone(),
        (None, Some(h)) => Arc::new(top.with(Some(h), None, None)?),
        (Some(SiteRealIp::Off), Some(_)) => {
            return Err("real_ip_header has no effect with real_ip: false; remove one".into());
        }
        (Some(SiteRealIp::Off), None) => Arc::new(top.none()),
        (
            Some(SiteRealIp::Own {
                header: Some(_), ..
            }),
            Some(_),
        ) => {
            return Err("real_ip_header and real_ip.header both name the header; keep one".into());
        }
        (
            Some(SiteRealIp::Own {
                header,
                trusted,
                recursive,
            }),
            short,
        ) => Arc::new(
            top.with(
                header.as_deref().or(short.as_deref()),
                trusted.as_deref(),
                *recursive,
            )
            .map_err(|e| format!("real_ip: {e}"))?,
        ),
    })
}

#[allow(clippy::too_many_arguments)]
fn compile_site(
    sc: &SiteConfig,
    cfg: &Config,
    pools: &mut BTreeMap<String, Arc<Pool>>,
    prev: Option<&Runtime>,
    crowdsec: Option<&Arc<crowdsec::Plan>>,
    trusts: &mut HashMap<String, Arc<ClientTrust>>,
    watched: &mut Vec<PathBuf>,
    env: &mut BuildEnv<'_>,
    realip: &Arc<RealIp>,
    pages: &mut Templates,
) -> Result<Site, String> {
    let d = &cfg.defaults;
    let body_temp_dir: Arc<Path> = Arc::from(
        d.request_body_temp_dir
            .as_deref()
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir),
    );
    if !valid_id(&sc.id) {
        return Err(format!(
            "site id {:?} must be letters, digits, '.', '-' or '_'",
            sc.id
        ));
    }
    let resolver = env.resolver.clone();
    // A pool by name, or an inline one built under `name` (keeping its health state across
    // reloads when unchanged).
    let mut upstream = |r: &UpstreamRef, name: String| match r {
        UpstreamRef::Named(n) => pools
            .get(n)
            .cloned()
            .ok_or_else(|| format!("unknown upstream {n:?}")),
        UpstreamRef::Inline(pc) => {
            let old = prev.and_then(|p| p.pools.get(&name));
            let pool = Pool::build(&name, pc, old, env).map_err(|e| format!("upstream: {e}"))?;
            pools.insert(name, pool.clone());
            Ok(pool)
        }
    };
    let pool = match &sc.upstream {
        None if sc.files.is_none() => {
            return Err("needs an upstream, files, or both".into());
        }
        None if sc.cache.is_some() => return Err("cache needs an upstream".into()),
        None => None,
        Some(r) => Some(upstream(r, format!("site:{}", sc.id))?),
    };
    let files = sc
        .files
        .as_ref()
        .map(|f| Files::compile(f, pool.is_some()).map(Arc::new))
        .transpose()?;
    let cache = sc
        .cache
        .as_ref()
        .map(|c| SiteCache::compile(c).map_err(|e| format!("cache: {e}")))
        .transpose()?;
    let header = |what: &str, v: &Option<String>| {
        v.as_deref()
            .map(|h| HeaderValue::try_from(h).map_err(|_| format!("invalid {what} {h:?}")))
            .transpose()
    };
    let realip = site_real_ip(sc, realip)?;
    // Sites sharing a CA file share one trust, loaded once per build.
    let mtls = match &sc.mtls {
        None => None,
        Some(m) => {
            let trust = match trusts.get(&m.ca) {
                Some(t) => t.clone(),
                None => {
                    let t = Arc::new(ClientTrust::load(&m.ca)?);
                    watched.push(PathBuf::from(&m.ca));
                    trusts.insert(m.ca.clone(), t.clone());
                    t
                }
            };
            Some(Mtls {
                trust,
                optional: m.optional,
            })
        }
    };
    let plugins = Chain::build(
        &sc.plugins,
        &sc.id,
        crowdsec,
        &resolver,
        watched,
        &mut upstream,
    )?;
    if pool.is_none() && plugins.uses_site_pool() {
        return Err("a proxy rule without its own upstream needs the site's upstream".into());
    }
    let read_timeout = sc.read_timeout.unwrap_or(d.read_timeout).0;
    let block_page = Arc::new(
        BlockPage::build(&sc.block_page.over(&d.block_page), pages, watched)
            .map_err(|e| e.to_string())?,
    );
    let request_buffering = sc
        .request_buffering
        .unwrap_or(d.request_buffering)
        .0
        .map(|size| BodyBuffering {
            size,
            memory: sc.request_body_memory.unwrap_or(d.request_body_memory).0,
            temp_dir: body_temp_dir,
        });
    if let Some(b) = &request_buffering
        && b.spills()
        && !b.temp_dir.is_dir()
    {
        return Err(format!(
            "site {:?}: request_body_temp_dir {} is not a directory",
            sc.id,
            b.temp_dir.display()
        ));
    }
    Ok(Site {
        id: Arc::from(sc.id.as_str()),
        pool,
        force_https: sc.force_https,
        hsts: header("hsts", &sc.hsts)?,
        max_body: sc.max_body_size.unwrap_or(d.max_body_size).0,
        request_buffering,
        connect_timeout: sc.connect_timeout.unwrap_or(d.connect_timeout).0,
        read_timeout,
        write_timeout: sc.write_timeout.unwrap_or(d.write_timeout).0,
        upgrade: sc.upgrade,
        upgrade_idle_timeout: sc.upgrade_idle_timeout.map_or(read_timeout, |t| t.0),
        realip,
        compression: sc.compression.unwrap_or(d.compression),
        forwarded_for: sc.forwarded_for.unwrap_or(d.forwarded_for),
        block_page,
        upstream_host: header("upstream_host", &sc.upstream_host)?,
        mtls,
        plugins,
        metrics: SiteMetrics::new(&sc.id, cache.is_some()),
        files,
        cache,
    })
}

/// Compile the configuration. `prev` is the running runtime on a reload: pools whose
/// definition did not change are taken over with their health state.
pub fn build(
    cfg: &Config,
    config_path: Option<PathBuf>,
    prev: Option<&Runtime>,
) -> Result<Built, String> {
    if cfg.tls.watch_interval.0.is_zero()
        || std::time::Instant::now()
            .checked_add(cfg.tls.watch_interval.0)
            .is_none()
    {
        return Err("tls.watch_interval must be positive and fit the runtime clock".into());
    }
    let mut warnings = Vec::new();
    let mut watched: Vec<PathBuf> = config_path.into_iter().collect();

    let (mut certs, cert_files) =
        CertStore::build(&cfg.tls.certs, cfg.tls.default_cert.as_deref())?;
    watched.extend(cert_files);

    let mut pools = BTreeMap::new();
    let mut tls_swaps = Vec::new();
    let resolver = Arc::new(crate::dns::Resolver::from_config(cfg.resolver.as_ref())?);
    let mut pool_warnings = Vec::new();
    let mut env = BuildEnv {
        resolver: &resolver,
        swaps: &mut tls_swaps,
        warnings: &mut pool_warnings,
    };
    for (name, pc) in &cfg.upstreams {
        if !valid_id(name) {
            return Err(format!(
                "upstream name {name:?} must be letters, digits, '.', '-' or '_'"
            ));
        }
        let old = prev.and_then(|p| p.pools.get(name));
        let pool =
            Pool::build(name, pc, old, &mut env).map_err(|e| format!("upstream {name:?}: {e}"))?;
        pools.insert(name.clone(), pool);
    }

    let mut acme = cfg.tls.acme.as_ref().map(acme_plan).transpose()?;
    let crowdsec = cfg
        .crowdsec
        .as_ref()
        .map(|c| crowdsec::Plan::build(c, &mut watched).map(Arc::new))
        .transpose()?;
    let notify = cfg
        .notify
        .as_ref()
        .map(|c| crate::notify::Plan::build(c, &mut watched).map(Arc::new))
        .transpose()?;
    let streams = crate::streams::build_all(&cfg.streams)?;
    let otel = cfg
        .opentelemetry
        .as_ref()
        .map(|c| crate::otel::Plan::build(c).map(Arc::new))
        .transpose()?;
    let mut exact = HashMap::with_hasher(foldhash::fast::RandomState::default());
    let mut wildcard = Vec::new();
    let mut sites = Vec::new();
    let mut ids = HashSet::new();
    let mut trusts = HashMap::new();
    let mut pages = Templates::new();
    let default_block_page = Arc::new(
        BlockPage::build(&cfg.defaults.block_page, &mut pages, &mut watched)
            .map_err(|e| format!("defaults: {e}"))?,
    );
    let realip = Arc::new(RealIp::new(
        &cfg.real_ip.header,
        &cfg.real_ip.trusted,
        cfg.real_ip.recursive,
    )?);
    for sc in cfg.sites.iter().filter(|s| s.enabled) {
        if !ids.insert(sc.id.clone()) {
            return Err(format!("duplicate site id {:?}", sc.id));
        }
        let site = Arc::new(
            compile_site(
                sc,
                cfg,
                &mut pools,
                prev,
                crowdsec.as_ref(),
                &mut trusts,
                &mut watched,
                &mut env,
                &realip,
                &mut pages,
            )
            .map_err(|e| format!("site {:?}: {e}", sc.id))?,
        );
        if site.mtls.is_some() && cfg.listen.https.is_empty() {
            warnings.push(format!(
                "site {:?}: mtls without listen.https refuses every request",
                sc.id
            ));
        }
        sites.push(site.clone());
        if sc.hosts.is_empty() {
            return Err(format!("site {:?} has no hosts", sc.id));
        }
        if sc.acme_challenge.is_some() && !sc.acme {
            return Err(format!(
                "site {:?}: acme_challenge without acme: true",
                sc.id
            ));
        }
        if sc.acme {
            acme_site(
                sc,
                cfg,
                acme.as_mut(),
                &mut certs,
                &mut watched,
                &mut warnings,
            )
            .map_err(|e| format!("site {:?}: {e}", sc.id))?;
        }
        for h in &sc.hosts {
            let h = normalize_host(h).map_err(|e| format!("site {:?}: {e}", sc.id))?;
            if let Some(cert) = &sc.cert {
                certs
                    .add_override(&h, cert)
                    .map_err(|e| format!("site {:?}: {e}", sc.id))?;
            }
            if sc.acme && !certs.covers(&h) {
                warnings.push(format!(
                    "site {:?}: waiting for an ACME certificate for {h}",
                    sc.id
                ));
            } else if !cfg.listen.https.is_empty()
                && (site.force_https || site.hsts.is_some())
                && !certs.covers(&h)
            {
                warnings.push(format!("site {:?}: no certificate covers {h}", sc.id));
            }
            let dup = if let Some(suffix) = h.strip_prefix('*') {
                if wildcard.iter().any(|(s, _): &(String, _)| s == suffix) {
                    true
                } else {
                    wildcard.push((suffix.to_string(), site.clone()));
                    false
                }
            } else {
                exact.insert(h.clone(), site.clone()).is_some()
            };
            if dup {
                return Err(format!("host {h} is listed by more than one site"));
            }
        }
    }
    wildcard.sort_by_key(|(s, _)| std::cmp::Reverse(s.len()));
    for name in cfg.upstreams.keys() {
        let used = sites.iter().any(|s| {
            s.pool
                .iter()
                .chain(s.plugins.pools())
                .any(|p| &*p.name == name.as_str())
        });
        if !used {
            warnings.push(format!("upstream {name:?} is not used by any enabled site"));
        }
    }

    cloudflare_warnings(cfg, &sites, &mut warnings);
    // Trusting every address lets any client name its own; and since connection-level
    // checks skip every peer some site trusts, it also turns CrowdSec's drops off for all.
    let everyone = |r: &RealIp| r.trusted().iter().any(|c| c.prefix() == 0);
    let mut open_to_all: Vec<String> = Vec::new();
    if everyone(&realip) {
        open_to_all.push("real_ip.trusted".into());
    }
    for site in &sites {
        if !Arc::ptr_eq(&site.realip, &realip) && everyone(&site.realip) {
            open_to_all.push(format!("site {:?} real_ip.trusted", site.id));
        }
    }
    for what in open_to_all {
        warnings.push(format!(
            "{what} trusts every address (/0): any client can name its own address for \
             ip_filter, limits, CrowdSec and the access log, and crowdsec.drop_connections \
             drops nobody; list the proxies' addresses, unless only they can reach the listeners"
        ));
    }
    // Peers some site believes: connection-level checks (CrowdSec drops) cannot know the
    // site yet and leave these to the per-request judgement.
    let mut trusted_proxies: Vec<Cidr> = realip.trusted().to_vec();
    for site in &sites {
        for c in site.realip.trusted() {
            if !trusted_proxies.contains(c) {
                trusted_proxies.push(*c);
            }
        }
    }
    if cfg.default_site.close && cfg.default_site.page.is_some() {
        return Err("default_site: page and close exclude each other; keep one".into());
    }
    if cfg.default_site.close && !cfg.default_site.hosts.is_empty() {
        return Err(
            "default_site: close already refuses every unknown host; drop hosts or close".into(),
        );
    }
    let default_hosts = if cfg.default_site.hosts.is_empty() {
        None
    } else {
        Some(
            HostSet::new(&cfg.default_site.hosts)
                .map_err(|e| format!("default_site.hosts: {e}"))?,
        )
    };
    let default_page = match &cfg.default_site.page {
        Some(p) => {
            watched.push(PathBuf::from(p));
            Some(Bytes::from(
                std::fs::read(p).map_err(|e| format!("default_site.page {p}: {e}"))?,
            ))
        }
        None => None,
    };
    let acme_webroot = cfg.tls.acme_webroot.as_ref().map(PathBuf::from);
    if let Some(root) = &acme_webroot
        && !root.is_dir()
    {
        warnings.push(format!(
            "tls.acme_webroot {} is not a directory",
            root.display()
        ));
    }
    if cfg.listen.http.is_empty() && cfg.listen.https.is_empty() {
        return Err("listen: no http or https addresses".into());
    }
    // A renewed upstream client certificate is picked up like a server one.
    for p in pools.values() {
        for f in &p.tls_files {
            if !watched.contains(f) {
                watched.push(f.clone());
            }
        }
    }
    crate::config::check_listen(&cfg.listen)?;
    crate::config::check_server(&cfg.server)?;
    let server_header = match &cfg.defaults.server_header {
        ServerHeader::Off => None,
        ServerHeader::Value(v) => Some(server_header(v)?),
    };

    // Names of resolve_interval pools that do not resolve now.
    warnings.append(&mut pool_warnings);
    Ok(Built {
        runtime: Runtime {
            router: Router { exact, wildcard },
            sites,
            pools,
            realip,
            trusted_proxies,
            default_page,
            default_close: cfg.default_site.close,
            default_hosts,
            block_page: default_block_page,
            default_metrics: SiteMetrics::new("-", false),
            acme_webroot,
            acme: acme.map(Arc::new),
            crowdsec,
            notify,
            otel,
            ocsp_stapling: cfg.tls.ocsp_stapling,
            streams,
            mtls: !trusts.is_empty(),
            cache: cfg.cache,
            upstream_idle_timeout: cfg.defaults.upstream_idle_timeout.0,
            client_keepalive_secs: cfg
                .defaults
                .keepalive_timeout
                .0
                .as_secs_f64()
                .ceil()
                .max(1.0) as u64,
            server_header,
            watched,
            loaded_at: SystemTime::now(),
            config_sha256: [0; 32],
        },
        certs,
        warnings,
        tls_swaps,
    })
}

/// A `Server` value: printable ASCII as written, no more than a product name and comments.
fn server_header(v: &str) -> Result<HeaderValue, String> {
    let err = |why: &str| Err(format!("defaults.server_header {v:?} {why}"));
    if v.trim().is_empty() {
        return err("is empty; write off to send no Server header");
    }
    if v.trim() != v || v.len() > 64 || !v.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return err("must be 1 to 64 printable ASCII characters, without surrounding spaces");
    }
    Ok(HeaderValue::from_str(v).expect("printable ASCII"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::parse;

    #[test]
    fn server_header_setting() {
        let rt = |defaults: &str| {
            let cfg = parse(&format!(
                "listen: {{ http: [\"127.0.0.1:0\"] }}\ndefaults: {{ {defaults} }}\n"
            ))
            .unwrap();
            build(&cfg, None, None).map(|b| b.runtime.server_header)
        };
        // On by default; `off` or `false` sends none.
        assert_eq!(rt("").unwrap().unwrap(), "conduit");
        assert_eq!(rt("server_header: off").unwrap(), None);
        assert_eq!(rt("server_header: false").unwrap(), None);
        assert_eq!(rt("server_header: edge").unwrap().unwrap(), "edge");
        assert_eq!(
            rt("server_header: \"conduit (edge)\"").unwrap().unwrap(),
            "conduit (edge)"
        );
        for bad in [
            "\"\"",
            "\" \"",
            "\" conduit\"",
            "\"conduit\\r\\nX-Evil: 1\"",
            "\"conduit\\u00e9\"",
            &format!("{:?}", "x".repeat(65)),
        ] {
            let e = rt(&format!("server_header: {bad}")).unwrap_err();
            assert!(e.contains("defaults.server_header"), "{bad}: {e}");
        }
    }

    #[test]
    fn default_site_hosts_are_checked() {
        let build_with = |default_site: &str| {
            let cfg = parse(&format!(
                "listen: {{ http: [\"127.0.0.1:0\"] }}\ndefault_site: {{ {default_site} }}\n"
            ))
            .unwrap();
            build(&cfg, None, None).map(|b| b.runtime)
        };
        let rt = build_with("hosts: [Intra.Example.com, \"*.corp.example.com\"]").unwrap();
        assert!(!rt.closes_unknown("intra.example.com"));
        assert!(!rt.closes_unknown("a.b.corp.example.com"));
        assert!(rt.closes_unknown("corp.example.com"));
        assert!(rt.closes_unknown("other.example.net"));
        assert!(rt.closes_unknown(""));
        // Without hosts nothing changes: every unknown host gets the page or 404.
        assert!(!build_with("").unwrap().closes_unknown("other.example.net"));
        assert!(
            build_with("close: true")
                .unwrap()
                .closes_unknown("other.example.net")
        );
        let e = build_with("close: true, hosts: [a.example.com]")
            .err()
            .unwrap();
        assert!(e.contains("drop hosts or close"), "{e}");
        let e = build_with("hosts: [\"bad host\"]").err().unwrap();
        assert!(e.contains("default_site.hosts"), "{e}");
    }

    #[test]
    fn pools_and_references() {
        let cfg = parse(
            r#"
listen: { http: ["127.0.0.1:0"] }
upstreams:
  app: { backends: ["http://127.0.0.1:3000", "http://127.0.0.1:3001"], balance: least_conn }
  spare: { backends: ["http://127.0.0.1:3002"] }
sites:
  - { id: a, hosts: [a.test], upstream: app }
  - { id: b, hosts: [b.test], upstream: "http://127.0.0.1:4000" }
"#,
        )
        .unwrap();
        let b = build(&cfg, None, None).unwrap();
        let rt = &b.runtime;
        assert_eq!(
            &*rt.router
                .lookup("a.test")
                .unwrap()
                .pool
                .as_ref()
                .unwrap()
                .name,
            "app"
        );
        assert_eq!(
            rt.router
                .lookup("a.test")
                .unwrap()
                .pool
                .as_ref()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            &*rt.router
                .lookup("b.test")
                .unwrap()
                .pool
                .as_ref()
                .unwrap()
                .name,
            "site:b"
        );
        assert_eq!(
            rt.pools.keys().collect::<Vec<_>>(),
            ["app", "site:b", "spare"]
        );
        assert!(
            b.warnings.iter().any(|w| w.contains("\"spare\"")),
            "{:?}",
            b.warnings
        );

        // A reload keeps unchanged pools, including inline ones.
        let again = build(&cfg, None, Some(rt)).unwrap().runtime;
        assert!(Arc::ptr_eq(&rt.pools["app"], &again.pools["app"]));
        assert!(Arc::ptr_eq(&rt.pools["site:b"], &again.pools["site:b"]));

        let bad = parse("listen: { http: [\"127.0.0.1:0\"] }\nsites:\n  - { id: a, hosts: [a], upstream: nope }\n").unwrap();
        let err = build(&bad, None, None).err().unwrap();
        assert!(err.contains("unknown upstream"), "{err}");
    }

    #[test]
    fn real_ip_per_site() {
        let yaml = |sites: &str| {
            format!(
                "listen: {{ http: [\"127.0.0.1:0\"] }}\nreal_ip: {{ trusted: [10.0.0.0/8] }}\nsites:\n{sites}"
            )
        };
        let cfg = parse(&yaml(concat!(
            "  - { id: a, hosts: [a.test], upstream: \"http://127.0.0.1:1\" }\n",
            "  - { id: b, hosts: [b.test], upstream: \"http://127.0.0.1:1\", real_ip: false }\n",
            "  - { id: c, hosts: [c.test], upstream: \"http://127.0.0.1:1\",\n",
            "      real_ip: { header: X-Forwarded-For, trusted: [192.0.2.0/24] } }\n",
            "  - { id: d, hosts: [d.test], upstream: \"http://127.0.0.1:1\", real_ip_header: CF-Connecting-IP }\n",
            "  - { id: e, hosts: [e.test], upstream: \"http://127.0.0.1:1\",\n",
            "      real_ip: { recursive: false }, real_ip_header: X-Forwarded-For }\n",
        )))
        .unwrap();
        let rt = build(&cfg, None, None).unwrap().runtime;
        let site = |h: &str| rt.router.lookup(h).unwrap().clone();
        let resolve = |h: &str, peer: &str, name: &str, value: &str| {
            let mut m = http::HeaderMap::new();
            m.insert(
                http::HeaderName::try_from(name).unwrap(),
                value.parse().unwrap(),
            );
            let r = &site(h).realip;
            let (ip, trusted) = r.resolve(peer.parse().unwrap(), m.get_all(&r.header));
            (ip.to_string(), trusted)
        };
        // a: the top-level real_ip, shared rather than copied.
        assert!(Arc::ptr_eq(&site("a.test").realip, &rt.realip));
        assert_eq!(
            resolve("a.test", "10.1.1.1", "x-real-ip", "203.0.113.9"),
            ("203.0.113.9".into(), true)
        );
        // b: no proxy is believed, not even the top-level ones.
        assert_eq!(
            resolve("b.test", "10.1.1.1", "x-real-ip", "203.0.113.9"),
            ("10.1.1.1".into(), false)
        );
        // c: its own list and header replace the top-level ones.
        assert_eq!(
            resolve("c.test", "10.1.1.1", "x-forwarded-for", "203.0.113.9"),
            ("10.1.1.1".into(), false)
        );
        assert_eq!(
            resolve(
                "c.test",
                "192.0.2.5",
                "x-forwarded-for",
                "198.51.100.7, 192.0.2.6"
            ),
            ("198.51.100.7".into(), true)
        );
        // d: real_ip_header keeps the top-level list.
        assert_eq!(site("d.test").realip.header.as_str(), "cf-connecting-ip");
        assert_eq!(
            resolve("d.test", "10.1.1.1", "cf-connecting-ip", "203.0.113.9"),
            ("203.0.113.9".into(), true)
        );
        // e: real_ip_header with real_ip's other keys; not recursive takes the rightmost.
        assert_eq!(
            resolve(
                "e.test",
                "10.1.1.1",
                "x-forwarded-for",
                "203.0.113.9, 10.2.2.2"
            ),
            ("10.2.2.2".into(), true)
        );
        // Connection-level checks know every proxy some site trusts.
        for (ip, want) in [
            ("10.1.1.1", true),
            ("192.0.2.5", true),
            ("::ffff:192.0.2.5", true),
            ("203.0.113.1", false),
        ] {
            assert_eq!(rt.is_trusted_proxy(ip.parse().unwrap()), want, "{ip}");
        }

        for (site, why) in [
            ("real_ip: true", "real_ip: true is what a site does"),
            ("real_ip: { nope: 1 }", "unknown field `nope`"),
            (
                "real_ip: false, real_ip_header: X-A",
                "no effect with real_ip: false",
            ),
            (
                "real_ip: { header: X-A }, real_ip_header: X-B",
                "both name the header",
            ),
            ("real_ip: { trusted: [10.0.0.0/40] }", "real_ip: "),
            ("real_ip_header: \"bad header\"", "invalid real_ip_header"),
        ] {
            let doc = yaml(&format!(
                "  - {{ id: x, hosts: [x.test], upstream: \"http://127.0.0.1:1\", {site} }}\n"
            ));
            let err = match parse(&doc) {
                Err(e) => e,
                Ok(cfg) => build(&cfg, None, None).err().unwrap_or_default(),
            };
            assert!(err.contains(why), "{site}: {err}");
        }
    }

    #[test]
    fn trusting_every_address_is_reported() {
        let warnings = |yaml: &str| build(&parse(yaml).unwrap(), None, None).unwrap().warnings;
        let top = warnings(concat!(
            "listen: { http: [\"127.0.0.1:0\"] }\nreal_ip: { trusted: [0.0.0.0/0] }\nsites:\n",
            "  - { id: a, hosts: [a.test], upstream: \"http://127.0.0.1:1\" }\n",
        ));
        assert!(
            top.iter()
                .any(|w| w.starts_with("real_ip.trusted trusts every address")),
            "{top:?}"
        );
        // Reported once for the top level, not again for each site that shares it.
        assert_eq!(
            top.iter()
                .filter(|w| w.contains("trusts every address"))
                .count(),
            1,
            "{top:?}"
        );
        let site = warnings(concat!(
            "listen: { http: [\"127.0.0.1:0\"] }\nsites:\n",
            "  - { id: a, hosts: [a.test], upstream: \"http://127.0.0.1:1\", real_ip: { trusted: [\"::/0\"] } }\n",
            "  - { id: b, hosts: [b.test], upstream: \"http://127.0.0.1:1\" }\n",
        ));
        assert!(
            site.iter()
                .any(|w| w.starts_with(r#"site "a" real_ip.trusted trusts every address"#)),
            "{site:?}"
        );
        assert!(!site.iter().any(|w| w.contains("\"b\"")), "{site:?}");
        let fine = warnings(concat!(
            "listen: { http: [\"127.0.0.1:0\"] }\nreal_ip: { trusted: [10.0.0.0/8] }\nsites:\n",
            "  - { id: a, hosts: [a.test], upstream: \"http://127.0.0.1:1\" }\n",
        ));
        assert!(
            !fine.iter().any(|w| w.contains("every address")),
            "{fine:?}"
        );
    }

    #[test]
    fn cloudflare_trust_is_judged_per_site() {
        let cfg = parse(concat!(
            "listen: { http: [\"127.0.0.1:0\"] }\n",
            "real_ip: { trusted: [cloudflare], header: CF-Connecting-IP }\n",
            "sites:\n",
            "  - { id: proxied, hosts: [p.test], upstream: \"http://127.0.0.1:1\" }\n",
            "  - { id: direct, hosts: [d.test], upstream: \"http://127.0.0.1:1\", real_ip: false }\n",
            "  - { id: lan, hosts: [l.test], upstream: \"http://127.0.0.1:1\", real_ip: { trusted: [10.0.0.0/8] } }\n",
        ))
        .unwrap();
        let w = build(&cfg, None, None).unwrap().warnings;
        let all = w
            .iter()
            .find(|w| w.starts_with("real_ip.trusted includes cloudflare"))
            .unwrap_or_else(|| panic!("{w:?}"));
        assert!(all.contains(r#"sites "proxied" with"#), "{all}");
        assert!(all.contains("real_ip: false"), "{all}");
        // A site that trusts Cloudflare by itself is reported even when the top level does not.
        let cfg = parse(concat!(
            "listen: { http: [\"127.0.0.1:0\"] }\n",
            "sites:\n",
            "  - { id: own, hosts: [o.test], upstream: \"http://127.0.0.1:1\", real_ip: { trusted: [cloudflare] } }\n",
            "  - { id: plain, hosts: [n.test], upstream: \"http://127.0.0.1:1\" }\n",
        ))
        .unwrap();
        let w = build(&cfg, None, None).unwrap().warnings;
        assert!(w.iter().any(|w| w.contains(r#"sites "own" with"#)), "{w:?}");
        assert!(
            w.iter().any(|w| w.starts_with(
                r#"site "own": real_ip.trusted includes cloudflare but the site reads X-Real-IP"#
            )),
            "{w:?}"
        );
        assert!(!w.iter().any(|w| w.contains("\"plain\"")), "{w:?}");
    }

    #[test]
    fn trusting_cloudflare_is_reported() {
        let dir = std::env::temp_dir().join(format!("conduit-cf-warn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (own, shared) = (dir.join("own.pem"), dir.join("shared.pem"));
        std::fs::write(
            &own,
            crate::tls::test_certs::self_signed(&["aop.example.com"]).0,
        )
        .unwrap();
        std::fs::write(
            &shared,
            crate::tls::test_certs::self_signed(&["origin-pull.cloudflare.net"]).0,
        )
        .unwrap();
        let yaml = |real_ip: &str| {
            format!(
                r#"
listen: {{ http: ["127.0.0.1:0"], https: ["127.0.0.1:0"] }}
real_ip: {real_ip}
sites:
  - {{ id: own, hosts: [own.test], upstream: "http://127.0.0.1:3000", real_ip_header: CF-Connecting-IP, mtls: {{ ca: {own} }} }}
  - {{ id: shared, hosts: [shared.test], upstream: "http://127.0.0.1:3000", real_ip_header: CF-Connecting-IP, mtls: {{ ca: {shared} }} }}
  - {{ id: optional, hosts: [optional.test], upstream: "http://127.0.0.1:3000", real_ip_header: CF-Connecting-IP, mtls: {{ ca: {own}, optional: true }} }}
  - {{ id: open, hosts: [open.test], upstream: "http://127.0.0.1:3000" }}
"#,
                own = own.display(),
                shared = shared.display()
            )
        };
        let warnings = |real_ip: &str| {
            build(&parse(&yaml(real_ip)).unwrap(), None, None)
                .unwrap()
                .warnings
        };

        let w = warnings("{ trusted: [cloudflare] }");
        let all = w
            .iter()
            .find(|w| w.starts_with("real_ip.trusted includes cloudflare"))
            .unwrap_or_else(|| panic!("{w:?}"));
        assert!(
            all.contains(r#"sites "shared", "optional", "open" with"#),
            "{all}"
        );
        assert!(
            w.iter()
                .any(|w| w.starts_with(r#"site "shared": mtls.ca is Cloudflare's shared"#)),
            "{w:?}"
        );
        // Only the site left on the default header, which Cloudflare removes.
        let header: Vec<_> = w.iter().filter(|w| w.contains("reads X-Real-IP")).collect();
        assert_eq!(header.len(), 1, "{w:?}");
        assert!(header[0].starts_with(r#"site "open""#), "{w:?}");

        // A header chosen for every site, or nothing of Cloudflare's trusted: no warnings.
        let w = warnings("{ trusted: [cloudflare], header: CF-Connecting-IP }");
        assert!(!w.iter().any(|w| w.contains("X-Real-IP")), "{w:?}");
        let w = warnings("{ trusted: [10.0.0.0/8] }");
        assert!(!w.iter().any(|w| w.contains("loudflare")), "{w:?}");
    }

    #[cfg(feature = "management")]
    #[test]
    fn management_trusting_cloudflare_is_reported() {
        let dir = std::env::temp_dir().join(format!("conduit-cf-admin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (cert, key) = crate::tls::test_certs::self_signed(&["admin.test"]);
        let (cert_path, key_path) = (dir.join("admin.pem"), dir.join("admin.key"));
        std::fs::write(&cert_path, cert).unwrap();
        std::fs::write(&key_path, key).unwrap();
        let (own, shared) = (dir.join("own.pem"), dir.join("shared.pem"));
        std::fs::write(
            &own,
            crate::tls::test_certs::self_signed(&["aop.example.com"]).0,
        )
        .unwrap();
        std::fs::write(
            &shared,
            crate::tls::test_certs::self_signed(&["origin-pull.cloudflare.net"]).0,
        )
        .unwrap();
        let reported = |client_ca: Option<&std::path::Path>| {
            let ca = client_ca.map_or(String::new(), |p| format!(", client_ca: {}", p.display()));
            let cfg = parse(&format!(
                r#"
listen: {{ http: ["127.0.0.1:0"] }}
admin:
  listen: "127.0.0.1:0"
  tls: {{ cert: {cert}, key: {key}{ca} }}
  management:
    database: {db}
    real_ip: {{ trusted: [cloudflare] }}
sites:
  - {{ id: a, hosts: [a.test], upstream: "http://127.0.0.1:3000" }}
"#,
                cert = cert_path.display(),
                key = key_path.display(),
                db = dir.join("m.db").display(),
            ))
            .unwrap();
            build(&cfg, None, None)
                .unwrap()
                .warnings
                .iter()
                .any(|w| w.starts_with("admin.management.real_ip.trusted includes cloudflare"))
        };
        assert!(reported(None));
        assert!(reported(Some(&shared)));
        assert!(!reported(Some(&own)));
    }

    #[test]
    fn proxy_rule_pools() {
        let yaml = |extra: &str| {
            format!(
                r#"
listen: {{ http: ["127.0.0.1:0"] }}
upstreams:
  api: {{ backends: ["http://127.0.0.1:3000"] }}
sites:
  - id: a
    hosts: [a.test]
    plugins:
      - rules:
          - match: {{ path: {{ prefix: /api/ }} }}
            action: {{ proxy: {{ upstream: api, strip_prefix: /api }} }}
          - match: {{ path: {{ prefix: /beta/ }} }}
            action: {{ proxy: {{ upstream: "http://127.0.0.1:4000" }} }}
{extra}"#
            )
        };
        let files = &format!(
            "    files: {{ root: {} }}\n",
            std::env::temp_dir().display()
        );
        // A files-only site may route to pools of its own rules.
        let cfg = parse(&yaml(files)).unwrap();
        let b = build(&cfg, None, None).unwrap();
        let rt = &b.runtime;
        assert_eq!(
            rt.pools.keys().collect::<Vec<_>>(),
            ["api", "site:a:rule1.2"]
        );
        // Used by a rule, so no warning.
        assert!(
            !b.warnings.iter().any(|w| w.contains("\"api\"")),
            "{:?}",
            b.warnings
        );
        let pools: Vec<_> = rt
            .router
            .lookup("a.test")
            .unwrap()
            .plugins
            .pools()
            .iter()
            .map(|p| p.name.to_string())
            .collect();
        assert_eq!(pools, ["api", "site:a:rule1.2"]);
        // Reloads keep a rule's inline pool.
        let again = build(&cfg, None, Some(rt)).unwrap().runtime;
        assert!(Arc::ptr_eq(
            &rt.pools["site:a:rule1.2"],
            &again.pools["site:a:rule1.2"]
        ));

        // Without an upstream of its own, a proxy rule needs the site's.
        let own = format!(
            "{files}    plugins:\n      - rules:\n          - action: {{ proxy: {{ strip_prefix: /x }} }}\n"
        );
        let cfg = parse(&yaml("").replace(
            "    plugins:\n      - rules:\n",
            "    upstream: api\n    plugins:\n      - rules:\n",
        ))
        .unwrap();
        assert!(build(&cfg, None, None).is_ok());
        let bad = parse(&format!(
            "listen: {{ http: [\"127.0.0.1:0\"] }}\nsites:\n  - id: a\n    hosts: [a.test]\n{own}"
        ))
        .unwrap();
        let err = build(&bad, None, None).err().unwrap();
        assert!(err.contains("needs the site's upstream"), "{err}");
        let bad = parse(&yaml(files).replace("upstream: api,", "upstream: nope,")).unwrap();
        let err = build(&bad, None, None).err().unwrap();
        assert!(err.contains("unknown upstream \"nope\""), "{err}");
    }

    #[test]
    fn routing() {
        let cfg = parse(
            r#"
listen: { http: ["127.0.0.1:0"] }
sites:
  - id: a
    hosts: [App.Example.com]
    upstream: http://127.0.0.1:1
  - id: w
    hosts: ["*.example.com"]
    upstream: http://127.0.0.1:2
  - id: off
    enabled: false
    hosts: [off.example.com]
    upstream: http://127.0.0.1:3
"#,
        )
        .unwrap();
        let b = build(&cfg, None, None).unwrap();
        let r = &b.runtime.router;
        assert_eq!(r.lookup("app.example.com").unwrap().id, "a".into());
        assert_eq!(r.lookup("x.example.com").unwrap().id, "w".into());
        assert_eq!(r.lookup("a.b.example.com").unwrap().id, "w".into());
        assert_eq!(r.lookup("off.example.com").unwrap().id, "w".into());
        assert!(r.lookup("example.com").is_none());
        assert!(r.lookup("other.test").is_none());
    }

    #[test]
    fn acme_sites() {
        let dir = std::env::temp_dir().join(format!("conduit-acme-rt-{}", std::process::id()));
        let yaml = |site: &str, extra: &str| {
            format!(
                "listen: {{ http: [\"127.0.0.1:0\"], https: [\"127.0.0.1:0\"] }}\n\
                 tls: {{ acme: {{ storage: {:?}, directory: \"https://ca.test/dir\" }} }}\n{extra}\
                 sites:\n  - {{ id: a, upstream: \"http://127.0.0.1:1\", force_https: true, {site} }}\n",
                dir.to_string_lossy()
            )
        };
        let ok = yaml("hosts: [WWW.a.test, a.test.], acme: true", "");
        let b = build(&parse(&ok).unwrap(), None, None).unwrap();
        let plan = b.runtime.acme.as_ref().unwrap();
        let path = acme_dir(&dir, "https://ca.test/dir").join("a.pem");
        assert_eq!(plan.sites[0].hosts, ["a.test", "www.a.test"]);
        assert_eq!(plan.sites[0].path, path);
        assert!(b.runtime.watched.contains(&path));
        assert!(
            b.warnings
                .iter()
                .any(|w| w.contains("waiting for an ACME certificate")),
            "{:?}",
            b.warnings
        );

        // A stored certificate wins over SNI matching for the site's hosts.
        let (cert, key) = crate::tls::test_certs::self_signed(&["a.test", "www.a.test"]);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, [cert, key].concat()).unwrap();
        let b = build(&parse(&ok).unwrap(), None, None).unwrap();
        assert_eq!(
            b.certs.select(Some("www.a.test")).map(|c| c.name.as_str()),
            Some("acme:a")
        );
        assert!(b.warnings.is_empty(), "{:?}", b.warnings);
        // A broken file is reported, never fatal: the service orders a new one.
        std::fs::write(&path, "garbage").unwrap();
        let b = build(&parse(&ok).unwrap(), None, None).unwrap();
        assert!(
            b.warnings.iter().any(|w| w.contains("not used")),
            "{:?}",
            b.warnings
        );

        let err = |site: &str, extra: &str| {
            build(&parse(&yaml(site, extra)).unwrap(), None, None)
                .err()
                .unwrap()
        };
        let e = err("hosts: [\"*.a.test\"], acme: true", "");
        assert!(e.contains("wildcard") && e.contains("tls.acme.dns"), "{e}");
        let e = err(
            "hosts: [\"*.a.test\"], acme: true, acme_challenge: http",
            "",
        );
        assert!(e.contains("HTTP-01 cannot prove a wildcard"), "{e}");
        let e = err("hosts: [a.test], acme: true, acme_challenge: dns", "");
        assert!(e.contains("needs tls.acme.dns"), "{e}");
        let e = err("hosts: [a.test], acme_challenge: dns", "");
        assert!(e.contains("without acme: true"), "{e}");
        let e = err("hosts: [a.test], acme: true, cert: x", "");
        assert!(e.contains("cannot both"), "{e}");
        let no_section = "listen: { http: [\"127.0.0.1:0\"] }\nsites:\n  - { id: a, hosts: [a.test], upstream: \"http://127.0.0.1:1\", acme: true }\n";
        let e = build(&parse(no_section).unwrap(), None, None)
            .err()
            .unwrap();
        assert!(e.contains("tls.acme"), "{e}");
        let https_only =
            yaml("hosts: [a.test], acme: true", "").replace("http: [\"127.0.0.1:0\"], ", "");
        let e = build(&parse(&https_only).unwrap(), None, None)
            .err()
            .unwrap();
        assert!(e.contains("listen.http"), "{e}");
        // DNS-01: wildcards, and no listen.http needed.
        let token = dir.join("cf-token");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&token, "tok\n").unwrap();
        let with_dns = |site: &str| {
            yaml(site, "").replace(
                "directory: \"https://ca.test/dir\" }",
                &format!(
                    "directory: \"https://ca.test/dir\", dns: {{ provider: cloudflare, api_token_file: {:?} }} }}",
                    token.to_string_lossy()
                ),
            )
        };
        let wild = with_dns("hosts: [\"*.A.test\", a.test], acme: true")
            .replace("http: [\"127.0.0.1:0\"], ", "");
        let b = build(&parse(&wild).unwrap(), None, None).unwrap();
        let plan = b.runtime.acme.as_ref().unwrap();
        assert_eq!(plan.sites[0].hosts, ["*.a.test", "a.test"]);
        assert_eq!(plan.sites[0].challenge, AcmeChallenge::Dns);
        assert!(matches!(
            &plan.dns.as_ref().unwrap().provider,
            crate::acme_dns::Provider::Cloudflare { token, .. } if token == "tok"
        ));
        let b = build(
            &parse(&with_dns("hosts: [a.test], acme: true")).unwrap(),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            b.runtime.acme.as_ref().unwrap().sites[0].challenge,
            AcmeChallenge::Http
        );
        // A stored wildcard certificate serves the names below it.
        let wpath = acme_dir(&dir, "https://ca.test/dir").join("a.pem");
        let (cert, key) = crate::tls::test_certs::self_signed(&["*.a.test", "a.test"]);
        std::fs::write(&wpath, [cert, key].concat()).unwrap();
        let b = build(&parse(&wild).unwrap(), None, None).unwrap();
        assert_eq!(
            b.certs.select(Some("x.a.test")).map(|c| c.name.as_str()),
            Some("acme:a")
        );
        assert!(b.warnings.is_empty(), "{:?}", b.warnings);
        std::fs::remove_file(&wpath).ok();
        let plain =
            yaml("hosts: [a.test], acme: true", "").replace("https://ca.test", "http://ca.test");
        let e = build(&parse(&plain).unwrap(), None, None).err().unwrap();
        assert!(e.contains("https://"), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn acme_storage_per_directory() {
        let s = std::path::Path::new("/var/lib/conduit/acme");
        let prod = acme_dir(s, crate::config::LETSENCRYPT);
        let staging = acme_dir(s, crate::config::LETSENCRYPT_STAGING);
        assert!(
            prod.to_string_lossy()
                .starts_with("/var/lib/conduit/acme/acme-v02.api.letsencrypt.org-"),
            "{prod:?}"
        );
        assert_ne!(prod, staging);
        assert_eq!(prod, acme_dir(s, crate::config::LETSENCRYPT));
        let local = acme_dir(s, "https://localhost:14000/dir");
        assert!(
            local.to_string_lossy().contains("/localhost-14000-"),
            "{local:?}"
        );
    }

    #[test]
    fn duplicate_hosts_rejected() {
        let cfg = parse(
            r#"
listen: { http: ["127.0.0.1:0"] }
sites:
  - { id: a, hosts: [x.test], upstream: "http://127.0.0.1:1" }
  - { id: b, hosts: [X.test], upstream: "http://127.0.0.1:2" }
"#,
        )
        .unwrap();
        let err = build(&cfg, None, None).err().unwrap();
        assert!(err.contains("more than one site"), "{err}");
    }
}
