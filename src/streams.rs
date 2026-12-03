//! `streams:` TCP and UDP ports forwarded as they are, as Nginx Proxy Manager's streams and
//! nginx's `stream` module: no HTTP, no TLS termination, the bytes pass both ways.
//!
//! TCP runs on Pingora listening services (one per stream), so graceful upgrades hand the
//! sockets over like the HTTP listeners'. UDP keeps a session per client address: datagrams
//! from the client go to the backend through a socket of the session's own, and the
//! backend's replies return from the listening address. The listening addresses are taken
//! at start; upstreams, `allow`, timeouts and `proxy_protocol` follow reloads.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use log::{debug, warn};
use pingora::apps::ServerApp;
use pingora::protocols::Stream;
use pingora::server::ShutdownWatch;
use pingora::services::background::BackgroundService;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

use crate::config::{StreamConfig, StreamProtocol};
use crate::metrics;
use crate::proxy::Shared;
use crate::realip::Cidr;

/// At most this many UDP sessions per stream; datagrams from further clients are dropped.
const MAX_UDP_SESSIONS: usize = 8192;
const UDP_BUF: usize = 64 * 1024;
const TCP_BUF: usize = 32 * 1024;

/// A stream's settings, checked and ready; rebuilt with every reload.
#[derive(Debug)]
pub struct Plan {
    pub id: Arc<str>,
    pub protocol: StreamProtocol,
    pub listen: Vec<String>,
    upstreams: Vec<String>,
    allow: Vec<Cidr>,
    tcp_idle: Duration,
    udp_idle: Duration,
    connect_timeout: Duration,
    proxy_protocol: bool,
    /// Where the next connection starts in `upstreams`.
    next: AtomicUsize,
}

fn host_port(s: &str) -> Result<(), String> {
    let (host, port) = s
        .rsplit_once(':')
        .ok_or_else(|| format!("{s:?}: write host:port"))?;
    port.parse::<u16>()
        .ok()
        .filter(|p| *p != 0)
        .ok_or_else(|| format!("{s:?}: invalid port"))?;
    if host.trim_matches(['[', ']']).is_empty() || host.contains('/') {
        return Err(format!("{s:?}: write host:port"));
    }
    Ok(())
}

impl Plan {
    pub fn build(c: &StreamConfig) -> Result<Plan, String> {
        let at = |e: String| format!("stream {:?}: {e}", c.id);
        if !crate::runtime::valid_id(&c.id) {
            return Err(at("id must be letters, digits, '.', '-' or '_'".into()));
        }
        if c.listen.is_empty() {
            return Err(at("listen is empty".into()));
        }
        for l in &c.listen {
            l.parse::<SocketAddr>()
                .map_err(|_| at(format!("listen {l:?}: write ip:port")))?;
        }
        if c.upstream.is_empty() {
            return Err(at("upstream is empty".into()));
        }
        for u in &c.upstream {
            host_port(u).map_err(|e| at(format!("upstream {e}")))?;
        }
        let allow = c
            .allow
            .iter()
            .map(|a| Cidr::parse(a))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| at(format!("allow: {e}")))?;
        if c.proxy_protocol && c.protocol == StreamProtocol::Udp {
            return Err(at("proxy_protocol is for TCP".into()));
        }
        let idle = c.idle_timeout.map(|d| d.0);
        Ok(Plan {
            id: Arc::from(c.id.as_str()),
            protocol: c.protocol,
            listen: c.listen.clone(),
            upstreams: c.upstream.clone(),
            allow,
            tcp_idle: idle.unwrap_or(Duration::from_secs(600)),
            udp_idle: idle.unwrap_or(Duration::from_secs(30)),
            connect_timeout: c.connect_timeout.0,
            proxy_protocol: c.proxy_protocol,
            next: AtomicUsize::new(0),
        })
    }

    fn allows(&self, ip: IpAddr) -> bool {
        self.allow.is_empty() || self.allow.iter().any(|c| c.contains(ip))
    }

    /// The upstreams in the order this connection tries them.
    fn order(&self) -> impl Iterator<Item = &str> {
        let start = self.next.fetch_add(1, Relaxed) % self.upstreams.len();
        let (a, b) = self.upstreams.split_at(start);
        b.iter().chain(a).map(String::as_str)
    }
}

