//! DNS UPDATE (RFC 2136) of one TXT record at a zone's primary server, signed with TSIG
//! (RFC 8945, HMAC-SHA-256/384/512) when a key is set. BIND, Knot, PowerDNS and most other
//! authoritative servers take these; it is what `nsupdate` sends. Over TCP, one update per
//! connection; the server's signed answer is checked too.

use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use openssl::hash::MessageDigest;
use openssl::pkey::PKey;
use openssl::sign::Signer;

use crate::dns::{CLASS_IN, read_name, u16_at};

const TYPE_SOA: u16 = 6;
const TYPE_TXT: u16 = 16;
const TYPE_TSIG: u16 = 250;
const CLASS_NONE: u16 = 254;
const CLASS_ANY: u16 = 255;
const OPCODE_UPDATE: u16 = 5;
/// Seconds of clock difference either side accepts (RFC 8945 recommends 300).
const FUDGE: u16 = 300;
pub const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alg {
    Sha256,
    Sha384,
    Sha512,
}

impl Alg {
    pub fn parse(s: &str) -> Option<Alg> {
        match s.trim_end_matches('.').to_ascii_lowercase().as_str() {
            "hmac-sha256" => Some(Alg::Sha256),
            "hmac-sha384" => Some(Alg::Sha384),
            "hmac-sha512" => Some(Alg::Sha512),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Alg::Sha256 => "hmac-sha256",
            Alg::Sha384 => "hmac-sha384",
            Alg::Sha512 => "hmac-sha512",
        }
    }

    fn digest(self) -> MessageDigest {
        match self {
            Alg::Sha256 => MessageDigest::sha256(),
            Alg::Sha384 => MessageDigest::sha384(),
            Alg::Sha512 => MessageDigest::sha512(),
        }
    }
}

pub struct TsigKey {
    /// Lowercase, without the trailing dot.
    pub name: String,
    pub alg: Alg,
    pub secret: Vec<u8>,
}

impl std::fmt::Debug for TsigKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TsigKey")
            .field("name", &self.name)
            .field("alg", &self.alg)
            .finish_non_exhaustive()
    }
}

/// A name in wire format, lowercase and uncompressed (as TSIG's MAC also covers it).
fn put_name(out: &mut Vec<u8>, name: &str) {
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() {
            continue;
        }
        out.push(label.len() as u8);
        out.extend(label.bytes().map(|b| b.to_ascii_lowercase()));
    }
    out.push(0);
}

fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// The update: in `zone`, add (or delete, exactly this one) the TXT record `name` = `value`.
pub(crate) fn update_message(id: u16, zone: &str, name: &str, value: &str, add: bool) -> Vec<u8> {
    let mut m = Vec::with_capacity(128);
    put16(&mut m, id);
    put16(&mut m, OPCODE_UPDATE << 11);
    for count in [1, 0, 1, 0] {
        // ZOCOUNT, PRCOUNT, UPCOUNT, ADCOUNT
        put16(&mut m, count);
    }
    put_name(&mut m, zone);
    put16(&mut m, TYPE_SOA);
    put16(&mut m, CLASS_IN);
    put_name(&mut m, name);
    put16(&mut m, TYPE_TXT);
    // Add: class IN with a TTL. Delete one RR: class NONE, TTL 0 (RFC 2136 §2.5.4).
    put16(&mut m, if add { CLASS_IN } else { CLASS_NONE });
    m.extend_from_slice(&(if add { 60u32 } else { 0 }).to_be_bytes());
    let mut rdata = Vec::with_capacity(value.len() + 1);
    for chunk in value.as_bytes().chunks(255) {
        rdata.push(chunk.len() as u8);
        rdata.extend_from_slice(chunk);
    }
    put16(&mut m, rdata.len() as u16);
    m.extend_from_slice(&rdata);
    m
}

/// TSIG's variables after the message (RFC 8945 §4.3.3).
fn tsig_variables(key: &TsigKey, time: u64, error: u16, other: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(64);
    put_name(&mut v, &key.name);
    put16(&mut v, CLASS_ANY);
    v.extend_from_slice(&0u32.to_be_bytes());
    put_name(&mut v, key.alg.name());
    v.extend_from_slice(&time.to_be_bytes()[2..]);
    put16(&mut v, FUDGE);
    put16(&mut v, error);
    put16(&mut v, other.len() as u16);
    v.extend_from_slice(other);
    v
}

