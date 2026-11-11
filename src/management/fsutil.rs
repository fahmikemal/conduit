//! Durable file replacement and the cross-process write lock.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// An exclusive `flock` held until dropped. It serializes configuration writers across
/// processes: the running conduit, the CLI and a process taking over in an upgrade.
pub struct WriteLock {
    _file: File,
}

impl WriteLock {
    pub fn acquire(path: &Path, timeout: Duration) -> Result<WriteLock, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("cannot open lock {}: {e}", path.display()))?;
        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: flock on a descriptor we own.
            let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if r == 0 {
                return Ok(WriteLock { _file: file });
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::EWOULDBLOCK) {
                return Err(format!("cannot lock {}: {err}", path.display()));
            }
            if Instant::now() >= deadline {
                return Err("another configuration change is in progress; try again".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

pub fn lock_path(database: &Path) -> PathBuf {
    let mut p = database.as_os_str().to_owned();
    p.push(".lock");
    PathBuf::from(p)
}

/// Replace `path` with `content` so that a crash leaves either the old or the new file:
/// temporary file in the same directory with the old file's mode and owner, fsync, rename,
/// fsync of the directory.
pub fn replace_file(path: &Path, content: &[u8]) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| format!("{} is not a file path", path.display()))?;
    // The live file may be a symlink (e.g. to a checked-out repository): write its target.
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let (dir, name) = if target != path {
        (
            target.parent().unwrap_or(dir).to_path_buf(),
            target.file_name().unwrap_or(name).to_owned(),
        )
    } else {
        (dir.to_path_buf(), name.to_owned())
    };
    let meta = std::fs::metadata(&target).ok();
    let mut tmp_name = std::ffi::OsString::from(".");
    tmp_name.push(&name);
    tmp_name.push(format!(
        ".conduit-{}-{}",
        std::process::id(),
        super::crypto::hex(&super::crypto::random_bytes::<6>())
    ));
    let tmp = dir.join(tmp_name);
    let result = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("cannot create {}: {e}", tmp.display()))?;
        f.write_all(content)
            .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        if let Some(m) = &meta {
            f.set_permissions(std::fs::Permissions::from_mode(m.mode() & 0o7777))
                .map_err(|e| format!("cannot set mode on {}: {e}", tmp.display()))?;
            // Keep the owner when allowed (root); otherwise the file belongs to us anyway.
            // SAFETY: fchown on a descriptor we own.
            unsafe {
                let _ = libc::fchown(f.as_raw_fd(), m.uid(), m.gid());
            }
        }
        f.sync_all()
            .map_err(|e| format!("cannot sync {}: {e}", tmp.display()))?;
        drop(f);
        std::fs::rename(&tmp, dir.join(&name))
            .map_err(|e| format!("cannot replace {}: {e}", target.display()))?;
        File::open(&dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| format!("cannot sync directory {}: {e}", dir.display()))
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("conduit-fsutil-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn replaces_and_keeps_mode() {
        let d = dir("replace");
        let p = d.join("conduit.yaml");
        std::fs::write(&p, "old").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
        replace_file(&p, b"new").unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
        assert_eq!(std::fs::metadata(&p).unwrap().mode() & 0o777, 0o640);
        // No temporary file is left behind.
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn writes_through_symlinks() {
        let d = dir("symlink");
        let real = d.join("real.yaml");
        std::fs::write(&real, "old").unwrap();
        let link = d.join("conduit.yaml");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        replace_file(&link, b"new").unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn lock_is_exclusive() {
        let d = dir("lock");
        let p = d.join("m.db.lock");
        let held = WriteLock::acquire(&p, Duration::from_millis(10)).unwrap();
        // flock locks belong to the open file description: a second open conflicts.
        let e = WriteLock::acquire(&p, Duration::from_millis(50))
            .err()
            .unwrap();
        assert!(e.contains("in progress"), "{e}");
        drop(held);
        WriteLock::acquire(&p, Duration::from_millis(10)).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }
}