/// The plans of a configuration, by id.
pub fn build_all(streams: &[StreamConfig]) -> Result<HashMap<String, Arc<Plan>>, String> {
    let mut out = HashMap::new();
    let mut ports = HashMap::new();
    for c in streams.iter().filter(|s| s.enabled) {
        let plan = Plan::build(c)?;
        for l in &plan.listen {
            for udp in [false, true] {
                let used = if udp {
                    plan.protocol.udp()
                } else {
                    plan.protocol.tcp()
                };
                if used && let Some(other) = ports.insert((l.clone(), udp), c.id.clone()) {
                    return Err(format!(
                        "streams {other:?} and {:?} both listen on {l} ({})",
                        c.id,
                        if udp { "udp" } else { "tcp" }
                    ));
                }
            }
        }
        if out.insert(c.id.clone(), Arc::new(plan)).is_some() {
            return Err(format!("duplicate stream id {:?}", c.id));
        }
    }
    Ok(out)
}

/// What decides, at start, which listeners exist: ids, protocols and addresses. A change
/// needs a restart (or a graceful upgrade).
pub fn listeners(streams: &[StreamConfig]) -> Vec<(String, StreamProtocol, Vec<String>)> {
    streams
        .iter()
        .filter(|s| s.enabled)
        .map(|s| (s.id.clone(), s.protocol, s.listen.clone()))
        .collect()
}

fn current(shared: &Shared, id: &str) -> Option<Arc<Plan>> {
    shared.runtime.load().streams.get(id).cloned()
}

async fn connect(plan: &Plan) -> Option<(TcpStream, String)> {
    for upstream in plan.order() {
        let attempt = async {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host(upstream).await?.collect();
            let mut last = std::io::Error::other("no address");
            for addr in addrs {
                match TcpStream::connect(addr).await {
                    Ok(s) => return Ok(s),
                    Err(e) => last = e,
                }
            }
            Err(last)
        };
        match tokio::time::timeout(plan.connect_timeout, attempt).await {
            Ok(Ok(s)) => return Some((s, upstream.to_string())),
            Ok(Err(e)) => debug!("stream {}: {upstream}: {e}", plan.id),
            Err(_) => debug!("stream {}: {upstream}: connect timed out", plan.id),
        }
    }
    None
}

/// The PROXY protocol v1 line for a connection from `client` to `local`.
fn proxy_line(client: SocketAddr, local: SocketAddr) -> String {
    let (client, local) = (canonical(client), canonical(local));
    let family = if client.is_ipv4() && local.is_ipv4() {
        "TCP4"
    } else {
        "TCP6"
    };
    let ip = |a: SocketAddr| match (family, a.ip()) {
        ("TCP6", IpAddr::V4(v4)) => v4.to_ipv6_mapped().to_string(),
        (_, ip) => ip.to_string(),
    };
    format!(
        "PROXY {family} {} {} {} {}\r\n",
        ip(client),
        ip(local),
        client.port(),
        local.port()
    )
}

fn canonical(a: SocketAddr) -> SocketAddr {
    match a.ip() {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(IpAddr::V4(v4), a.port()),
            None => a,
        },
        IpAddr::V4(_) => a,
    }
}

/// Bytes both ways until both sides are done or nothing moves for `idle`; a side that ends
/// its writing (half-close) passes that on, and the other direction goes on. Returns the
/// bytes from the client and to it.
async fn pipe(down: Stream, up: TcpStream, idle: Duration) -> (u64, u64) {
    let (mut dr, mut dw) = tokio::io::split(down);
    let (mut ur, mut uw) = up.into_split();
    let (mut b1, mut b2) = (vec![0u8; TCP_BUF], vec![0u8; TCP_BUF]);
    let (mut from_client, mut to_client) = (0u64, 0u64);
    let (mut client_done, mut upstream_done) = (false, false);
    while !(client_done && upstream_done) {
        tokio::select! {
            r = dr.read(&mut b1), if !client_done => match r {
                Ok(0) | Err(_) => {
                    client_done = true;
                    let _ = uw.shutdown().await;
                }
                Ok(n) => {
                    if uw.write_all(&b1[..n]).await.is_err() {
                        break;
                    }
                    from_client += n as u64;
                }
            },
            r = ur.read(&mut b2), if !upstream_done => match r {
                Ok(0) | Err(_) => {
                    upstream_done = true;
                    let _ = dw.shutdown().await;
                }
                Ok(n) => {
                    // Pingora's stream buffers writes: each piece goes out as it came.
                    if dw.write_all(&b2[..n]).await.is_err() || dw.flush().await.is_err() {
                        break;
                    }
                    to_client += n as u64;
                }
            },
            _ = tokio::time::sleep(idle) => break,
        }
    }
    (from_client, to_client)
}

