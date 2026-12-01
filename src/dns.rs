//! How backend host names become addresses: the system resolver (getaddrinfo, with
//! `/etc/hosts`), or a small DNS stub client asking the servers of `resolver:` directly, as
//! nginx's `resolver` does. The stub asks for A (and AAAA) records over UDP, repeats a
//! truncated answer over TCP, follows CNAME records within an answer, and takes the next
//! server when one times out or fails. Names are asked as written: no search domains, so a
//! container name works where the server answers it (Docker's 127.0.0.11, podman's aardvark).
//!
//! Lookups block: they run at configuration load and, for pools with `resolve_interval`, on
//! a blocking thread of the refresh task. `reverse` (PTR, for checking that a search engine
//! is who it says) runs on a blocking thread too.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use crate::config::ResolverSection;

const TYPE_A: u16 = 1;
const TYPE_CNAME: u16 = 5;
const TYPE_PTR: u16 = 12;
const TYPE_SOA: u16 = 6;
const TYPE_TXT: u16 = 16;
const TYPE_AAAA: u16 = 28;
pub(crate) const CLASS_IN: u16 = 1;
/// CNAME links followed within one answer.
const MAX_CNAME: usize = 8;

/// Where backend names are resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolver {
    /// getaddrinfo: `/etc/hosts`, then the system's DNS configuration.
    System,
    /// `resolver:`: these servers, asked in order.
    Servers {
        servers: Vec<SocketAddr>,
        timeout: Duration,
        ipv6: bool,
    },
}

/// Why a name gave no address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LookupError {
    /// The server says the name does not exist (NXDOMAIN), or it has no A/AAAA records.
    NoAddress(String),
    /// No server answered usefully (timeouts, SERVFAIL, refusals, malformed answers).
    Failed(String),
}

impl std::fmt::Display for LookupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LookupError::NoAddress(m) | LookupError::Failed(m) => f.write_str(m),
        }
    }
}

impl Resolver {
    pub fn from_config(cfg: Option<&ResolverSection>) -> Result<Resolver, String> {
        let Some(c) = cfg else {
            return Ok(Resolver::System);
        };
        if c.addresses.is_empty() {
            return Err("resolver: addresses names no server".into());
        }
        let mut servers = Vec::with_capacity(c.addresses.len());
        for a in &c.addresses {
            let addr = a
                .parse::<SocketAddr>()
                .or_else(|_| a.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, 53)))
                .map_err(|_| {
                    format!("resolver: {a:?} must be an IP address, optionally with :port")
                })?;
            if addr.port() == 0 {
                return Err(format!("resolver: {a:?} has port 0"));
            }
            servers.push(addr);
        }
        let timeout = c.timeout.0;
        if timeout < Duration::from_millis(10) || timeout > Duration::from_secs(30) {
            return Err("resolver: timeout must be between 10ms and 30s".into());
        }
        Ok(Resolver::Servers {
            servers,
            timeout,
            ipv6: c.ipv6,
        })
    }

    /// Addresses of `host` (a name; IP literals do not come here), with `port`.
    pub fn lookup(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, LookupError> {
        match self {
            Resolver::System => {
                let addrs: Vec<SocketAddr> = (host, port)
                    .to_socket_addrs()
                    .map_err(|e| LookupError::Failed(e.to_string()))?
                    .collect();
                if addrs.is_empty() {
                    return Err(LookupError::NoAddress("no address".into()));
                }
                Ok(addrs)
            }
            Resolver::Servers {
                servers,
                timeout,
                ipv6,
            } => {
                let name = check_name(host).map_err(LookupError::Failed)?;
                let mut ips = query_all(servers, *timeout, &name, TYPE_A)?;
                if *ipv6 {
                    match query_all(servers, *timeout, &name, TYPE_AAAA) {
                        Ok(v6) => ips.extend(v6),
                        // The A answer already proved the name; a missing or failing AAAA
                        // leaves the IPv4 addresses.
                        Err(e) if ips.is_empty() => return Err(e),
                        Err(_) => {}
                    }
                }
                if ips.is_empty() {
                    return Err(LookupError::NoAddress(format!(
                        "{host} has no {} record",
                        if *ipv6 { "A or AAAA" } else { "A" }
                    )));
                }
                ips.sort();
                ips.dedup();
                Ok(ips
                    .into_iter()
                    .map(|ip| SocketAddr::new(ip, port))
                    .collect())
            }
        }
    }
}

