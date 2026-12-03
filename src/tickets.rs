//! TLS session ticket keys shared by every conduit process on the host, so a client's ticket
//! still resumes its session after a graceful upgrade or a restart (OpenSSL's own keys are
//! random per process, so each upgrade cost every client a full handshake).
//!
//! The keys live in `tls.session_tickets.dir` (or `$STATE_DIRECTORY/tls-tickets` under
//! systemd's `StateDirectory=`): a file of up to three keys, newest first, each with its
//! creation time. Whichever process finds the newest key older than `rotate` adds a new one,
//! under a lock, and the others read it within a minute. New tickets use the newest key;
//! tickets under the older ones are still accepted (and renewed), so a ticket lives up to two
//! rotations. Without a directory the keys are kept in memory and rotate the same way.
//!
//! OpenSSL is given the keys through its ticket key callback (`SSL_CTX_set_tlsext_ticket_key_cb`,
//! AES-256-CBC with HMAC-SHA256, as OpenSSL's built-in keys), for TLS 1.2 and TLS 1.3 alike.

use std::ffi::{c_int, c_uchar};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use log::{info, warn};
use openssl::ssl::SslContextBuilder;
use pingora::server::ShutdownWatch;
use pingora::services::background::BackgroundService;

use crate::metrics;

const NAME: usize = 16;
const SECRET: usize = 32;
/// created (8, little endian) + name + HMAC key + AES key.
const RECORD: usize = 8 + NAME + SECRET + SECRET;
const KEEP: usize = 3;
const CHECK_EVERY: Duration = Duration::from_secs(60);
const FILE: &str = "keys";

#[derive(Clone, PartialEq, Eq)]
struct Key {
    created: u64,
    name: [u8; NAME],
    hmac: [u8; SECRET],
    aes: [u8; SECRET],
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never the secrets.
        write!(f, "Key(created {})", self.created)
    }
}

impl Key {
    fn new(now: u64) -> Key {
        let mut k = Key {
            created: now,
            name: [0; NAME],
            hmac: [0; SECRET],
            aes: [0; SECRET],
        };
        openssl::rand::rand_bytes(&mut k.name).expect("random ticket key name");
        openssl::rand::rand_bytes(&mut k.hmac).expect("random ticket HMAC key");
        openssl::rand::rand_bytes(&mut k.aes).expect("random ticket AES key");
        k
    }
}

fn encode(keys: &[Key]) -> Vec<u8> {
    let mut out = Vec::with_capacity(keys.len() * RECORD);
    for k in keys {
        out.extend_from_slice(&k.created.to_le_bytes());
        out.extend_from_slice(&k.name);
        out.extend_from_slice(&k.hmac);
        out.extend_from_slice(&k.aes);
    }
    out
}