/// The TCP side of one stream, on a Pingora listening service.
pub struct TcpApp {
    shared: Arc<Shared>,
    id: String,
}

impl TcpApp {
    pub fn new(shared: Arc<Shared>, id: String) -> TcpApp {
        TcpApp { shared, id }
    }
}

#[async_trait]
impl ServerApp for TcpApp {
    async fn process_new(
        self: &Arc<Self>,
        down: Stream,
        _shutdown: &ShutdownWatch,
    ) -> Option<Stream> {
        let digest = down.get_socket_digest();
        let client = digest
            .as_ref()
            .and_then(|d| d.peer_addr())
            .and_then(|a| a.as_inet())
            .copied();
        let local = digest
            .as_ref()
            .and_then(|d| d.local_addr())
            .and_then(|a| a.as_inet())
            .copied();
        let count = |result: &str| {
            metrics::L4_CONNECTIONS
                .with_label_values(&[&self.id, "tcp", result])
                .inc();
        };
        // A stream removed or turned off by a reload takes no new connections.
        let Some(plan) = current(&self.shared, &self.id).filter(|p| p.protocol.tcp()) else {
            count("refused");
            return None;
        };
        if !client.is_some_and(|c| plan.allows(c.ip())) {
            count("refused");
            return None;
        }
        let Some((mut up, upstream)) = connect(&plan).await else {
            count("failed");
            warn!(
                "stream {}: no upstream answered ({})",
                plan.id,
                plan.upstreams.join(", ")
            );
            return None;
        };
        if plan.proxy_protocol
            && let (Some(c), Some(l)) = (client, local)
            && up.write_all(proxy_line(c, l).as_bytes()).await.is_err()
        {
            count("failed");
            return None;
        }
        let _ = up.set_nodelay(true);
        count("ok");
        let open = metrics::L4_OPEN.with_label_values(&[&self.id, "tcp"]);
        open.inc();
        let started = Instant::now();
        let (from_client, to_client) = pipe(down, up, plan.tcp_idle).await;
        open.dec();
        let bytes = |dir: &str, n: u64| {
            metrics::L4_BYTES
                .with_label_values(&[&self.id, "tcp", dir])
                .inc_by(n);
        };
        bytes("in", from_client);
        bytes("out", to_client);
        debug!(
            "stream {}: {:?} to {upstream} ended after {:.1}s, {from_client} bytes in, {to_client} out",
            plan.id,
            client,
            started.elapsed().as_secs_f64()
        );
        None
    }
}

/// A UDP session: the backend socket of one client, and when it was last used (in
/// milliseconds since the stream began).
struct Session {
    up: Arc<UdpSocket>,
    last: AtomicU64,
}

/// The UDP side of one stream.
pub struct UdpService {
    shared: Arc<Shared>,
    id: String,
    listen: Vec<String>,
}

impl UdpService {
    pub fn new(shared: Arc<Shared>, id: String, listen: Vec<String>) -> UdpService {
        UdpService { shared, id, listen }
    }
}

