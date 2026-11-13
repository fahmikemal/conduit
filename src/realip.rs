//! Client address resolution behind trusted proxies, following nginx's realip module.

use std::net::IpAddr;

use http::HeaderName;
use http::HeaderValue;

/// Cloudflare's published ranges (https://www.cloudflare.com/ips/).
pub const CLOUDFLARE: &[&str] = &[
    "173.245.48.0/20",
    "103.21.244.0/22",
    "103.22.200.0/22",
    "103.31.4.0/22",
    "141.101.64.0/18",
    "108.162.192.0/18",
    "190.93.240.0/20",
    "188.114.96.0/20",
    "197.234.240.0/22",
    "198.41.128.0/17",
    "162.158.0.0/15",
    "104.16.0.0/13",
    "104.24.0.0/14",
    "172.64.0.0/13",
    "131.0.72.0/22",
    "2400:cb00::/32",
    "2606:4700::/32",
    "2803:f800::/32",
    "2405:b500::/32",
    "2405:8100::/32",
    "2a06:98c0::/29",
    "2c0f:f248::/32",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cidr {
    net: IpAddr,
    prefix: u8,
}

impl Cidr {
    pub fn parse(s: &str) -> Result<Cidr, String> {
        let s = s.trim();
        let (addr, prefix) = match s.split_once('/') {
            Some((a, p)) => (a, Some(p)),
            None => (s, None),
        };
        let net: IpAddr = addr
            .parse()
            .map_err(|_| format!("invalid address in {s:?}"))?;
        let max = if net.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(p) => p
                .parse::<u8>()
                .ok()
                .filter(|p| *p <= max)
                .ok_or_else(|| format!("invalid prefix in {s:?}"))?,
            None => max,
        };
        Ok(Cidr { net, prefix })
    }

    /// The prefix length (0: every address).
    pub fn prefix(&self) -> u8 {
        self.prefix
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        match (self.net, canonical(ip)) {
            (IpAddr::V4(n), IpAddr::V4(a)) => {
                let mask = u32::MAX
                    .checked_shl(32 - u32::from(self.prefix))
                    .unwrap_or(0);
                u32::from(n) & mask == u32::from(a) & mask
            }
            (IpAddr::V6(n), IpAddr::V6(a)) => {
                let mask = u128::MAX
                    .checked_shl(128 - u32::from(self.prefix))
                    .unwrap_or(0);
                u128::from(n) & mask == u128::from(a) & mask
            }
            _ => false,
        }
    }
}

/// IPv4-mapped IPv6 (`::ffff:1.2.3.4`, as seen on dual-stack sockets) compares as IPv4.
pub(crate) fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        v4 => v4,
    }
}

/// Whether a trusted list names `cloudflare`. Those ranges carry every Cloudflare account's
/// requests, and a Worker of any account sets `CF-Connecting-IP`, `X-Real-IP` and
/// `X-Forwarded-For` to what it likes on requests to an origin outside Cloudflare, so a
/// Cloudflare address alone does not show that a request came through the operator's zone
/// (<https://developers.cloudflare.com/fundamentals/reference/http-headers/>).
pub fn trusts_cloudflare(list: &[String]) -> bool {
    list.iter().any(|t| t.eq_ignore_ascii_case("cloudflare"))
}

/// CIDRs and bare addresses, with `cloudflare` for Cloudflare's published ranges.
pub fn parse_list(list: &[String]) -> Result<Vec<Cidr>, String> {
    let mut cidrs = Vec::new();
    for t in list {
        if t.eq_ignore_ascii_case("cloudflare") {
            for c in CLOUDFLARE {
                cidrs.push(Cidr::parse(c)?);
            }
        } else {
            cidrs.push(Cidr::parse(t)?);
        }
    }
    Ok(cidrs)
}

#[derive(Clone, Debug)]
pub struct RealIp {
    pub header: HeaderName,
    trusted: Vec<Cidr>,
    recursive: bool,
    /// The list named `cloudflare`.
    cloudflare: bool,
}

impl RealIp {
    pub fn new(header: &str, trusted: &[String], recursive: bool) -> Result<RealIp, String> {
        let header = HeaderName::try_from(header)
            .map_err(|_| format!("invalid real_ip header {header:?}"))?;
        Ok(RealIp {
            header,
            trusted: parse_list(trusted)?,
            recursive,
            cloudflare: trusts_cloudflare(trusted),
        })
    }

    /// A site's own settings: each one given replaces this one's, the others are kept.
    pub fn with(
        &self,
        header: Option<&str>,
        trusted: Option<&[String]>,
        recursive: Option<bool>,
    ) -> Result<RealIp, String> {
        let mut r = self.clone();
        if let Some(h) = header {
            r.header =
                HeaderName::try_from(h).map_err(|_| format!("invalid real_ip header {h:?}"))?;
        }
        if let Some(t) = trusted {
            r.trusted = parse_list(t)?;
            r.cloudflare = trusts_cloudflare(t);
        }
        if let Some(rec) = recursive {
            r.recursive = rec;
        }
        Ok(r)
    }