impl Resolver {
    /// Whether `lookup` asks for AAAA records too (IPv6 addresses can be confirmed).
    pub fn asks_ipv6(&self) -> bool {
        match self {
            Resolver::System => true,
            Resolver::Servers { ipv6, .. } => *ipv6,
        }
    }

    /// The names an address's PTR records give (lowercase, without the trailing dot).
    pub fn reverse(&self, ip: IpAddr) -> Result<Vec<String>, LookupError> {
        let ip = ip.to_canonical();
        match self {
            Resolver::System => system_reverse(ip),
            Resolver::Servers {
                servers, timeout, ..
            } => match query_any(servers, *timeout, &arpa(ip), TYPE_PTR)? {
                Answer::Names(names) if !names.is_empty() => Ok(names),
                _ => Err(LookupError::NoAddress(format!("{ip} has no PTR record"))),
            },
        }
    }
}

/// The reverse-lookup name of an address: `4.3.2.1.in-addr.arpa`, or the nibbles of an IPv6
/// address under `ip6.arpa`.
fn arpa(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            format!("{}.{}.{}.{}.in-addr.arpa", o[3], o[2], o[1], o[0])
        }
        IpAddr::V6(v6) => {
            let mut s = String::with_capacity(72);
            for b in v6.octets().iter().rev() {
                s.push(char::from_digit(u32::from(b & 0xf), 16).expect("nibble"));
                s.push('.');
                s.push(char::from_digit(u32::from(b >> 4), 16).expect("nibble"));
                s.push('.');
            }
            s.push_str("ip6.arpa");
            s
        }
    }
}

/// getnameinfo(3) with NI_NAMEREQD: the system's own reverse lookup (`/etc/hosts`, then DNS).
fn system_reverse(ip: IpAddr) -> Result<Vec<String>, LookupError> {
    // SAFETY: the sockaddr is fully initialised for its family and `len` is its size; the
    // host buffer outlives the call and getnameinfo writes a NUL-terminated string into it.
    let mut storage: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
    let len = match ip {
        IpAddr::V4(v4) => {
            let sin = libc::sockaddr_in {
                sin_family: libc::AF_INET as libc::sa_family_t,
                sin_port: 0,
                sin_addr: libc::in_addr {
                    s_addr: u32::from_ne_bytes(v4.octets()),
                },
                sin_zero: [0; 8],
            };
            unsafe { std::ptr::write((&mut storage as *mut libc::sockaddr_storage).cast(), sin) };
            std::mem::size_of::<libc::sockaddr_in>()
        }
        IpAddr::V6(v6) => {
            let sin6 = libc::sockaddr_in6 {
                sin6_family: libc::AF_INET6 as libc::sa_family_t,
                sin6_port: 0,
                sin6_flowinfo: 0,
                sin6_addr: libc::in6_addr {
                    s6_addr: v6.octets(),
                },
                sin6_scope_id: 0,
            };
            unsafe { std::ptr::write((&mut storage as *mut libc::sockaddr_storage).cast(), sin6) };
            std::mem::size_of::<libc::sockaddr_in6>()
        }
    };
    let mut host = [0 as libc::c_char; 1025];
    let rc = unsafe {
        libc::getnameinfo(
            (&storage as *const libc::sockaddr_storage).cast(),
            len as libc::socklen_t,
            host.as_mut_ptr(),
            host.len() as libc::socklen_t,
            std::ptr::null_mut(),
            0,
            libc::NI_NAMEREQD,
        )
    };
    if rc != 0 {
        let why = unsafe { std::ffi::CStr::from_ptr(libc::gai_strerror(rc)) }
            .to_string_lossy()
            .into_owned();
        return Err(if rc == libc::EAI_NONAME {
            LookupError::NoAddress(format!("{ip}: {why}"))
        } else {
            LookupError::Failed(format!("{ip}: {why}"))
        });
    }
    let name = unsafe { std::ffi::CStr::from_ptr(host.as_ptr()) }
        .to_string_lossy()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    Ok(vec![name])
}

/// The name in lowercase without a trailing dot, checked against DNS's limits.
fn check_name(host: &str) -> Result<String, String> {
    let name = host.trim_end_matches('.').to_ascii_lowercase();
    if name.is_empty() || name.len() > 253 {
        return Err(format!("{host:?} is not a valid host name"));
    }
    for label in name.split('.') {
        if label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(format!("{host:?} is not a valid host name"));
        }
    }
    Ok(name)
}

/// What one server said about one question.
enum Answer {
    /// NOERROR (possibly without addresses) or NXDOMAIN: definitive.
    Addresses(Vec<IpAddr>),
    /// NOERROR to a PTR question: the names (possibly none); to a TXT question, the texts.
    Names(Vec<String>),
    NxDomain,
    /// Try the next server.
    Retry(String),
}