/// A UDP socket that a second process can bind too (`SO_REUSEPORT`), so a graceful
/// upgrade's new process binds while the old one still answers.
fn bind_udp(addr: SocketAddr) -> std::io::Result<UdpSocket> {
    let domain = if addr.is_ipv4() {
        socket2::Domain::IPV4
    } else {
        socket2::Domain::IPV6
    };
    let s = socket2::Socket::new(domain, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
    s.set_reuse_port(true)?;
    if addr.is_ipv6() {
        s.set_only_v6(true)?;
    }
    s.set_nonblocking(true)?;
    s.bind(&addr.into())?;
    UdpSocket::from_std(s.into())
}

impl UdpService {
    async fn serve(self: Arc<Self>, sock: Arc<UdpSocket>, mut shutdown: ShutdownWatch) {
        let sessions: Arc<Mutex<HashMap<SocketAddr, Arc<Session>>>> = Arc::default();
        let epoch = Instant::now();
        let now = move || epoch.elapsed().as_millis() as u64;
        let mut buf = vec![0u8; UDP_BUF];
        loop {
            let (n, client) = tokio::select! {
                _ = shutdown.changed() => return,
                r = sock.recv_from(&mut buf) => match r {
                    Ok(r) => r,
                    Err(e) => {
                        debug!("stream {} udp: {e}", self.id);
                        continue;
                    }
                },
            };
            let count = |result: &str| {
                metrics::L4_CONNECTIONS
                    .with_label_values(&[&self.id, "udp", result])
                    .inc();
            };
            let Some(plan) = current(&self.shared, &self.id).filter(|p| p.protocol.udp()) else {
                continue;
            };
            if !plan.allows(client.ip()) {
                count("refused");
                continue;
            }
            let existing = sessions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&client)
                .cloned();
            let session = match existing {
                Some(s) => s,
                None => {
                    if sessions
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .len()
                        >= MAX_UDP_SESSIONS
                    {
                        count("refused");
                        continue;
                    }
                    let Some(up) = udp_upstream(&plan).await else {
                        count("failed");
                        continue;
                    };
                    count("ok");
                    let s = Arc::new(Session {
                        up: Arc::new(up),
                        last: AtomicU64::new(now()),
                    });
                    sessions
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(client, s.clone());
                    tokio::spawn(replies(
                        self.id.clone(),
                        s.clone(),
                        sock.clone(),
                        client,
                        sessions.clone(),
                        plan.udp_idle,
                        now,
                    ));
                    s
                }
            };
            session.last.store(now(), Relaxed);
            if session.up.send(&buf[..n]).await.is_ok() {
                metrics::L4_BYTES
                    .with_label_values(&[&self.id, "udp", "in"])
                    .inc_by(n as u64);
            }
        }
    }
}

/// A connected socket to the first upstream that resolves.
async fn udp_upstream(plan: &Plan) -> Option<UdpSocket> {
    for upstream in plan.order() {
        let Ok(Ok(mut addrs)) =
            tokio::time::timeout(plan.connect_timeout, tokio::net::lookup_host(upstream)).await
        else {
            continue;
        };
        let Some(addr) = addrs.next() else { continue };
        let any: SocketAddr = if addr.is_ipv4() {
            "0.0.0.0:0".parse().unwrap()
        } else {
            "[::]:0".parse().unwrap()
        };
        let Ok(s) = UdpSocket::bind(any).await else {
            continue;
        };
        if s.connect(addr).await.is_ok() {
            return Some(s);
        }
    }
    None
}

/// The backend's replies to one client, until the session is idle for `idle`.
async fn replies(
    id: String,
    s: Arc<Session>,
    listener: Arc<UdpSocket>,
    client: SocketAddr,
    sessions: Arc<Mutex<HashMap<SocketAddr, Arc<Session>>>>,
    idle: Duration,
    now: impl Fn() -> u64,
) {
    let open = metrics::L4_OPEN.with_label_values(&[&id, "udp"]);
    open.inc();
    let mut buf = vec![0u8; UDP_BUF];
    loop {
        let quiet = Duration::from_millis(now().saturating_sub(s.last.load(Relaxed)));
        let Some(wait) = idle.checked_sub(quiet).filter(|w| !w.is_zero()) else {
            break;
        };
        match tokio::time::timeout(wait, s.up.recv(&mut buf)).await {
            Ok(Ok(n)) => {
                s.last.store(now(), Relaxed);
                if listener.send_to(&buf[..n], client).await.is_ok() {
                    metrics::L4_BYTES
                        .with_label_values(&[&id, "udp", "out"])
                        .inc_by(n as u64);
                }
            }
            // ICMP unreachable from the backend shows here; the session waits for more.
            Ok(Err(_)) => tokio::time::sleep(Duration::from_millis(50)).await,
            Err(_) => {}
        }
    }
    sessions
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&client);
    open.dec();
}

