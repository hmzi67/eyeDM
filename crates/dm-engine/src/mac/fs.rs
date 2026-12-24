//! The few calls the standard library does not cover, as in `winfs.rs`.
use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn c_path(p: &Path) -> io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn check(r: i32) -> io::Result<()> {
    match r {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// Fails if `to` exists (`std::fs::rename` would overwrite it).
pub fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (f, t) = (c_path(from)?, c_path(to)?);
    // SAFETY: both strings are NUL-terminated and outlive the call.
    let r = check(unsafe { libc::renamex_np(f.as_ptr(), t.as_ptr(), libc::RENAME_EXCL) });
    match r {
        // FAT, exFAT and most network drives.
        Err(e) if matches!(e.raw_os_error(), Some(libc::ENOTSUP | libc::EINVAL)) => {
            move_to_reserved(from, to)
        }
        r => r,
    }
}

/// Takes the free name with an empty file of ours, and replaces that.
fn move_to_reserved(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir(to)?;
        return std::fs::rename(from, to).inspect_err(|_| {
            let _ = std::fs::remove_dir(to);
        });
    }
    std::fs::File::create_new(to)?;
    std::fs::rename(from, to).inspect_err(|_| {
        let _ = std::fs::remove_file(to);
    })
}

/// What is written now reaches the disk before anything written later, which is all that a crash
/// or power cut asks of our own files. `sync_all` empties the cache of the drive as well and
/// takes some 20 ms instead of one.
pub fn sync(f: &std::fs::File) -> io::Result<()> {
    // SAFETY: a plain call on an open file.
    match unsafe { libc::fcntl(f.as_raw_fd(), libc::F_BARRIERFSYNC) } {
        -1 => sync_through(f),
        _ => Ok(()),
    }
}
/// Down to the disk itself, for when the source on another drive is deleted next.
pub fn sync_through(f: &std::fs::File) -> io::Result<()> {
    match f.sync_all() {
        // Some network drives only know the plain call.
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::ENOTSUP | libc::EINVAL | libc::ENOTTY)
            ) =>
        {
            // SAFETY: a plain call on an open file.
            check(unsafe { libc::fsync(f.as_raw_fd()) })
        }
        r => r,
    }
}

pub fn move_replace(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

pub fn already_exists(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::AlreadyExists
}

/// Open files can be moved and deleted here, so nobody ever has to wait for that.
pub fn is_busy(_: &io::Error) -> bool {
    false
}
pub fn is_denied(_: &io::Error) -> bool {
    false
}

/// Names this start of the system, if what was written to `dir` cannot get lost while it lasts.
/// That holds for the system's own drive; another one can be pulled out.
pub fn boot_id(dir: &Path) -> Option<String> {
    if !same_volume(dir, Path::new("/private/var/db")) {
        return None;
    }
    let mut b = [0u8; 64];
    let mut len = b.len();
    // SAFETY: the name is NUL-terminated, and the buffer has the length we say.
    check(unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            b.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    })
    .ok()?;
    let id = std::ffi::CStr::from_bytes_until_nul(&b)
        .ok()?
        .to_str()
        .ok()?;
    (!id.is_empty()).then(|| id.to_string())
}

/// Device and file number.
pub type FileId = (u32, u64);

pub fn file_id(p: &Path) -> io::Result<FileId> {
    let m = std::fs::metadata(p)?;
    Ok((m.dev() as u32, m.ino()))
}

pub fn free_space(dir: &Path) -> Option<u64> {
    let p = c_path(dir).ok()?;
    // SAFETY: valid string, and the structure is plain data.
    unsafe {
        let mut s: libc::statfs = std::mem::zeroed();
        check(libc::statfs(p.as_ptr(), &mut s)).ok()?;
        Some(s.f_bavail.saturating_mul(u64::from(s.f_bsize)))
    }
}

/// In doubt they are not.
pub fn same_volume(a: &Path, b: &Path) -> bool {
    let dev = |p: &Path| std::fs::metadata(p).ok().map(|m| m.dev());
    dev(a).is_some_and(|d| Some(d) == dev(b))
}

/// Lets Gatekeeper treat the file as downloaded. Not every file system can store it.
pub fn mark_from_internet(file: &Path) {
    let secs = crate::util::now_ms() / 1000;
    // As browsers write it: downloaded and not opened yet, when, by whom.
    let v = format!("0081;{secs:08x};EyeDM;");
    let Ok(p) = c_path(file) else { return };
    // SAFETY: valid strings, and the value has the length we say.
    unsafe {
        libc::setxattr(
            p.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            v.as_ptr().cast(),
            v.len(),
            0,
            0,
        );
    }
}

/// The user's Downloads folder. Only looks it up; creates nothing.
pub fn downloads_dir() -> Option<PathBuf> {
    std::env::home_dir().map(|h| h.join("Downloads"))
}

/// Waits until there is something to read, or the other side is closed. `false` if neither.
pub fn wait_readable(fd: RawFd, wait: Duration) -> io::Result<bool> {
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // Rounded up, so a short rest is not a busy loop.
    let ms = wait.as_millis().min(1000) as i32 + 1;
    // SAFETY: one valid entry, and the caller keeps it open during the call.
    match unsafe { libc::poll(&mut p, 1, ms) } {
        0 => Ok(false),
        n if n > 0 => Ok(true),
        _ => match io::Error::last_os_error() {
            e if e.kind() == io::ErrorKind::Interrupted => Ok(false),
            e => Err(e),
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    /// Minutes since local midnight.
    pub minute: u16,
}

pub fn local_time() -> LocalTime {
    let now = (crate::util::now_ms() / 1000) as libc::time_t;
    // SAFETY: the structure is plain data and valid as all-zero, should the call fail.
    let t = unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut t);
        t
    };
    LocalTime {
        year: (t.tm_year + 1900) as u16,
        month: t.tm_mon as u8 + 1,
        day: t.tm_mday as u8,
        minute: (t.tm_hour * 60 + t.tm_min) as u16,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::testutil::TempDir;

    #[test]
    fn move_never_overwrites() {
        let d = TempDir::new();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        for go in [move_no_replace, move_to_reserved] {
            std::fs::write(&a, "new").unwrap();
            std::fs::write(&b, "old").unwrap();
            assert!(already_exists(&go(&a, &b).unwrap_err()));
            assert_eq!(std::fs::read(&b).unwrap(), b"old");
            std::fs::remove_file(&b).unwrap();
            go(&a, &b).unwrap();
            assert_eq!(std::fs::read(&b).unwrap(), b"new");
            assert!(!a.exists());
        }
        std::fs::write(&a, "newer").unwrap();
        move_replace(&a, &b).unwrap();
        assert_eq!(std::fs::read(&b).unwrap(), b"newer");
        // Nothing to move: the name is free again.
        std::fs::remove_file(&b).unwrap();
        assert!(move_to_reserved(&a, &b).is_err() && !b.exists());
    }

    #[test]
    fn lookups() {
        let tmp = std::env::temp_dir();
        assert!(free_space(&tmp).unwrap() > 0);
        assert!(downloads_dir().unwrap().is_absolute());
        assert!(!same_volume(&tmp, Path::new("/dev")));
        assert_eq!(boot_id(&tmp).unwrap().len(), 36);
        assert_eq!(boot_id(&tmp), boot_id(&tmp));
        assert_eq!(boot_id(Path::new("/dev")), None);
        let t = local_time();
        assert!(t.year >= 2026 && (1..=12).contains(&t.month) && t.minute < 1440);
    }
}