fn hmac(key: &TsigKey, parts: &[&[u8]]) -> Result<Vec<u8>, String> {
    let pkey = PKey::hmac(&key.secret).map_err(|e| e.to_string())?;
    let mut s = Signer::new(key.alg.digest(), &pkey).map_err(|e| e.to_string())?;
    for p in parts {
        s.update(p).map_err(|e| e.to_string())?;
    }
    s.sign_to_vec().map_err(|e| e.to_string())
}

/// Sign `msg` (ARCOUNT 0) at `time`: append the TSIG record; returns its MAC, which the
/// server's answer is signed over.
pub(crate) fn sign(msg: &mut Vec<u8>, key: &TsigKey, time: u64) -> Result<Vec<u8>, String> {
    let id = u16_at(msg, 0)?;
    let mac = hmac(key, &[msg, &tsig_variables(key, time, 0, &[])])?;
    let mut rdata = Vec::with_capacity(mac.len() + 40);
    put_name(&mut rdata, key.alg.name());
    rdata.extend_from_slice(&time.to_be_bytes()[2..]);
    put16(&mut rdata, FUDGE);
    put16(&mut rdata, mac.len() as u16);
    rdata.extend_from_slice(&mac);
    put16(&mut rdata, id);
    put16(&mut rdata, 0); // error
    put16(&mut rdata, 0); // other len
    put_name(msg, &key.name);
    put16(msg, TYPE_TSIG);
    put16(msg, CLASS_ANY);
    msg.extend_from_slice(&0u32.to_be_bytes());
    put16(msg, rdata.len() as u16);
    msg.extend_from_slice(&rdata);
    let ar = u16_at(msg, 10)? + 1;
    msg[10..12].copy_from_slice(&ar.to_be_bytes());
    Ok(mac)
}

/// The TSIG record ending a message: where it starts, and its fields.
struct Tsig {
    at: usize,
    time: u64,
    mac: Vec<u8>,
    original_id: u16,
    error: u16,
    other: Vec<u8>,
}

fn find_tsig(msg: &[u8]) -> Result<Option<Tsig>, String> {
    let counts: Vec<u16> = (0..4)
        .map(|i| u16_at(msg, 4 + 2 * i))
        .collect::<Result<_, _>>()?;
    let mut at = 12;
    for _ in 0..counts[0] {
        at = read_name(msg, at)?.1 + 4;
    }
    let records = counts[1] as usize + counts[2] as usize + counts[3] as usize;
    let mut last = None;
    for _ in 0..records {
        let start = at;
        let (_, next) = read_name(msg, at)?;
        let rtype = u16_at(msg, next)?;
        let rdlen = u16_at(msg, next + 8)? as usize;
        let rdata = next + 10;
        if rdata + rdlen > msg.len() {
            return Err("record runs past the message".into());
        }
        last = Some((start, rtype, rdata, rdlen));
        at = rdata + rdlen;
    }
    let Some((start, TYPE_TSIG, rdata, rdlen)) = last else {
        return Ok(None);
    };
    if counts[3] == 0 {
        return Err("TSIG outside the additional section".into());
    }
    let end = rdata + rdlen;
    let (_, mut p) = read_name(msg, rdata)?;
    let field = |p: usize, n: usize| {
        msg.get(p..p + n)
            .filter(|_| p + n <= end)
            .ok_or_else(|| "TSIG record too short".to_string())
    };
    let t = field(p, 6)?;
    let time = t.iter().fold(0u64, |a, b| (a << 8) | u64::from(*b));
    p += 8; // time, fudge
    let mac_len = u16_at(msg, p)? as usize;
    let mac = field(p + 2, mac_len)?.to_vec();
    p += 2 + mac_len;
    let original_id = u16_at(msg, p)?;
    let error = u16_at(msg, p + 2)?;
    let other_len = u16_at(msg, p + 4)? as usize;
    let other = field(p + 6, other_len)?.to_vec();
    Ok(Some(Tsig {
        at: start,
        time,
        mac,
        original_id,
        error,
        other,
    }))
}

fn rcode_meaning(rcode: u16) -> String {
    match rcode {
        1 => "FORMERR: the server could not read the update".into(),
        2 => "SERVFAIL".into(),
        5 => "REFUSED: the server's update policy does not allow it (allow-update, update-policy)"
            .into(),
        8 => "NXRRSET".into(),
        9 => "NOTAUTH: not authoritative for the zone, or the TSIG key was not accepted".into(),
        10 => "NOTZONE: the name is not in the zone".into(),
        r => format!("response code {r}"),
    }
}