fn query_all(
    servers: &[SocketAddr],
    timeout: Duration,
    name: &str,
    qtype: u16,
) -> Result<Vec<IpAddr>, LookupError> {
    match query_any(servers, timeout, name, qtype)? {
        Answer::Addresses(ips) => Ok(ips),
        _ => Ok(Vec::new()),
    }
}

/// Ask each server in turn until one gives a definitive answer (records or NXDOMAIN).
fn query_any(
    servers: &[SocketAddr],
    timeout: Duration,
    name: &str,
    qtype: u16,
) -> Result<Answer, LookupError> {
    let mut why = Vec::new();
    for server in servers {
        match query(*server, timeout, name, qtype) {
            a @ (Answer::Addresses(_) | Answer::Names(_)) => return Ok(a),
            Answer::NxDomain => {
                return Err(LookupError::NoAddress(format!(
                    "{name} does not exist (NXDOMAIN)"
                )));
            }
            Answer::Retry(e) => why.push(format!("{server}: {e}")),
        }
    }
    Err(LookupError::Failed(why.join("; ")))
}

fn query(server: SocketAddr, timeout: Duration, name: &str, qtype: u16) -> Answer {
    let mut id = [0u8; 2];
    if openssl::rand::rand_bytes(&mut id).is_err() {
        return Answer::Retry("no random query id".into());
    }
    let id = u16::from_be_bytes(id);
    let q = build_query(id, name, qtype);
    let reply = match udp(server, timeout, &q, id) {
        Ok(r) => r,
        Err(e) => return Answer::Retry(e),
    };
    match parse(&reply, id, name, qtype) {
        Ok(Parsed::Truncated) => match tcp(server, timeout, &q) {
            Ok(r) => match parse(&r, id, name, qtype) {
                Ok(Parsed::Done(a)) => a,
                Ok(Parsed::Truncated) => Answer::Retry("truncated over TCP".into()),
                Err(e) => Answer::Retry(e),
            },
            Err(e) => Answer::Retry(format!("TCP: {e}")),
        },
        Ok(Parsed::Done(a)) => a,
        Err(e) => Answer::Retry(e),
    }
}

fn udp(server: SocketAddr, timeout: Duration, q: &[u8], id: u16) -> Result<Vec<u8>, String> {
    let local: SocketAddr = if server.is_ipv4() {
        (Ipv4Addr::UNSPECIFIED, 0).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let sock = UdpSocket::bind(local).map_err(|e| e.to_string())?;
    // Connected: datagrams from other addresses are not delivered.
    sock.connect(server).map_err(|e| e.to_string())?;
    sock.send(q).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + timeout;
    let mut buf = vec![0u8; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err("timed out".into());
        }
        sock.set_read_timeout(Some(left))
            .map_err(|e| e.to_string())?;
        match sock.recv(&mut buf) {
            // A reply to another query (or a forgery) is ignored, not taken as the answer.
            Ok(n) if n >= 2 && u16::from_be_bytes([buf[0], buf[1]]) == id => {
                buf.truncate(n);
                return Ok(buf);
            }
            Ok(_) => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                return Err("timed out".into());
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

pub(crate) fn tcp(server: SocketAddr, timeout: Duration, q: &[u8]) -> Result<Vec<u8>, String> {
    let mut s = TcpStream::connect_timeout(&server, timeout).map_err(|e| e.to_string())?;
    s.set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    s.set_write_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    let mut msg = Vec::with_capacity(q.len() + 2);
    msg.extend_from_slice(&(q.len() as u16).to_be_bytes());
    msg.extend_from_slice(q);
    s.write_all(&msg).map_err(|e| e.to_string())?;
    let mut len = [0u8; 2];
    s.read_exact(&mut len).map_err(|e| e.to_string())?;
    let mut reply = vec![0u8; u16::from_be_bytes(len) as usize];
    s.read_exact(&mut reply).map_err(|e| e.to_string())?;
    Ok(reply)
}

fn build_query(id: u16, name: &str, qtype: u16) -> Vec<u8> {
    let mut q = Vec::with_capacity(name.len() + 18);
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00]); // RD
    q.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 0]); // QDCOUNT 1
    for label in name.split('.') {
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&qtype.to_be_bytes());
    q.extend_from_slice(&CLASS_IN.to_be_bytes());
    q
}

enum Parsed {
    Done(Answer),
    Truncated,
}

