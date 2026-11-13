//! What happens to a connection before its first HTTP or TLS byte: the PROXY protocol header
//! a load balancer sends (`listen.proxy_protocol`), and dropping clients CrowdSec has banned
//! (`crowdsec.drop_connections`).
//!
//! PROXY protocol (HAProxy's specification, versions 1 and 2) carries the client's address
//! from a layer-4 load balancer (AWS NLB, HAProxy in TCP mode, nginx `stream`, ...). On
//! the listeners that expect it, a connection must come from a `trusted` address and start
//! with a valid header; anything else is closed. The address it names replaces the
//! connection's peer address everywhere after (real_ip, rate limits, CrowdSec, the access log
//! and management), exactly as if the client had connected directly.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::os::unix::io::AsRawFd;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use log::{debug, warn};
use pingora::listeners::PreTlsProcess;
use pingora::protocols::l4::socket::SocketAddr as PeerAddr;
use pingora::protocols::l4::stream::Stream as L4Stream;
use pingora::protocols::{GetSocketDigest, SocketDigest};
use pingora::{Error, ErrorType, Result};
use tokio::io::AsyncReadExt;

use crate::config::ProxyProtocolSection;
use crate::metrics;
use crate::proxy::Shared;
use crate::realip::Cidr;

/// The version 2 signature.
const V2_SIG: [u8; 12] = *b"\r\n\r\n\0\r\nQUIT\n";
/// Version 1 headers are at most 107 bytes, CRLF included.
const V1_MAX: usize = 107;
/// Version 2: the 16-byte fixed part, then up to 65535 bytes of addresses and TLVs.
const V2_FIXED: usize = 16;

/// A parsed header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// The client address; `None` for `LOCAL` (the balancer's own health check), `UNKNOWN`
    /// and families other than TCP over IPv4 or IPv6, where the connection's address stays.
    pub source: Option<SocketAddr>,
    /// Bytes the header took; what follows is the client's.
    pub len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parse {
    /// More bytes are needed.
    Incomplete,
    Done(Header),
    Invalid(&'static str),
}

/// Parse a header at the start of `buf` (version 1 or 2).
pub fn parse(buf: &[u8]) -> Parse {
    let n = buf.len().min(V2_SIG.len());
    if buf[..n] == V2_SIG[..n] {
        return if n < V2_SIG.len() {
            Parse::Incomplete
        } else {
            parse_v2(buf)
        };
    }
    let n = buf.len().min(6);
    if buf[..n] == b"PROXY "[..n] {
        return if n < 6 {
            Parse::Incomplete
        } else {
            parse_v1(buf)
        };
    }
    Parse::Invalid("no PROXY protocol header")
}

fn parse_v1(buf: &[u8]) -> Parse {
    let Some(end) = buf.windows(2).position(|w| w == b"\r\n") else {
        return if buf.len() >= V1_MAX {
            Parse::Invalid("version 1 header longer than 107 bytes")
        } else {
            Parse::Incomplete
        };
    };
    let len = end + 2;
    if len > V1_MAX {
        return Parse::Invalid("version 1 header longer than 107 bytes");
    }
    let Ok(line) = std::str::from_utf8(&buf[6..end]) else {
        return Parse::Invalid("version 1 header is not text");
    };
    let fields: Vec<&str> = line.split(' ').collect();
    let source = match fields.as_slice() {
        // The receiver ignores everything after UNKNOWN.
        ["UNKNOWN", ..] => None,
        [proto @ ("TCP4" | "TCP6"), src, dst, sport, dport] => {
            let v6 = *proto == "TCP6";
            let ip = |s: &str| -> Option<IpAddr> {
                if v6 {
                    s.parse::<Ipv6Addr>().ok().map(IpAddr::V6)
                } else {
                    s.parse::<Ipv4Addr>().ok().map(IpAddr::V4)
                }
            };
            // Decimal, no sign or leading zero (as the specification writes them).
            let port = |s: &str| -> Option<u16> {
                (!s.is_empty()
                    && s.bytes().all(|b| b.is_ascii_digit())
                    && (s == "0" || !s.starts_with('0')))
                .then(|| s.parse().ok())
                .flatten()
            };
            match (ip(src), ip(dst), port(sport), port(dport)) {
                (Some(s), Some(_), Some(p), Some(_)) => Some(SocketAddr::new(s, p)),
                _ => return Parse::Invalid("version 1 header has a bad address or port"),
            }
        }
        _ => return Parse::Invalid("version 1 header is malformed"),
    };
    Parse::Done(Header { source, len })
}

fn parse_v2(buf: &[u8]) -> Parse {
    if buf.len() < V2_FIXED {
        return Parse::Incomplete;
    }
    let ver_cmd = buf[12];
    if ver_cmd >> 4 != 2 {
        return Parse::Invalid("unsupported PROXY protocol version");
    }
    let local = match ver_cmd & 0x0f {
        0 => true,
        1 => false,
        _ => return Parse::Invalid("unknown version 2 command"),
    };
    let fam = buf[13];
    let addr_len = u16::from_be_bytes([buf[14], buf[15]]) as usize;
    let len = V2_FIXED + addr_len;
    if buf.len() < len {
        return Parse::Incomplete;
    }
    let a = &buf[V2_FIXED..len];
    let need = match fam >> 4 {
        0 => 0,
        1 => 12,
        2 => 36,
        3 => 216,
        _ => return Parse::Invalid("unknown version 2 address family"),
    };
    if fam & 0x0f > 2 {
        return Parse::Invalid("unknown version 2 transport");
    }
    if a.len() < need {
        return Parse::Invalid("version 2 addresses are cut short");
    }
    // Only a proxied TCP connection names the client; LOCAL (health checks), UNSPEC, UDP and
    // UNIX keep the connection's own address.
    let source = match (local, fam) {
        (false, 0x11) => {
            let ip = Ipv4Addr::new(a[0], a[1], a[2], a[3]);
            Some(SocketAddr::new(ip.into(), u16::from_be_bytes([a[8], a[9]])))
        }
        (false, 0x21) => {
            let mut o = [0u8; 16];
            o.copy_from_slice(&a[..16]);
            let ip = Ipv6Addr::from(o);
            Some(SocketAddr::new(
                ip.into(),
                u16::from_be_bytes([a[32], a[33]]),
            ))
        }
        _ => None,
    };
    Parse::Done(Header { source, len })
}

/// Read and remove a header from `stream`, within `timeout`. Bytes read past it are put back.
/// `None`: the connection closed before sending anything (a balancer's TCP health check).
pub async fn read_header(stream: &mut L4Stream, timeout: Duration) -> Result<Option<Header>> {
    let read = async {
        let mut buf: Vec<u8> = Vec::with_capacity(256);
        let mut chunk = [0u8; 512];
        loop {
            match parse(&buf) {
                Parse::Done(h) => {
                    stream.rewind(&buf[h.len..]);
                    return Ok(Some(h));
                }
                Parse::Invalid(why) => {
                    return Error::e_explain(ErrorType::InvalidHTTPHeader, why);
                }
                Parse::Incomplete => {}
            }
            // Bounded: a version 1 header is invalid past 107 bytes, a version 2 one ends at
            // the length its fixed part gives, and anything else is invalid at once.
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| Error::because(ErrorType::ReadError, "PROXY header", e))?;
            if n == 0 && buf.is_empty() {
                return Ok(None);
            }
            if n == 0 {
                return Error::e_explain(
                    ErrorType::ConnectionClosed,
                    "closed before the PROXY header",
                );
            }
            buf.extend_from_slice(&chunk[..n]);
        }
    };
    match tokio::time::timeout(timeout, read).await {
        Ok(r) => r,
        Err(_) => Error::e_explain(ErrorType::ReadTimedout, "no PROXY header in time"),
    }
}