    /// Believes no proxy: the connection's address is always the client.
    pub fn none(&self) -> RealIp {
        RealIp {
            trusted: Vec::new(),
            cloudflare: false,
            ..self.clone()
        }
    }

    pub fn is_trusted(&self, ip: IpAddr) -> bool {
        self.trusted.iter().any(|c| c.contains(ip))
    }

    /// The trusted ranges, as parsed.
    pub fn trusted(&self) -> &[Cidr] {
        &self.trusted
    }

    /// Whether the trusted list names `cloudflare` (see [`trusts_cloudflare`]).
    pub fn trusts_cloudflare(&self) -> bool {
        self.cloudflare
    }

    /// The client address and whether the connecting peer is a trusted proxy. `values` are
    /// every field line of the header in order (`HeaderMap::get_all`): HTTP combines repeated
    /// lines into one list, and a proxy that adds its own line after one the client sent
    /// must not leave the client's line to be read as the proxy's.
    pub fn resolve<'a>(
        &self,
        peer: IpAddr,
        values: impl IntoIterator<Item = &'a HeaderValue>,
    ) -> (IpAddr, bool) {
        let r = self.resolve_detail(peer, values);
        (r.addr, r.trusted_peer)
    }

    /// [`resolve`](Self::resolve), and where the address came from.
    ///
    /// Entries are read as bytes, as nginx does: one the client wrote that is not text (or
    /// not an address) only stops the walk when it is reached, so it cannot hide the entries
    /// trusted proxies appended to its right.
    pub fn resolve_detail<'a>(
        &self,
        peer: IpAddr,
        values: impl IntoIterator<Item = &'a HeaderValue>,
    ) -> Resolved {
        let peer = canonical(peer);
        if !self.is_trusted(peer) {
            return Resolved {
                addr: peer,
                trusted_peer: false,
                header: HeaderUse::Absent,
            };
        }
        let mut entries: Vec<&[u8]> = Vec::new();
        let mut present = false;
        for v in values {
            present = true;
            entries.extend(
                v.as_bytes()
                    .split(|&b| b == b',')
                    .map(<[u8]>::trim_ascii)
                    .filter(|e| !e.is_empty()),
            );
        }
        let parse = |e: &[u8]| {
            std::str::from_utf8(e)
                .ok()
                .and_then(|s| s.parse::<IpAddr>().ok())
                .map(canonical)
        };
        let unusable = Resolved {
            addr: peer,
            trusted_peer: true,
            header: if present {
                HeaderUse::Unusable
            } else {
                HeaderUse::Absent
            },
        };
        let mut from_right = entries.into_iter().rev();
        let Some(first) = from_right.next().and_then(parse) else {
            return unusable;
        };
        let mut chosen = first;
        if self.recursive {
            while self.is_trusted(chosen) {
                match from_right.next().and_then(parse) {
                    Some(ip) => chosen = ip,
                    None => break,
                }
            }
        }
        Resolved {
            addr: chosen,
            trusted_peer: true,
            header: HeaderUse::Used,
        }
    }
}