#[async_trait]
impl BackgroundService for UdpService {
    async fn start(&self, shutdown: ShutdownWatch) {
        let me = Arc::new(UdpService {
            shared: self.shared.clone(),
            id: self.id.clone(),
            listen: self.listen.clone(),
        });
        let mut tasks = Vec::new();
        for l in &self.listen {
            let addr: SocketAddr = match l.parse() {
                Ok(a) => a,
                Err(_) => continue,
            };
            match bind_udp(addr) {
                Ok(sock) => {
                    tasks.push(tokio::spawn(
                        me.clone().serve(Arc::new(sock), shutdown.clone()),
                    ));
                }
                Err(e) => warn!("stream {}: cannot listen on udp {l}: {e}", self.id),
            }
        }
        for t in tasks {
            let _ = t.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(yaml: &str) -> Result<HashMap<String, Arc<Plan>>, String> {
        let c: Vec<StreamConfig> = crate::config::yaml(yaml).map_err(|e| e.to_string())?;
        build_all(&c)
    }

    #[test]
    fn plans_are_checked() {
        let p = cfg(
            "- { id: ssh, listen: ['0.0.0.0:2222'], upstream: 10.0.0.5:22 }\n\
             - { id: dns, listen: ['0.0.0.0:53'], upstream: [a.internal:53, b.internal:53], protocol: both, allow: [10.0.0.0/8] }",
        )
        .unwrap();
        let dns = &p["dns"];
        assert_eq!(dns.udp_idle, Duration::from_secs(30));
        assert_eq!(p["ssh"].tcp_idle, Duration::from_secs(600));
        assert!(dns.allows("10.1.2.3".parse().unwrap()));
        assert!(!dns.allows("192.0.2.1".parse().unwrap()));
        let firsts: Vec<_> = (0..4)
            .map(|_| dns.order().next().unwrap().to_string())
            .collect();
        assert_eq!(
            firsts,
            [
                "a.internal:53",
                "b.internal:53",
                "a.internal:53",
                "b.internal:53"
            ]
        );
        assert_eq!(dns.order().collect::<Vec<_>>().len(), 2);
        for bad in [
            "- { id: a, listen: [], upstream: x:1 }",
            "- { id: a, listen: ['x:1'], upstream: x:1 }",
            "- { id: a, listen: ['0.0.0.0:1'], upstream: x }",
            "- { id: a, listen: ['0.0.0.0:1'], upstream: 'x:0' }",
            "- { id: a, listen: ['0.0.0.0:1'], upstream: x:1, allow: [nonsense] }",
            "- { id: a, listen: ['0.0.0.0:1'], upstream: x:1, protocol: udp, proxy_protocol: true }",
            "- { id: a, listen: ['0.0.0.0:1'], upstream: x:1 }\n- { id: a, listen: ['0.0.0.0:2'], upstream: x:1 }",
            "- { id: a, listen: ['0.0.0.0:1'], upstream: x:1 }\n- { id: b, listen: ['0.0.0.0:1'], upstream: x:1, protocol: both }",
            "- { id: 'a b', listen: ['0.0.0.0:1'], upstream: x:1 }",
        ] {
            assert!(cfg(bad).is_err(), "{bad}");
        }
        // The same port for TCP on one stream and UDP on another is fine.
        cfg("- { id: a, listen: ['0.0.0.0:1'], upstream: x:1 }\n- { id: b, listen: ['0.0.0.0:1'], upstream: x:1, protocol: udp }")
            .unwrap();
    }

    #[test]
    fn proxy_protocol_lines() {
        let c: SocketAddr = "203.0.113.7:51000".parse().unwrap();
        let l: SocketAddr = "192.0.2.1:2222".parse().unwrap();
        assert_eq!(
            proxy_line(c, l),
            "PROXY TCP4 203.0.113.7 192.0.2.1 51000 2222\r\n"
        );
        let mapped: SocketAddr = "[::ffff:203.0.113.7]:51000".parse().unwrap();
        assert_eq!(
            proxy_line(mapped, l),
            "PROXY TCP4 203.0.113.7 192.0.2.1 51000 2222\r\n"
        );
        let c6: SocketAddr = "[2001:db8::1]:51000".parse().unwrap();
        assert_eq!(
            proxy_line(c6, l),
            "PROXY TCP6 2001:db8::1 ::ffff:192.0.2.1 51000 2222\r\n"
        );
    }
}