fn tsig_error(e: u16) -> &'static str {
    match e {
        16 => "BADSIG: the server computed another signature (wrong secret or algorithm)",
        17 => "BADKEY: the server does not know this key name or algorithm",
        18 => "BADTIME: the clocks differ by more than 5 minutes",
        22 => "BADTRUNC",
        _ => "TSIG error",
    }
}

/// Check the server's answer to the update with id `id` (signed with `request_mac`).
pub(crate) fn check_answer(
    answer: &[u8],
    id: u16,
    key: Option<(&TsigKey, &[u8])>,
) -> Result<(), String> {
    if answer.len() < 12 || u16_at(answer, 0)? != id {
        return Err("not an answer to this update".into());
    }
    let flags = u16_at(answer, 2)?;
    if flags & 0x8000 == 0 || (flags >> 11) & 0xf != OPCODE_UPDATE {
        return Err("not an update response".into());
    }
    let tsig = find_tsig(answer)?;
    if let Some(t) = &tsig
        && t.error != 0
    {
        return Err(format!(
            "{} ({})",
            tsig_error(t.error),
            rcode_meaning(flags & 0xf)
        ));
    }
    if flags & 0xf != 0 {
        return Err(rcode_meaning(flags & 0xf));
    }
    let Some((key, request_mac)) = key else {
        return Ok(());
    };
    let t = tsig.ok_or("the answer is not signed")?;
    let mut unsigned = answer[..t.at].to_vec();
    unsigned[0..2].copy_from_slice(&t.original_id.to_be_bytes());
    let ar = u16_at(&unsigned, 10)? - 1;
    unsigned[10..12].copy_from_slice(&ar.to_be_bytes());
    let mut prior = Vec::with_capacity(request_mac.len() + 2);
    put16(&mut prior, request_mac.len() as u16);
    prior.extend_from_slice(request_mac);
    let want = hmac(
        key,
        &[
            &prior,
            &unsigned,
            &tsig_variables(key, t.time, t.error, &t.other),
        ],
    )?;
    if want.len() != t.mac.len() || !openssl::memcmp::eq(&want, &t.mac) {
        return Err("the answer's TSIG signature does not match".into());
    }
    Ok(())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Send one update and check the answer. Blocking.
pub fn update(
    server: SocketAddr,
    key: Option<&TsigKey>,
    zone: &str,
    name: &str,
    value: &str,
    add: bool,
) -> Result<(), String> {
    let mut id = [0u8; 2];
    openssl::rand::rand_bytes(&mut id).map_err(|e| e.to_string())?;
    let id = u16::from_be_bytes(id);
    let mut msg = update_message(id, zone, name, value, add);
    let mac = match key {
        Some(k) => Some(sign(&mut msg, k, now())?),
        None => None,
    };
    let answer = crate::dns::tcp(server, TIMEOUT, &msg).map_err(|e| format!("{server}: {e}"))?;
    check_answer(&answer, id, key.zip(mac.as_deref()))
        .map_err(|e| format!("update at {server}: {e}"))
}

/// The zone holding `name` on `server`: the longest suffix that is an apex there.
pub fn find_zone(server: SocketAddr, name: &str) -> Result<String, String> {
    let labels: Vec<&str> = name.trim_end_matches('.').split('.').collect();
    for i in 0..labels.len().saturating_sub(1) {
        let candidate = labels[i..].join(".");
        if crate::dns::is_zone_at(server, TIMEOUT, &candidate)
            .map_err(|e| format!("{server}: SOA {candidate}: {e}"))?
        {
            return Ok(candidate);
        }
    }
    Err(format!(
        "{server} holds no zone for {name}; set tls.acme.dns.zone"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> TsigKey {
        TsigKey {
            name: "conduit-key".into(),
            alg: Alg::Sha256,
            secret: b"0123456789abcdef0123456789abcdef".to_vec(),
        }
    }

    #[test]
    fn update_messages() {
        let m = update_message(
            0x1234,
            "Example.com.",
            "_acme-challenge.example.com",
            "v",
            true,
        );
        // Header: id, opcode UPDATE, one zone, one update.
        assert_eq!(&m[..12], &[0x12, 0x34, 0x28, 0, 0, 1, 0, 0, 0, 1, 0, 0]);
        let zone = b"\x07example\x03com\x00\x00\x06\x00\x01";
        assert_eq!(&m[12..12 + zone.len()], zone);
        let rr = &m[12 + zone.len()..];
        assert!(rr.starts_with(
            b"\x0f_acme-challenge\x07example\x03com\x00\x00\x10\x00\x01\x00\x00\x00\x3c"
        ));
        assert!(rr.ends_with(b"\x00\x02\x01v"));
        let d = update_message(1, "example.com", "_acme-challenge.example.com", "v", false);
        let rr = &d[12 + zone.len()..];
        // Delete exactly this record: class NONE, TTL 0.
        assert!(rr.ends_with(b"\x00\x10\x00\xfe\x00\x00\x00\x00\x00\x02\x01v"));
    }

    /// The server's side: sign an answer as RFC 8945 §5.3 says, over the request's MAC.
    fn signed_answer(
        request: &[u8],
        request_mac: &[u8],
        k: &TsigKey,
        rcode: u8,
        tamper: bool,
    ) -> Vec<u8> {
        let mut a = request[..12].to_vec();
        a[2] = 0xa8; // QR, opcode UPDATE
        a[3] = rcode;
        a[4..12].copy_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0]);
        let mut prior = Vec::new();
        put16(&mut prior, request_mac.len() as u16);
        prior.extend_from_slice(request_mac);
        let time = now();
        let mut mac = hmac(k, &[&prior, &a, &tsig_variables(k, time, 0, &[])]).unwrap();
        if tamper {
            mac[0] ^= 1;
        }
        let mut rdata = Vec::new();
        put_name(&mut rdata, k.alg.name());
        rdata.extend_from_slice(&time.to_be_bytes()[2..]);
        put16(&mut rdata, FUDGE);
        put16(&mut rdata, mac.len() as u16);
        rdata.extend_from_slice(&mac);
        rdata.extend_from_slice(&request[0..2]);
        put16(&mut rdata, 0);
        put16(&mut rdata, 0);
        put_name(&mut a, &k.name);
        put16(&mut a, TYPE_TSIG);
        put16(&mut a, CLASS_ANY);
        a.extend_from_slice(&0u32.to_be_bytes());
        put16(&mut a, rdata.len() as u16);
        a.extend_from_slice(&rdata);
        a[10..12].copy_from_slice(&1u16.to_be_bytes());
        a
    }

    #[test]
    fn signing_and_checking_answers() {
        let k = key();
        let mut m = update_message(7, "example.com", "_acme-challenge.example.com", "v", true);
        let unsigned = m.clone();
        let mac = sign(&mut m, &k, 1_700_000_000).unwrap();
        assert_eq!(mac.len(), 32);
        assert_eq!(&m[10..12], &[0, 1], "ARCOUNT counts the TSIG record");
        // The MAC is over the unsigned message and the variables, as a server recomputes it.
        let again = hmac(&k, &[&unsigned, &tsig_variables(&k, 1_700_000_000, 0, &[])]).unwrap();
        assert_eq!(mac, again);
        let t = find_tsig(&m).unwrap().unwrap();
        assert_eq!(
            (t.at, t.time, t.original_id, t.error),
            (unsigned.len(), 1_700_000_000, 7, 0)
        );
        assert_eq!(t.mac, mac);

        let ok = signed_answer(&m, &mac, &k, 0, false);
        check_answer(&ok, 7, Some((&k, &mac))).unwrap();
        let forged = signed_answer(&m, &mac, &k, 0, true);
        assert!(
            check_answer(&forged, 7, Some((&k, &mac)))
                .unwrap_err()
                .contains("does not match")
        );
        let other_key = TsigKey {
            secret: b"another secret".to_vec(),
            ..key()
        };
        assert!(check_answer(&ok, 7, Some((&other_key, &mac))).is_err());
        let refused = signed_answer(&m, &mac, &k, 5, false);
        assert!(
            check_answer(&refused, 7, Some((&k, &mac)))
                .unwrap_err()
                .contains("REFUSED")
        );
        assert!(
            check_answer(&ok, 8, Some((&k, &mac)))
                .unwrap_err()
                .contains("not an answer")
        );
        // Unsigned updates accept an unsigned NOERROR.
        let mut plain = m[..12].to_vec();
        plain[2] = 0xa8;
        plain[4..12].copy_from_slice(&[0; 8]);
        check_answer(&plain, 7, None).unwrap();
        assert!(
            check_answer(&plain, 7, Some((&k, &mac)))
                .unwrap_err()
                .contains("not signed")
        );
    }

    #[test]
    fn algorithms() {
        assert_eq!(Alg::parse("HMAC-SHA512."), Some(Alg::Sha512));
        assert_eq!(Alg::parse("hmac-md5"), None);
        assert!(!format!("{:?}", key()).contains("0123"));
    }
}