/// A resolved client address ([`RealIp::resolve_detail`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub addr: IpAddr,
    /// The connection came from a trusted proxy.
    pub trusted_peer: bool,
    pub header: HeaderUse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeaderUse {
    /// Not sent (or not read: the peer is not trusted); the address is the peer's.
    Absent,
    /// Sent by a trusted peer, but its last entry is not an address; the address is the
    /// peer's, and the client's is unknown.
    Unusable,
    /// The address comes from the header.
    Used,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn cidr_contains() {
        let c = Cidr::parse("10.0.0.0/8").unwrap();
        assert!(c.contains(ip("10.20.30.140")));
        assert!(!c.contains(ip("11.0.0.1")));
        assert!(c.contains(ip("::ffff:10.1.2.3")));
        let all = Cidr::parse("0.0.0.0/0").unwrap();
        assert!(all.contains(ip("8.8.8.8")));
        let v6 = Cidr::parse("2606:4700::/32").unwrap();
        assert!(v6.contains(ip("2606:4700:10::1")));
        assert!(!v6.contains(ip("2606:4701::1")));
        assert!(Cidr::parse("10.0.0.0/33").is_err());
    }

    #[test]
    fn untrusted_peer_header_ignored() {
        let r = RealIp::new("CF-Connecting-IP", &["cloudflare".into()], true).unwrap();
        let spoof = HeaderValue::from_static("1.2.3.4");
        assert_eq!(
            r.resolve(ip("203.0.113.9"), Some(&spoof)),
            (ip("203.0.113.9"), false)
        );
    }

    #[test]
    fn trusted_peer_header_used() {
        let r = RealIp::new("CF-Connecting-IP", &["cloudflare".into()], true).unwrap();
        let v = HeaderValue::from_static("114.127.245.14");
        assert_eq!(
            r.resolve(ip("104.22.224.16"), Some(&v)),
            (ip("114.127.245.14"), true)
        );
        assert_eq!(
            r.resolve(ip("104.22.224.16"), None),
            (ip("104.22.224.16"), true)
        );
    }

    #[test]
    fn recursive_skips_trusted_hops() {
        let r = RealIp::new("X-Forwarded-For", &["10.0.0.0/8".into()], true).unwrap();
        let v = HeaderValue::from_static("6.6.6.6, 1.1.1.1, 10.0.0.2");
        assert_eq!(r.resolve(ip("10.0.0.1"), Some(&v)).0, ip("1.1.1.1"));
        let nr = RealIp::new("X-Forwarded-For", &["10.0.0.0/8".into()], false).unwrap();
        assert_eq!(nr.resolve(ip("10.0.0.1"), Some(&v)).0, ip("10.0.0.2"));
        let junk = HeaderValue::from_static("not-an-ip");
        assert_eq!(r.resolve(ip("10.0.0.1"), Some(&junk)).0, ip("10.0.0.1"));
    }

    #[test]
    fn repeated_lines_read_as_one_list() {
        // The client sent its own line; the proxy (10.0.0.1) added another after it.
        let mut h = http::HeaderMap::new();
        h.append("x-forwarded-for", HeaderValue::from_static("127.0.0.1"));
        h.append("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        let r = RealIp::new("X-Forwarded-For", &["10.0.0.0/8".into()], true).unwrap();
        assert_eq!(
            r.resolve(ip("10.0.0.1"), h.get_all("x-forwarded-for")).0,
            ip("203.0.113.7")
        );
        let nr = RealIp::new("X-Forwarded-For", &["10.0.0.0/8".into()], false).unwrap();
        assert_eq!(
            nr.resolve(ip("10.0.0.1"), h.get_all("x-forwarded-for")).0,
            ip("203.0.113.7")
        );
        let none = http::HeaderMap::new();
        assert_eq!(
            r.resolve(ip("10.0.0.1"), none.get_all("x-forwarded-for")),
            (ip("10.0.0.1"), true)
        );
    }

    #[test]
    fn bytes_the_client_wrote_do_not_hide_the_proxys_entry() {
        // nginx's $proxy_add_x_forwarded_for passes the client's bytes on and appends the
        // address it saw; that entry is read whatever the client put before it.
        let r = RealIp::new("X-Forwarded-For", &["127.0.0.1/32".into()], true).unwrap();
        let nr = RealIp::new("X-Forwarded-For", &["127.0.0.1/32".into()], false).unwrap();
        let v = HeaderValue::from_bytes(b"\x80\xff, 203.0.113.7").unwrap();
        assert!(v.to_str().is_err());
        for x in [&r, &nr] {
            let d = x.resolve_detail(ip("127.0.0.1"), Some(&v));
            assert_eq!(
                d,
                Resolved {
                    addr: ip("203.0.113.7"),
                    trusted_peer: true,
                    header: HeaderUse::Used
                }
            );
        }
        // A line of its own works the same.
        let mut h = http::HeaderMap::new();
        h.append("x-forwarded-for", HeaderValue::from_bytes(b"\x80").unwrap());
        h.append("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
        assert_eq!(
            r.resolve(ip("127.0.0.1"), h.get_all("x-forwarded-for")).0,
            ip("203.0.113.7")
        );
        // Walking left, an unreadable entry stops the walk at the last address read.
        let v = HeaderValue::from_bytes(b"1.1.1.1, \x80, 127.0.0.1").unwrap();
        let d = r.resolve_detail(ip("127.0.0.1"), Some(&v));
        assert_eq!((d.addr, d.header), (ip("127.0.0.1"), HeaderUse::Used));
        // Nothing usable at the right end: the client's address is unknown.
        for bad in [&b"\x80"[..], b"", b" , ", b"not-an-ip", b"1.1.1.1, junk"] {
            let v = HeaderValue::from_bytes(bad).unwrap();
            let d = r.resolve_detail(ip("127.0.0.1"), Some(&v));
            assert_eq!(
                (d.addr, d.header),
                (ip("127.0.0.1"), HeaderUse::Unusable),
                "{bad:?}"
            );
        }
        let none = http::HeaderMap::new();
        let d = r.resolve_detail(ip("127.0.0.1"), none.get_all("x-forwarded-for"));
        assert_eq!((d.addr, d.header), (ip("127.0.0.1"), HeaderUse::Absent));
        // An untrusted peer's header is never read.
        let d = r.resolve_detail(ip("203.0.113.9"), Some(&v));
        assert_eq!(
            d,
            Resolved {
                addr: ip("203.0.113.9"),
                trusted_peer: false,
                header: HeaderUse::Absent
            }
        );
    }
}