/// Read a (possibly compressed) name at `at`; returns it and the offset after it.
pub(crate) fn read_name(msg: &[u8], mut at: usize) -> Result<(String, usize), String> {
    let mut name = String::new();
    let mut end = None;
    let mut jumps = 0;
    loop {
        let len = *msg.get(at).ok_or("name runs past the message")? as usize;
        match len {
            0 => {
                return Ok((name, end.unwrap_or(at + 1)));
            }
            l if l & 0xc0 == 0xc0 => {
                let lo = *msg
                    .get(at + 1)
                    .ok_or("name pointer runs past the message")? as usize;
                end.get_or_insert(at + 2);
                jumps += 1;
                if jumps > 32 {
                    return Err("name pointer loop".into());
                }
                at = ((l & 0x3f) << 8) | lo;
            }
            l if l & 0xc0 == 0 => {
                let label = msg
                    .get(at + 1..at + 1 + l)
                    .ok_or("label runs past the message")?;
                if !name.is_empty() {
                    name.push('.');
                }
                name.push_str(&String::from_utf8_lossy(label).to_ascii_lowercase());
                if name.len() > 255 {
                    return Err("name too long".into());
                }
                at += 1 + l;
            }
            _ => return Err("unknown label type".into()),
        }
    }
}

/// A TXT record's character strings, joined (RFC 7208 §3.3 reads a long value that way).
fn txt_strings(rdata: &[u8]) -> Result<String, String> {
    let mut out = Vec::with_capacity(rdata.len());
    let mut at = 0;
    while at < rdata.len() {
        let len = rdata[at] as usize;
        let s = rdata
            .get(at + 1..at + 1 + len)
            .ok_or("TXT string runs past the record")?;
        out.extend_from_slice(s);
        at += 1 + len;
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// The TXT records of `name` as one server answers them (NXDOMAIN: none). For checking that
/// an ACME DNS-01 answer has reached a zone's own servers, so each server is asked alone.
pub fn txt_at(server: SocketAddr, timeout: Duration, name: &str) -> Result<Vec<String>, String> {
    let name = check_name(name)?;
    match query(server, timeout, &name, TYPE_TXT) {
        Answer::Names(texts) => Ok(texts),
        Answer::Addresses(_) | Answer::NxDomain => Ok(Vec::new()),
        Answer::Retry(e) => Err(e),
    }
}

/// Whether `server` holds a zone whose apex is `name`: an SOA record for the name itself in
/// the answer (below an apex the SOA comes in the authority section, which is not read).
pub fn is_zone_at(server: SocketAddr, timeout: Duration, name: &str) -> Result<bool, String> {
    let name = check_name(name)?;
    match query(server, timeout, &name, TYPE_SOA) {
        Answer::Names(owners) => Ok(!owners.is_empty()),
        Answer::Addresses(_) | Answer::NxDomain => Ok(false),
        Answer::Retry(e) => Err(e),
    }
}

pub(crate) fn u16_at(msg: &[u8], at: usize) -> Result<u16, String> {
    msg.get(at..at + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(|| "message too short".into())
}

fn parse(msg: &[u8], id: u16, name: &str, qtype: u16) -> Result<Parsed, String> {
    if msg.len() < 12 || u16_at(msg, 0)? != id {
        return Err("not an answer to this query".into());
    }
    let flags = u16_at(msg, 2)?;
    if flags & 0x8000 == 0 || (flags >> 11) & 0xf != 0 {
        return Err("not a standard query response".into());
    }
    if flags & 0x0200 != 0 {
        return Ok(Parsed::Truncated);
    }
    let (qd, an) = (u16_at(msg, 4)?, u16_at(msg, 6)?);
    match flags & 0xf {
        0 => {}
        3 => return Ok(Parsed::Done(Answer::NxDomain)),
        2 => {
            return Ok(Parsed::Done(Answer::Retry(
                "server failure (SERVFAIL)".into(),
            )));
        }
        5 => return Ok(Parsed::Done(Answer::Retry("refused (REFUSED)".into()))),
        r => return Ok(Parsed::Done(Answer::Retry(format!("response code {r}")))),
    }
    let mut at = 12;
    if qd != 1 {
        return Err("the answer does not repeat the question".into());
    }
    let (qname, next) = read_name(msg, at)?;
    if qname != name || u16_at(msg, next)? != qtype || u16_at(msg, next + 2)? != CLASS_IN {
        return Err("the answer is about another question".into());
    }
    at = next + 4;
    let mut cnames: Vec<(String, String)> = Vec::new();
    let mut found: Vec<(String, IpAddr)> = Vec::new();
    let mut ptrs: Vec<(String, String)> = Vec::new();
    for _ in 0..an {
        let (owner, next) = read_name(msg, at)?;
        let (rtype, class) = (u16_at(msg, next)?, u16_at(msg, next + 2)?);
        let rdlen = u16_at(msg, next + 8)? as usize;
        let rdata_at = next + 10;
        let rdata = msg
            .get(rdata_at..rdata_at + rdlen)
            .ok_or("record runs past the message")?;
        if class == CLASS_IN {
            match (rtype, rdata.len()) {
                (TYPE_A, 4) if qtype == TYPE_A => found.push((
                    owner,
                    IpAddr::V4(Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3])),
                )),
                (TYPE_AAAA, 16) if qtype == TYPE_AAAA => {
                    let b: [u8; 16] = rdata.try_into().expect("16 bytes");
                    found.push((owner, IpAddr::V6(Ipv6Addr::from(b))));
                }
                (TYPE_CNAME, _) => cnames.push((owner, read_name(msg, rdata_at)?.0)),
                (TYPE_PTR, _) if qtype == TYPE_PTR => {
                    ptrs.push((owner, read_name(msg, rdata_at)?.0));
                }
                (TYPE_TXT, _) if qtype == TYPE_TXT => ptrs.push((owner, txt_strings(rdata)?)),
                (TYPE_SOA, _) if qtype == TYPE_SOA => ptrs.push((owner.clone(), owner)),
                _ => {}
            }
        }
        at = rdata_at + rdlen;
    }
    // Only records of the asked name, or of the names its CNAME chain leads to.
    let mut names = vec![name.to_string()];
    for _ in 0..MAX_CNAME {
        let last = names.last().expect("not empty").clone();
        match cnames.iter().find(|(o, _)| *o == last) {
            Some((_, target)) if !names.contains(target) => names.push(target.clone()),
            _ => break,
        }
    }
    if qtype == TYPE_PTR || qtype == TYPE_TXT || qtype == TYPE_SOA {
        let mut out: Vec<String> = ptrs
            .into_iter()
            .filter(|(o, _)| names.contains(o))
            .map(|(_, n)| n)
            .collect();
        out.dedup();
        return Ok(Parsed::Done(Answer::Names(out)));
    }
    let ips = found
        .into_iter()
        .filter(|(o, _)| names.contains(o))
        .map(|(_, ip)| ip)
        .collect();
    Ok(Parsed::Done(Answer::Addresses(ips)))
}

/// A DNS server for tests: answers A/AAAA from what `answers` returns for a name.
#[cfg(test)]
pub(crate) mod testserver {
    use super::*;

    pub(crate) enum Reply {
        Ips(Vec<IpAddr>),
        /// PTR names, for reverse questions.
        Names(Vec<String>),
        /// TXT records, one string each.
        Texts(Vec<String>),
        NxDomain,
        ServFail,
        /// Say nothing.
        Silent,
    }

    pub(crate) fn encode(query: &[u8], reply: &Reply) -> Option<Vec<u8>> {
        if query.len() < 12 {
            return None;
        }
        let (qname, next) = read_name(query, 12).ok()?;
        let qtype = u16_at(query, next).ok()?;
        let rcode = match reply {
            Reply::Silent => return None,
            Reply::NxDomain => 3,
            Reply::ServFail => 2,
            Reply::Ips(_) | Reply::Names(_) | Reply::Texts(_) => 0,
        };
        if let Reply::Texts(texts) = reply {
            let texts: Vec<&String> = if qtype == TYPE_TXT {
                texts.iter().collect()
            } else {
                Vec::new()
            };
            let mut m = Vec::new();
            m.extend_from_slice(&query[0..2]);
            m.extend_from_slice(&[0x81, 0x80]);
            m.extend_from_slice(&[0, 1]);
            m.extend_from_slice(&(texts.len() as u16).to_be_bytes());
            m.extend_from_slice(&[0, 0, 0, 0]);
            m.extend_from_slice(&query[12..next + 4]);
            for t in texts {
                // Split as a server does past 255 bytes.
                let mut data = Vec::new();
                for chunk in t.as_bytes().chunks(255) {
                    data.push(chunk.len() as u8);
                    data.extend_from_slice(chunk);
                }
                m.extend_from_slice(&[0xc0, 12]);
                m.extend_from_slice(&TYPE_TXT.to_be_bytes());
                m.extend_from_slice(&CLASS_IN.to_be_bytes());
                m.extend_from_slice(&5u32.to_be_bytes());
                m.extend_from_slice(&(data.len() as u16).to_be_bytes());
                m.extend_from_slice(&data);
            }
            return Some(m);
        }
        if let Reply::Names(names) = reply {
            let names: Vec<&String> = if qtype == TYPE_PTR {
                names.iter().collect()
            } else {
                Vec::new()
            };
            let mut m = Vec::new();
            m.extend_from_slice(&query[0..2]);
            m.extend_from_slice(&[0x81, 0x80]);
            m.extend_from_slice(&[0, 1]);
            m.extend_from_slice(&(names.len() as u16).to_be_bytes());
            m.extend_from_slice(&[0, 0, 0, 0]);
            m.extend_from_slice(&query[12..next + 4]);
            for n in names {
                let mut data = Vec::new();
                for label in n.split('.') {
                    data.push(label.len() as u8);
                    data.extend_from_slice(label.as_bytes());
                }
                data.push(0);
                m.extend_from_slice(&[0xc0, 12]);
                m.extend_from_slice(&TYPE_PTR.to_be_bytes());
                m.extend_from_slice(&CLASS_IN.to_be_bytes());
                m.extend_from_slice(&5u32.to_be_bytes());
                m.extend_from_slice(&(data.len() as u16).to_be_bytes());
                m.extend_from_slice(&data);
            }
            return Some(m);
        }
        let records: Vec<&IpAddr> = match reply {
            Reply::Ips(ips) => ips
                .iter()
                .filter(|ip| (qtype == TYPE_A) == ip.is_ipv4())
                .collect(),
            _ => Vec::new(),
        };
        let mut m = Vec::new();
        m.extend_from_slice(&query[0..2]);
        m.extend_from_slice(&[0x81, 0x80 | rcode]);
        m.extend_from_slice(&[0, 1]);
        m.extend_from_slice(&(records.len() as u16).to_be_bytes());
        m.extend_from_slice(&[0, 0, 0, 0]);
        m.extend_from_slice(&query[12..next + 4]);
        let _ = qname;
        for ip in records {
            m.extend_from_slice(&[0xc0, 12]);
            let (t, data) = match ip {
                IpAddr::V4(v) => (TYPE_A, v.octets().to_vec()),
                IpAddr::V6(v) => (TYPE_AAAA, v.octets().to_vec()),
            };
            m.extend_from_slice(&t.to_be_bytes());
            m.extend_from_slice(&CLASS_IN.to_be_bytes());
            m.extend_from_slice(&5u32.to_be_bytes());
            m.extend_from_slice(&(data.len() as u16).to_be_bytes());
            m.extend_from_slice(&data);
        }
        Some(m)
    }

    /// Serves on 127.0.0.1 until the process ends; `answer` is asked for each query.
    pub(crate) fn spawn(answer: impl Fn(&str) -> Reply + Send + 'static) -> SocketAddr {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let addr = sock.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            while let Ok((n, from)) = sock.recv_from(&mut buf) {
                let q = &buf[..n];
                let Ok((name, _)) = read_name(q, 12) else {
                    continue;
                };
                if let Some(r) = encode(q, &answer(&name)) {
                    let _ = sock.send_to(&r, from);
                }
            }
        });
        addr
    }
}