/// The listeners that expect PROXY protocol, and from whom.
pub struct ProxyListeners {
    /// Listening addresses; an unspecified IP matches every local address of its family.
    listeners: Vec<SocketAddr>,
    trusted: Vec<Cidr>,
    timeout: Duration,
}

impl ProxyListeners {
    pub fn new(c: &ProxyProtocolSection) -> Result<ProxyListeners, String> {
        let listeners = c
            .listeners
            .iter()
            .map(|l| {
                l.parse::<SocketAddr>()
                    .map_err(|_| format!("listener {l:?} is not ip:port"))
            })
            .collect::<Result<_, _>>()?;
        Ok(ProxyListeners {
            listeners,
            trusted: crate::realip::parse_list(&c.trusted)?,
            timeout: c.timeout.0,
        })
    }

    /// Whether a connection that arrived on `local` must carry a header.
    pub fn expects(&self, local: SocketAddr) -> bool {
        let local = canonical_sa(local);
        // An exact listener wins over a wildcard one of the same family and port.
        self.listeners.iter().any(|l| {
            canonical_sa(*l) == local
                || (l.ip().is_unspecified()
                    && l.port() == local.port()
                    && l.is_ipv4() == local.is_ipv4())
        })
    }

    pub fn trusts(&self, ip: IpAddr) -> bool {
        self.trusted.iter().any(|c| c.contains(ip))
    }
}

fn canonical_sa(a: SocketAddr) -> SocketAddr {
    match a.ip() {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map_or(a, |v4| SocketAddr::new(v4.into(), a.port())),
        IpAddr::V4(_) => a,
    }
}

/// The step every proxy connection passes before TLS or HTTP (Pingora's pre-handshake
/// callback, which conduit's fork also runs on plaintext listeners).
pub struct Arrival {
    pub proxy: Option<ProxyListeners>,
    pub shared: Arc<Shared>,
}