fn decode(bytes: &[u8]) -> Option<Vec<Key>> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(RECORD) {
        return None;
    }
    let keys: Vec<Key> = bytes
        .chunks(RECORD)
        .map(|r| Key {
            created: u64::from_le_bytes(r[..8].try_into().unwrap()),
            name: r[8..8 + NAME].try_into().unwrap(),
            hmac: r[8 + NAME..8 + NAME + SECRET].try_into().unwrap(),
            aes: r[8 + NAME + SECRET..].try_into().unwrap(),
        })
        .collect();
    Some(keys)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The keys after a check at `now`: a new one first when the newest is `rotate` old (or there
/// is none), at most [KEEP], none older than two rotations past its successor.
fn rotated(mut keys: Vec<Key>, rotate: Duration, now: u64) -> (Vec<Key>, bool) {
    keys.sort_by_key(|k| std::cmp::Reverse(k.created));
    let due = keys
        .first()
        .is_none_or(|k| now.saturating_sub(k.created) >= rotate.as_secs());
    if due {
        keys.insert(0, Key::new(now));
    }
    let limit = 2 * rotate.as_secs();
    let newest = keys[0].created;
    keys.truncate(KEEP);
    keys.retain(|k| newest.saturating_sub(k.created) <= limit);
    (keys, due)
}

/// The keys in use by this process, newest first.
static KEYS: LazyLock<RwLock<Arc<Vec<Key>>>> =
    LazyLock::new(|| RwLock::new(Arc::new(vec![Key::new(now())])));

fn current() -> Arc<Vec<Key>> {
    KEYS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

fn install(keys: Vec<Key>) {
    *KEYS.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(keys);
}

/// Where the keys are kept, and how often they change.
#[derive(Clone, Debug)]
pub struct Store {
    dir: Option<PathBuf>,
    rotate: Duration,
}

impl Store {
    pub fn new(c: &crate::config::SessionTickets) -> Store {
        let dir = c.dir.as_ref().map(PathBuf::from).or_else(|| {
            std::env::var_os("STATE_DIRECTORY")
                .and_then(|s| std::env::split_paths(&s).next())
                .map(|d| d.join("tls-tickets"))
        });
        Store {
            dir,
            rotate: c.rotate.0,
        }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Read the shared keys, rotating them when due, and use them. In memory only when
    /// there is no directory.
    pub fn refresh(&self) -> Result<(), String> {
        let Some(dir) = &self.dir else {
            let (keys, changed) = rotated(current().to_vec(), self.rotate, now());
            if changed {
                install(keys);
            }
            return Ok(());
        };
        let keys = shared_keys(dir, self.rotate, now())?;
        if *current() != keys {
            install(keys);
        }
        Ok(())
    }
}

/// The key file's contents after a check, written back (atomically, under a lock that the
/// other processes on the host take too) when a rotation was due.
fn shared_keys(dir: &Path, rotate: Duration, now: u64) -> Result<Vec<Key>, String> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join("lock"))
        .map_err(|e| format!("{}: {e}", dir.join("lock").display()))?;
    // SAFETY: flock on a descriptor this function owns; released when `lock` is dropped.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
        return Err(format!(
            "lock {}: {}",
            dir.display(),
            std::io::Error::last_os_error()
        ));
    }
    let path = dir.join(FILE);
    let mut bytes = Vec::new();
    let existing = match File::open(&path) {
        Ok(mut f) => {
            f.read_to_end(&mut bytes)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            match decode(&bytes) {
                Some(k) => k,
                None => {
                    warn!(
                        "{}: not a ticket key file; starting new keys",
                        path.display()
                    );
                    Vec::new()
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let (keys, changed) = rotated(existing, rotate, now);
    if changed {
        let tmp = dir.join(format!("{FILE}.tmp"));
        let mut f = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(&encode(&keys))
            .and_then(|()| f.sync_all())
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
        metrics::TICKET_ROTATIONS.inc();
        info!("TLS session ticket keys rotated in {}", dir.display());
    }
    Ok(keys)
}

// ---------------------------------------------------------------------------------------
// OpenSSL

const SSL_CTRL_SET_TLSEXT_TICKET_KEY_CB: c_int = 72;

unsafe extern "C" {
    fn HMAC_Init_ex(
        ctx: *mut openssl_sys::HMAC_CTX,
        key: *const std::ffi::c_void,
        len: c_int,
        md: *const openssl_sys::EVP_MD,
        e: *mut openssl_sys::ENGINE,
    ) -> c_int;
}

/// OpenSSL's ticket key callback: `enc` 1 to seal a new ticket (newest key, fresh IV), 0 to
/// open one (the key it names; 0 when it is gone: a full handshake, 2 when it is an older key:
/// resume and issue a new ticket).
unsafe extern "C" fn ticket_key_cb(
    _ssl: *mut openssl_sys::SSL,
    key_name: *mut c_uchar,
    iv: *mut c_uchar,
    cipher: *mut openssl_sys::EVP_CIPHER_CTX,
    hmac: *mut openssl_sys::HMAC_CTX,
    enc: c_int,
) -> c_int {
    let keys = current();
    // SAFETY (all below): OpenSSL hands 16 bytes of key name, an IV buffer of at least
    // EVP_MAX_IV_LENGTH (16) and contexts it owns for this call.
    unsafe {
        if enc == 1 {
            let k = &keys[0];
            let mut fresh = [0u8; 16];
            if openssl::rand::rand_bytes(&mut fresh).is_err() {
                return -1;
            }
            std::ptr::copy_nonoverlapping(k.name.as_ptr(), key_name, NAME);
            std::ptr::copy_nonoverlapping(fresh.as_ptr(), iv, 16);
            if openssl_sys::EVP_EncryptInit_ex(
                cipher,
                openssl_sys::EVP_aes_256_cbc(),
                std::ptr::null_mut(),
                k.aes.as_ptr(),
                iv,
            ) != 1
                || HMAC_Init_ex(
                    hmac,
                    k.hmac.as_ptr().cast(),
                    SECRET as c_int,
                    openssl_sys::EVP_sha256(),
                    std::ptr::null_mut(),
                ) != 1
            {
                return -1;
            }
            1
        } else {
            let name = std::slice::from_raw_parts(key_name, NAME);
            let Some((i, k)) = keys.iter().enumerate().find(|(_, k)| k.name == name) else {
                metrics::TICKET_RESUMPTIONS
                    .with_label_values(&["unknown_key"])
                    .inc();
                return 0;
            };
            if HMAC_Init_ex(
                hmac,
                k.hmac.as_ptr().cast(),
                SECRET as c_int,
                openssl_sys::EVP_sha256(),
                std::ptr::null_mut(),
            ) != 1
                || openssl_sys::EVP_DecryptInit_ex(
                    cipher,
                    openssl_sys::EVP_aes_256_cbc(),
                    std::ptr::null_mut(),
                    k.aes.as_ptr(),
                    iv,
                ) != 1
            {
                return -1;
            }
            if i == 0 {
                metrics::TICKET_RESUMPTIONS
                    .with_label_values(&["current_key"])
                    .inc();
                1
            } else {
                metrics::TICKET_RESUMPTIONS
                    .with_label_values(&["older_key"])
                    .inc();
                2
            }
        }
    }
}

/// Seal and open this listener's session tickets with the shared keys.
pub fn attach(ctx: &mut SslContextBuilder) {
    type Cb = unsafe extern "C" fn(
        *mut openssl_sys::SSL,
        *mut c_uchar,
        *mut c_uchar,
        *mut openssl_sys::EVP_CIPHER_CTX,
        *mut openssl_sys::HMAC_CTX,
        c_int,
    ) -> c_int;
    // SAFETY: OpenSSL stores the function pointer and calls it with the signature above
    // (SSL_CTX_set_tlsext_ticket_key_cb is this ctrl); the transmute only erases the
    // argument types for the generic callback slot.
    unsafe {
        let cb: unsafe extern "C" fn() =
            std::mem::transmute::<Cb, unsafe extern "C" fn()>(ticket_key_cb);
        openssl_sys::SSL_CTX_callback_ctrl__fixed_rust(
            ctx.as_ptr(),
            SSL_CTRL_SET_TLSEXT_TICKET_KEY_CB,
            Some(cb),
        );
    }
}

/// Looks at the key file every minute: a rotation by another process (or this one, when
/// due) reaches this process's listeners.
pub struct Service {
    store: Store,
}

impl Service {
    pub fn new(store: Store) -> Service {
        Service { store }
    }
}

#[async_trait]
impl BackgroundService for Service {
    async fn start(&self, mut shutdown: ShutdownWatch) {
        let mut tick = tokio::time::interval(CHECK_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.changed() => return,
                _ = tick.tick() => {
                    let store = self.store.clone();
                    let r = tokio::task::spawn_blocking(move || store.refresh()).await;
                    if let Ok(Err(e)) = r {
                        warn!("TLS session ticket keys: {e}");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_two_rotations_of_keys() {
        let day = Duration::from_secs(86_400);
        let (k, changed) = rotated(Vec::new(), day, 1_000_000);
        assert!(changed && k.len() == 1);
        let (k2, changed) = rotated(k.clone(), day, 1_000_000 + 3600);
        assert!(!changed && k2 == k);
        let (k3, changed) = rotated(k2, day, 1_000_000 + 86_400);
        assert!(changed && k3.len() == 2 && k3[1] == k[0]);
        let (k4, _) = rotated(k3.clone(), day, 1_000_000 + 2 * 86_400);
        assert_eq!(k4.len(), 3);
        // The oldest is now more than two rotations older than the newest: dropped.
        let (k5, _) = rotated(k4, day, 1_000_000 + 3 * 86_400);
        assert_eq!(k5.len(), 3);
        assert!(k5.iter().all(|x| x.created >= 1_000_000 + 86_400));
        // After a long stop every old key is gone.
        let (k6, _) = rotated(k5, day, 1_000_000 + 30 * 86_400);
        assert_eq!(k6.len(), 1);
    }

    #[test]
    fn the_file_is_shared_and_private() {
        let dir = std::env::temp_dir().join(format!("conduit-tickets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let hour = Duration::from_secs(3600);
        let a = shared_keys(&dir, hour, 5_000).unwrap();
        // A second process reads the same keys.
        let b = shared_keys(&dir, hour, 5_010).unwrap();
        assert_eq!(a, b);
        let c = shared_keys(&dir, hour, 5_000 + 3600).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[1], a[0]);
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(FILE)), 0o600);
        assert_eq!(std::fs::read(dir.join(FILE)).unwrap().len(), 2 * RECORD);
        // A damaged file is replaced, not trusted.
        std::fs::write(dir.join(FILE), b"garbage").unwrap();
        let d = shared_keys(&dir, hour, 9_000).unwrap();
        assert_eq!(d.len(), 1);
        assert!(format!("{:?}", d[0]).starts_with("Key(created"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