#[cfg(test)]
mod tests {
    use super::testserver::{Reply, spawn};
    use super::*;
    use std::sync::{Arc, Mutex};

    fn servers(addrs: &[SocketAddr]) -> Resolver {
        Resolver::Servers {
            servers: addrs.to_vec(),
            timeout: Duration::from_millis(300),
            ipv6: true,
        }
    }

    #[test]
    fn configuration() {
        let c = |a: &[&str]| ResolverSection {
            addresses: a.iter().map(|s| s.to_string()).collect(),
            timeout: crate::units::Dur(Duration::from_secs(2)),
            ipv6: true,
        };
        assert_eq!(Resolver::from_config(None).unwrap(), Resolver::System);
        let r =
            Resolver::from_config(Some(&c(&["10.89.0.1", "[::1]:5353", "127.0.0.11:53"]))).unwrap();
        let Resolver::Servers { servers, .. } = r else {
            panic!()
        };
        assert_eq!(
            servers,
            [
                "10.89.0.1:53".parse::<SocketAddr>().unwrap(),
                "[::1]:5353".parse().unwrap(),
                "127.0.0.11:53".parse().unwrap()
            ]
        );
        for bad in [&[][..], &["dns.example"], &["10.0.0.1:0"]] {
            assert!(Resolver::from_config(Some(&c(bad))).is_err(), "{bad:?}");
        }
        assert!(check_name("app_1.dns.podman.").is_ok());
        for bad in ["", "a..b", "a b", &"x".repeat(64)] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn answers_errors_and_the_next_server() {
        let ips = |s: &[&str]| {
            s.iter()
                .map(|i| i.parse().unwrap())
                .collect::<Vec<IpAddr>>()
        };
        let dns = spawn(move |name| match name {
            "app" => Reply::Ips(ips(&["10.89.0.7", "10.89.0.5", "fd00::7"])),
            "v4only" => Reply::Ips(ips(&["10.89.0.9"])),
            "gone" => Reply::NxDomain,
            "broken" => Reply::ServFail,
            _ => Reply::Silent,
        });
        let r = servers(&[dns]);
        let got = r.lookup("App.", 8080).unwrap();
        assert_eq!(
            got,
            ["10.89.0.5:8080", "10.89.0.7:8080", "[fd00::7]:8080"]
                .map(|a| a.parse::<SocketAddr>().unwrap())
        );
        assert_eq!(r.lookup("v4only", 80).unwrap().len(), 1);
        assert!(matches!(
            r.lookup("gone", 80),
            Err(LookupError::NoAddress(_))
        ));
        assert!(matches!(
            r.lookup("broken", 80),
            Err(LookupError::Failed(_))
        ));
        let start = Instant::now();
        assert!(matches!(
            r.lookup("silent", 80),
            Err(LookupError::Failed(_))
        ));
        assert!(start.elapsed() < Duration::from_secs(2));
        // A server that fails or stays silent is passed over for the next one.
        let silent = spawn(|_| Reply::Silent);
        let failing = spawn(|_| Reply::ServFail);
        assert_eq!(
            servers(&[silent, failing, dns])
                .lookup("v4only", 80)
                .unwrap(),
            ["10.89.0.9:80".parse::<SocketAddr>().unwrap()]
        );
        // Without AAAA questions.
        let Resolver::Servers {
            servers: s,
            timeout,
            ..
        } = servers(&[dns])
        else {
            panic!()
        };
        let v4 = Resolver::Servers {
            servers: s,
            timeout,
            ipv6: false,
        };
        assert!(v4.lookup("app", 1).unwrap().iter().all(|a| a.is_ipv4()));
    }

    #[test]
    fn parsing_follows_cnames_and_rejects_strangers() {
        // An answer with a CNAME to a second name, its A record, and an unrelated A record
        // (which must not be taken), all with compressed names.
        let q = build_query(0x1234, "app", TYPE_A);
        let mut m = Vec::new();
        m.extend_from_slice(&[0x12, 0x34, 0x81, 0x80, 0, 1, 0, 3, 0, 0, 0, 0]);
        m.extend_from_slice(&q[12..]);
        // app CNAME real.svc
        m.extend_from_slice(&[0xc0, 12, 0, 5, 0, 1, 0, 0, 0, 5]);
        let target = [4, b'r', b'e', b'a', b'l', 3, b's', b'v', b'c', 0];
        m.extend_from_slice(&(target.len() as u16).to_be_bytes());
        let target_at = m.len();
        m.extend_from_slice(&target);
        // real.svc A 10.0.0.2
        m.extend_from_slice(&[
            0xc0,
            target_at as u8,
            0,
            1,
            0,
            1,
            0,
            0,
            0,
            5,
            0,
            4,
            10,
            0,
            0,
            2,
        ]);
        // other A 10.6.6.6
        m.extend_from_slice(&[
            5, b'o', b't', b'h', b'e', b'r', 0, 0, 1, 0, 1, 0, 0, 0, 5, 0, 4,
        ]);
        m.extend_from_slice(&[10, 6, 6, 6]);
        let Ok(Parsed::Done(Answer::Addresses(ips))) = parse(&m, 0x1234, "app", TYPE_A) else {
            panic!()
        };
        assert_eq!(ips, ["10.0.0.2".parse::<IpAddr>().unwrap()]);
        // Another id, another question, a pointer loop, a cut message: errors, never addresses.
        assert!(parse(&m, 0x4321, "app", TYPE_A).is_err());
        assert!(parse(&m, 0x1234, "web", TYPE_A).is_err());
        let mut looped = m.clone();
        looped[12] = 0xc0;
        looped[13] = 12;
        assert!(parse(&looped, 0x1234, "app", TYPE_A).is_err());
        assert!(parse(&m[..m.len() - 3], 0x1234, "app", TYPE_A).is_err());
    }

    #[test]
    fn a_truncated_answer_is_asked_again_over_tcp() {
        // UDP says "truncated"; the same port over TCP gives the full answer.
        let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = tcp.local_addr().unwrap().port();
        let udp = UdpSocket::bind(("127.0.0.1", port)).unwrap();
        let asked_tcp = Arc::new(Mutex::new(false));
        std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            while let Ok((n, from)) = udp.recv_from(&mut buf) {
                let mut r = testserver::encode(&buf[..n], &Reply::Ips(Vec::new())).unwrap();
                r[2] |= 0x02; // TC
                let _ = udp.send_to(&r, from);
            }
        });
        let flag = asked_tcp.clone();
        std::thread::spawn(move || {
            for s in tcp.incoming() {
                let mut s = s.unwrap();
                let mut len = [0u8; 2];
                s.read_exact(&mut len).unwrap();
                let mut q = vec![0u8; u16::from_be_bytes(len) as usize];
                s.read_exact(&mut q).unwrap();
                *flag.lock().unwrap() = true;
                let ips = vec!["10.1.2.3".parse().unwrap()];
                let r = testserver::encode(&q, &Reply::Ips(ips)).unwrap();
                s.write_all(&(r.len() as u16).to_be_bytes()).unwrap();
                s.write_all(&r).unwrap();
            }
        });
        let r = Resolver::Servers {
            servers: vec![SocketAddr::from(([127, 0, 0, 1], port))],
            timeout: Duration::from_millis(500),
            ipv6: false,
        };
        assert_eq!(
            r.lookup("big", 80).unwrap(),
            ["10.1.2.3:80".parse::<SocketAddr>().unwrap()]
        );
        assert!(*asked_tcp.lock().unwrap());
    }

    #[test]
    fn reverse_lookups() {
        assert_eq!(
            arpa("192.0.2.10".parse().unwrap()),
            "10.2.0.192.in-addr.arpa"
        );
        assert_eq!(
            arpa("2001:db8::1".parse().unwrap()),
            "1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.8.b.d.0.1.0.0.2.ip6.arpa"
        );
        // An IPv4-mapped address is asked as IPv4.
        let server = spawn(|name| match name {
            "10.2.0.192.in-addr.arpa" => Reply::Names(vec!["crawl-1.googlebot.com".into()]),
            "11.2.0.192.in-addr.arpa" => Reply::NxDomain,
            "12.2.0.192.in-addr.arpa" => Reply::Names(Vec::new()),
            _ => Reply::ServFail,
        });
        let r = servers(&[server]);
        assert_eq!(
            r.reverse("::ffff:192.0.2.10".parse().unwrap()).unwrap(),
            vec!["crawl-1.googlebot.com".to_string()]
        );
        assert!(matches!(
            r.reverse("192.0.2.11".parse().unwrap()),
            Err(LookupError::NoAddress(_))
        ));
        assert!(matches!(
            r.reverse("192.0.2.12".parse().unwrap()),
            Err(LookupError::NoAddress(_))
        ));
        assert!(matches!(
            r.reverse("192.0.2.13".parse().unwrap()),
            Err(LookupError::Failed(_))
        ));
        // The system resolver answers for loopback from /etc/hosts or not at all; either way
        // it answers without panicking.
        let _ = Resolver::System.reverse("127.0.0.1".parse().unwrap());
    }

    #[test]
    fn txt_records_of_one_server() {
        let long = "x".repeat(300);
        let l = long.clone();
        let server = spawn(move |name| match name {
            "_acme-challenge.a.test" => Reply::Texts(vec!["one".into(), l.clone()]),
            "_acme-challenge.none.test" => Reply::NxDomain,
            "_acme-challenge.ip.test" => Reply::Ips(vec!["192.0.2.1".parse().unwrap()]),
            _ => Reply::ServFail,
        });
        let t = Duration::from_millis(500);
        // A value longer than one string comes back whole.
        assert_eq!(
            txt_at(server, t, "_acme-challenge.A.test.").unwrap(),
            ["one".to_string(), long]
        );
        assert!(
            txt_at(server, t, "_acme-challenge.none.test")
                .unwrap()
                .is_empty()
        );
        assert!(
            txt_at(server, t, "_acme-challenge.ip.test")
                .unwrap()
                .is_empty()
        );
        assert!(
            txt_at(server, t, "_acme-challenge.fail.test")
                .unwrap_err()
                .contains("SERVFAIL")
        );
        assert!(txt_at(server, t, "bad name").is_err());
    }
}
