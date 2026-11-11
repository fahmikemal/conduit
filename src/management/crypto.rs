//! Password hashing (Argon2id from the bundled OpenSSL), random tokens and digests.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};

/// OWASP's minimum Argon2id configuration: 19 MiB, 2 passes, 1 lane.
pub const MEMORY_KIB: u32 = 19 * 1024;
pub const ITERATIONS: u32 = 2;
pub const LANES: u32 = 1;
const SALT_LEN: usize = 16;
const HASH_LEN: usize = 32;

pub const MIN_PASSWORD: usize = 12;
pub const MAX_PASSWORD: usize = 256;

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    openssl::rand::rand_bytes(&mut b).expect("OpenSSL random generator");
    b
}

/// A new secret token: `prefix` and 256 random bits, URL-safe.
pub fn new_token(prefix: &str) -> String {
    format!("{prefix}{}", URL_SAFE_NO_PAD.encode(random_bytes::<32>()))
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&openssl::sha::sha256(data))
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && openssl::memcmp::eq(a, b)
}

pub fn check_password_policy(password: &str) -> Result<(), String> {
    let n = password.len();
    if n < MIN_PASSWORD {
        return Err(format!("password must be at least {MIN_PASSWORD} bytes"));
    }
    if n > MAX_PASSWORD {
        return Err(format!("password must be at most {MAX_PASSWORD} bytes"));
    }
    if password.chars().any(char::is_control) {
        return Err("password must not contain control characters".into());
    }
    Ok(())
}

fn argon2(
    password: &[u8],
    salt: &[u8],
    m: u32,
    t: u32,
    p: u32,
    out: &mut [u8],
) -> Result<(), String> {
    openssl::kdf::argon2id(None, password, salt, None, None, t, p, m, out)
        .map_err(|e| format!("argon2id: {e}"))
}

/// A PHC string: `$argon2id$v=19$m=…,t=…,p=…$salt$hash`.
pub fn hash_password(password: &str) -> Result<String, String> {
    let salt = random_bytes::<SALT_LEN>();
    let mut out = [0u8; HASH_LEN];
    argon2(
        password.as_bytes(),
        &salt,
        MEMORY_KIB,
        ITERATIONS,
        LANES,
        &mut out,
    )?;
    Ok(format!(
        "$argon2id$v=19$m={MEMORY_KIB},t={ITERATIONS},p={LANES}${}${}",
        STANDARD_NO_PAD.encode(salt),
        STANDARD_NO_PAD.encode(out)
    ))
}

struct Phc {
    m: u32,
    t: u32,
    p: u32,
    salt: Vec<u8>,
    hash: Vec<u8>,
}

fn parse_phc(s: &str) -> Option<Phc> {
    let mut parts = s.split('$');
    if !parts.next()?.is_empty() || parts.next()? != "argon2id" || parts.next()? != "v=19" {
        return None;
    }
    let (mut m, mut t, mut p) = (None, None, None);
    for kv in parts.next()?.split(',') {
        let (k, v) = kv.split_once('=')?;
        let v: u32 = v.parse().ok()?;
        match k {
            "m" => m = Some(v),
            "t" => t = Some(v),
            "p" => p = Some(v),
            _ => return None,
        }
    }
    let salt = STANDARD_NO_PAD.decode(parts.next()?).ok()?;
    let hash = STANDARD_NO_PAD.decode(parts.next()?).ok()?;
    if parts.next().is_some() || hash.len() < 16 || hash.len() > 64 || salt.len() < 8 {
        return None;
    }
    let (m, t, p) = (m?, t?, p?);
    // Refuse parameters that would let a tampered row make one login cost a fortune.
    if !(8..=1 << 20).contains(&m) || !(1..=10).contains(&t) || !(1..=8).contains(&p) {
        return None;
    }
    Some(Phc {
        m,
        t,
        p,
        salt,
        hash,
    })
}

/// Whether `password` matches; `Err` for an unreadable stored hash.
pub fn verify_password(password: &str, phc: &str) -> Result<bool, String> {
    let h = parse_phc(phc).ok_or("unreadable password hash")?;
    let mut out = vec![0u8; h.hash.len()];
    argon2(password.as_bytes(), &h.salt, h.m, h.t, h.p, &mut out)?;
    Ok(ct_eq(&out, &h.hash))
}

/// A stored hash made with weaker parameters than the current ones.
pub fn needs_rehash(phc: &str) -> bool {
    parse_phc(phc).is_none_or(|h| h.m < MEMORY_KIB || h.t < ITERATIONS)
}

/// Spend the same work as a real verification, for unknown users.
pub fn dummy_verify(password: &str) {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let phc = DUMMY.get_or_init(|| hash_password("dummy password for timing").unwrap_or_default());
    let _ = verify_password(password, phc);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_round_trip() {
        let h = hash_password("correct horse battery").unwrap();
        assert!(h.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(verify_password("correct horse battery", &h).unwrap());
        assert!(!verify_password("correct horse batterz", &h).unwrap());
        assert!(!needs_rehash(&h));
    }

    #[test]
    fn hashes_are_salted() {
        assert_ne!(
            hash_password("same password here").unwrap(),
            hash_password("same password here").unwrap()
        );
    }

    #[test]
    fn rfc9106_vector() {
        // RFC 9106 section 5.3 (Argon2id): proves the OpenSSL KDF is the standard one.
        let mut out = [0u8; 32];
        openssl::kdf::argon2id(
            None,
            &[1u8; 32],
            &[2u8; 16],
            Some(&[4u8; 12]),
            Some(&[3u8; 8]),
            3,
            4,
            32,
            &mut out,
        )
        .unwrap();
        assert_eq!(
            hex(&out),
            "0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659"
        );
    }

    #[test]
    fn rejects_bad_hashes() {
        for bad in [
            "",
            "$argon2i$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
            "$argon2id$v=19$m=99999999,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
            "$argon2id$v=19$m=19456,t=2$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA",
            "$2b$12$abcdefghijklmnopqrstuv",
        ] {
            assert!(verify_password("x", bad).is_err(), "{bad}");
        }
        assert!(needs_rehash(
            "$argon2id$v=19$m=4096,t=1,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaA"
        ));
    }

    #[test]
    fn password_policy() {
        assert!(check_password_policy("short").is_err());
        assert!(check_password_policy(&"x".repeat(257)).is_err());
        assert!(check_password_policy("has\na newline in it").is_err());
        assert!(check_password_policy("twelve chars").is_ok());
    }

    #[test]
    fn tokens_are_unique_and_prefixed() {
        let a = new_token("cdt_");
        assert!(a.starts_with("cdt_") && a.len() == 4 + 43);
        assert_ne!(a, new_token("cdt_"));
        assert_eq!(sha256_hex(b"abc").len(), 64);
    }
}
