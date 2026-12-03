//! Request bodies too large to keep in memory under `request_buffering`: written to a file
//! nobody else can open (`O_TMPFILE`, or created and unlinked at once), then mapped, so the
//! body is one [Bytes] that Pingora sends (and sends again to the next backend on a retry)
//! from the page cache, which the kernel can write back and drop under memory pressure, as
//! nginx's `client_body_temp_path`. The file's space is freed when the last copy of the
//! [Bytes] is dropped.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use bytes::Bytes;

/// A body being read: in memory until it grows past `memory`, then in a file.
pub enum Spool {
    Memory(Vec<u8>),
    File { file: File, len: usize },
}

static NAMES: AtomicU64 = AtomicU64::new(0);

/// An anonymous file in `dir`: `O_TMPFILE` where the filesystem has it, otherwise a fresh
/// name that is removed before anything is written.
fn anonymous(dir: &Path) -> io::Result<File> {
    let tmp = OpenOptions::new()
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_TMPFILE | libc::O_CLOEXEC)
        .open(dir);
    match tmp {
        Ok(f) => Ok(f),
        Err(e) if matches!(e.raw_os_error(), Some(libc::EOPNOTSUPP | libc::EISDIR)) => {
            let path = dir.join(format!(
                ".conduit-body-{}-{}",
                std::process::id(),
                NAMES.fetch_add(1, Relaxed)
            ));
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_CLOEXEC)
                .open(&path)?;
            std::fs::remove_file(&path)?;
            Ok(f)
        }
        Err(e) => Err(e),
    }
}

impl Spool {
    pub fn new(capacity: usize) -> Spool {
        Spool::Memory(Vec::with_capacity(capacity))
    }

    pub fn len(&self) -> usize {
        match self {
            Spool::Memory(v) => v.len(),
            Spool::File { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn in_file(&self) -> bool {
        matches!(self, Spool::File { .. })
    }

    /// Add `chunk`, moving everything to a file in `dir` once more than `memory` is held.
    pub fn push(&mut self, chunk: &[u8], memory: Option<u64>, dir: &Path) -> io::Result<()> {
        match self {
            Spool::Memory(v) => {
                if memory.is_some_and(|m| (v.len() + chunk.len()) as u64 > m) {
                    let mut file = anonymous(dir)?;
                    file.write_all(v)?;
                    file.write_all(chunk)?;
                    let len = v.len() + chunk.len();
                    *self = Spool::File { file, len };
                } else {
                    v.extend_from_slice(chunk);
                }
            }
            Spool::File { file, len } => {
                file.write_all(chunk)?;
                *len += chunk.len();
            }
        }
        Ok(())
    }

    /// The body as one buffer: the memory itself, or the file mapped.
    pub fn into_bytes(self) -> io::Result<Bytes> {
        match self {
            Spool::Memory(v) => Ok(Bytes::from(v)),
            Spool::File { len: 0, .. } => Ok(Bytes::new()),
            Spool::File { file, len } => {
                // SAFETY: a fresh read-only private mapping of a file only this process can
                // reach (anonymous or already unlinked), never written or truncated again,
                // so the pages stay valid for the mapping's life; it is unmapped on drop.
                let ptr = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        len,
                        libc::PROT_READ,
                        libc::MAP_PRIVATE,
                        file.as_raw_fd(),
                        0,
                    )
                };
                if ptr == libc::MAP_FAILED {
                    return Err(io::Error::last_os_error());
                }
                // The mapping keeps the file's pages; the descriptor can go.
                drop(file);
                Ok(Bytes::from_owner(Mapped {
                    ptr: ptr.cast(),
                    len,
                }))
            }
        }
    }
}

/// A read-only mapping, unmapped when the last [Bytes] over it is dropped.
struct Mapped {
    ptr: *const u8,
    len: usize,
}

// SAFETY: the mapping is read-only and owned by this value alone.
unsafe impl Send for Mapped {}
unsafe impl Sync for Mapped {}

impl AsRef<[u8]> for Mapped {
    fn as_ref(&self) -> &[u8] {
        // SAFETY: `ptr` maps `len` readable bytes until drop.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: unmaps exactly the region mmap returned, once.
        unsafe { libc::munmap(self.ptr as *mut libc::c_void, self.len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("conduit-spool-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn stays_in_memory_up_to_the_limit() {
        let d = dir();
        let mut s = Spool::new(0);
        s.push(b"abc", Some(4), &d).unwrap();
        s.push(b"d", Some(4), &d).unwrap();
        assert!(!s.in_file());
        assert_eq!(&s.into_bytes().unwrap()[..], b"abcd");
        let mut s = Spool::new(0);
        s.push(&[7; 100], None, &d).unwrap();
        assert!(!s.in_file(), "no limit: memory");
    }

    #[test]
    fn moves_to_an_unlinked_file_and_maps_it() {
        let d = dir();
        let mut s = Spool::new(0);
        let mut want = Vec::new();
        for i in 0..300u32 {
            let chunk: Vec<u8> = (0..1000).map(|j| (i * 7 + j) as u8).collect();
            s.push(&chunk, Some(4096), &d).unwrap();
            want.extend_from_slice(&chunk);
        }
        assert!(s.in_file());
        assert_eq!(s.len(), 300_000);
        // Nothing with a name is left in the directory.
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        let b = s.into_bytes().unwrap();
        let copy = b.clone();
        drop(b);
        assert_eq!(&copy[..], &want[..]);
        assert_eq!(&copy.slice(1000..1003)[..], &want[1000..1003]);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_missing_directory_is_an_error() {
        let mut s = Spool::new(0);
        s.push(b"ab", Some(1), Path::new("/nonexistent/conduit"))
            .unwrap_err();
    }
}