#[async_trait]
impl PreTlsProcess for Arrival {
    async fn process(&self, stream: &mut L4Stream) -> Result<()> {
        let addrs = stream.get_socket_digest().and_then(|d| {
            Some((
                d.peer_addr().and_then(PeerAddr::as_inet).copied()?,
                d.local_addr().and_then(PeerAddr::as_inet).copied()?,
            ))
        });
        let Some((peer, local)) = addrs else {
            // Without the addresses nothing can be checked: with PROXY protocol listeners,
            // refuse rather than let a connection skip the header (not seen on TCP sockets).
            if self.proxy.is_some() {
                return Error::e_explain(ErrorType::ConnectRefused, "connection addresses unknown");
            }
            return Ok(());
        };
        // The address CrowdSec judges: the client the PROXY header names, otherwise the
        // peer, unless the peer is a proxy (a balancer, or one that names the client in a
        // header, judged per request).
        let mut judge = Some(peer.ip());
        if let Some(p) = &self.proxy
            && p.expects(local)
        {
            if !p.trusts(peer.ip()) {
                metrics::CONNECTIONS_REFUSED
                    .with_label_values(&["proxy_protocol_untrusted"])
                    .inc();
                debug!("{peer} -> {local}: not a trusted PROXY protocol sender; closed");
                return Error::e_explain(
                    ErrorType::ConnectRefused,
                    "PROXY protocol from an untrusted address",
                );
            }
            match read_header(stream, p.timeout).await {
                Ok(None) => {
                    debug!("{peer} -> {local}: closed before a PROXY header (a health check?)");
                    return Error::e_explain(ErrorType::ConnectionClosed, "no PROXY header");
                }
                Ok(Some(h)) => {
                    judge = h.source.map(|s| s.ip());
                    if let Some(src) = h.source {
                        let d = SocketDigest::from_raw_fd(stream.as_raw_fd());
                        let _ = d.peer_addr.set(Some(PeerAddr::Inet(src)));
                        stream.set_socket_digest(d);
                    }
                }
                Err(e) => {
                    metrics::CONNECTIONS_REFUSED
                        .with_label_values(&["proxy_protocol_invalid"])
                        .inc();
                    warn!("{peer} -> {local}: PROXY protocol: {e}; closed");
                    return Err(e);
                }
            }
        }
        match judge {
            Some(ip) => crate::crowdsec::drop_banned(&self.shared, ip),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(buf: &[u8]) -> Header {
        match parse(buf) {
            Parse::Done(h) => h,
            other => panic!("{other:?} for {buf:?}"),
        }
    }

    fn v2(cmd: u8, fam: u8, addrs: &[u8], tlv: &[u8]) -> Vec<u8> {
        let mut b = V2_SIG.to_vec();
        b.push(0x20 | cmd);
        b.push(fam);
        b.extend_from_slice(&((addrs.len() + tlv.len()) as u16).to_be_bytes());
        b.extend_from_slice(addrs);
        b.extend_from_slice(tlv);
        b
    }

    #[test]
    fn version_1() {
        let h = done(b"PROXY TCP4 203.0.113.7 10.0.0.5 51234 443\r\nGET / HTTP/1.1\r\n");
        assert_eq!(h.source, Some("203.0.113.7:51234".parse().unwrap()));
        assert_eq!(
            h.len,
            b"PROXY TCP4 203.0.113.7 10.0.0.5 51234 443\r\n".len()
        );
        let h = done(b"PROXY TCP6 2001:db8::7 2001:db8::1 51234 443\r\n");
        assert_eq!(h.source, Some("[2001:db8::7]:51234".parse().unwrap()));
        assert_eq!(done(b"PROXY UNKNOWN\r\n").source, None);
        assert_eq!(
            done(b"PROXY UNKNOWN ffff::1 ffff::2 1 2\r\n").source,
            None,
            "after UNKNOWN the rest is ignored"
        );
        for bad in [
            &b"PROXY TCP4 203.0.113.7 10.0.0.5 51234\r\n"[..],
            b"PROXY TCP4 2001:db8::7 10.0.0.5 1 2\r\n",
            b"PROXY TCP6 203.0.113.7 2001:db8::1 1 2\r\n",
            b"PROXY TCP4 203.0.113.7 10.0.0.5 65536 443\r\n",
            b"PROXY TCP4 203.0.113.7 10.0.0.5 +1 443\r\n",
            b"PROXY TCP4 203.0.113.7 10.0.0.5 0443 443\r\n",
            b"PROXY TCP4  203.0.113.7 10.0.0.5 1 443\r\n",
            b"PROXY UDP4 203.0.113.7 10.0.0.5 1 443\r\n",
            b"PROXY TCP4 203.0.113.7 10.0.0.5 1 443\n",
        ] {
            let r = parse(bad);
            assert!(
                matches!(r, Parse::Invalid(_) | Parse::Incomplete),
                "{:?}: {r:?}",
                String::from_utf8_lossy(bad)
            );
            if bad.ends_with(b"\r\n") {
                assert!(matches!(r, Parse::Invalid(_)), "{bad:?}");
            }
        }
        // Too long without CRLF, and incomplete prefixes.
        let long = [b"PROXY TCP4 ".as_slice(), &[b'1'; 120]].concat();
        assert!(matches!(parse(&long), Parse::Invalid(_)));
        assert_eq!(parse(b"PRO"), Parse::Incomplete);
        assert_eq!(parse(b"PROXY TCP4 1.2.3.4"), Parse::Incomplete);
        assert_eq!(parse(b""), Parse::Incomplete);
    }

    #[test]
    fn version_2() {
        let v4 = [203, 0, 113, 7, 10, 0, 0, 5, 0xc8, 0x22, 0x01, 0xbb];
        // A TLV after the addresses (AWS sends the VPC endpoint id this way) is skipped.
        let b = v2(1, 0x11, &v4, &[0xea, 0x00, 0x03, b'a', b'b', b'c']);
        let mut with_data = b.clone();
        with_data.extend_from_slice(b"\x16\x03\x01");
        let h = done(&with_data);
        assert_eq!(h.source, Some("203.0.113.7:51234".parse().unwrap()));
        assert_eq!(h.len, b.len());
        let mut v6 = Vec::new();
        v6.extend_from_slice(&"2001:db8::7".parse::<Ipv6Addr>().unwrap().octets());
        v6.extend_from_slice(&"2001:db8::1".parse::<Ipv6Addr>().unwrap().octets());
        v6.extend_from_slice(&[0xc8, 0x22, 0x01, 0xbb]);
        assert_eq!(
            done(&v2(1, 0x21, &v6, &[])).source,
            Some("[2001:db8::7]:51234".parse().unwrap())
        );
        // LOCAL (a health check), UNSPEC and UDP keep the connection's address.
        assert_eq!(done(&v2(0, 0x11, &v4, &[])).source, None);
        assert_eq!(done(&v2(0, 0x00, &[], &[])).source, None);
        assert_eq!(done(&v2(1, 0x00, &[], &[])).source, None);
        assert_eq!(done(&v2(1, 0x12, &v4, &[])).source, None);
        // Malformed.
        assert!(matches!(parse(&v2(2, 0x11, &v4, &[])), Parse::Invalid(_)));
        assert!(matches!(parse(&v2(1, 0x41, &v4, &[])), Parse::Invalid(_)));
        assert!(matches!(parse(&v2(1, 0x13, &v4, &[])), Parse::Invalid(_)));
        assert!(matches!(parse(&v2(1, 0x21, &v4, &[])), Parse::Invalid(_)));
        let mut wrong_version = v2(1, 0x11, &v4, &[]);
        wrong_version[12] = 0x11;
        assert!(matches!(parse(&wrong_version), Parse::Invalid(_)));
        // Incomplete at every cut.
        for cut in 0..b.len() {
            assert_eq!(parse(&b[..cut]), Parse::Incomplete, "cut at {cut}");
        }
        assert!(matches!(parse(b"GET / HTTP/1.1\r\n"), Parse::Invalid(_)));
        assert!(matches!(parse(b"\x16\x03\x01\x02\x00"), Parse::Invalid(_)));
    }

    #[test]
    fn listeners_match_wildcards_and_families() {
        let p = ProxyListeners::new(&ProxyProtocolSection {
            listeners: vec!["0.0.0.0:443".into(), "[::1]:8443".into()],
            trusted: vec!["10.0.0.0/8".into()],
            timeout: crate::units::Dur(Duration::from_secs(5)),
        })
        .unwrap();
        let a = |s: &str| s.parse::<SocketAddr>().unwrap();
        assert!(p.expects(a("10.0.0.5:443")));
        assert!(p.expects(a("[::ffff:10.0.0.5]:443")));
        assert!(!p.expects(a("10.0.0.5:80")));
        assert!(!p.expects(a("[2001:db8::1]:443")), "0.0.0.0 is IPv4 only");
        assert!(p.expects(a("[::1]:8443")));
        assert!(!p.expects(a("[::2]:8443")));
        assert!(p.trusts("10.1.2.3".parse().unwrap()));
        assert!(!p.trusts("203.0.113.7".parse().unwrap()));
        assert!(
            ProxyListeners::new(&ProxyProtocolSection {
                listeners: vec!["edge:443".into()],
                trusted: vec![],
                timeout: crate::units::Dur(Duration::from_secs(5)),
            })
            .is_err()
        );
    }
}
