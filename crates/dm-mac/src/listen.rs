//! Messages of the browser add-on's host (`dm-host/src/app/macos.rs`).
use dm_api::browser::{socket_path, MAX_MESSAGE, REFUSED};
use std::io::{Read, Result, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

/// The host sends all of a message at once, so one after the other is quick enough.
const PATIENCE: Duration = Duration::from_secs(1);

/// Only for the one that holds the engine's lock on the folder: a socket that is there already
/// was left by a crash.
pub fn start(data_dir: &Path, take: impl Fn(&[u8]) -> isize + Send + 'static) -> Result<()> {
    let p = socket_path(data_dir);
    let _ = std::fs::remove_file(&p);
    let l = UnixListener::bind(&p)?;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
    std::thread::Builder::new()
        .name("browser".into())
        .spawn(move || {
            for s in l.incoming() {
                match s {
                    Ok(s) => drop(serve(s, &take)),
                    // Out of files, most likely.
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            }
        })?;
    Ok(())
}

fn ours(s: &UnixStream) -> bool {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: plain calls; the pointers are to locals.
    unsafe { libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == libc::geteuid() }
}

fn serve(mut s: UnixStream, take: &impl Fn(&[u8]) -> isize) -> Result<()> {
    if !ours(&s) {
        return Ok(());
    }
    s.set_read_timeout(Some(PATIENCE))?;
    s.set_write_timeout(Some(PATIENCE))?;
    let mut n = [0; 4];
    s.read_exact(&mut n)?;
    let n = u32::from_le_bytes(n) as usize;
    let r = match n > MAX_MESSAGE {
        true => REFUSED,
        false => {
            let mut b = vec![0; n];
            s.read_exact(&mut b)?;
            take(&b)
        }
    };
    s.write_all(&[r as u8])
}

/// Whether another copy of the program answers, which is then asked to show itself if `show`.
pub fn elsewhere(dir: &Path, show: bool) -> bool {
    let m: &[u8] = match show {
        true => br#"{"v":1,"type":"open"}"#,
        false => br#"{"v":1,"type":"ping"}"#,
    };
    let ask = || {
        let mut s = UnixStream::connect(socket_path(dir))?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        s.write_all(&(m.len() as u32).to_le_bytes())?;
        s.write_all(m)?;
        s.read_exact(&mut [0])
    };
    // The other one may be starting at this moment.
    (0..10).any(|n| {
        std::thread::sleep(Duration::from_millis(100 * u64::from(n > 0)));
        ask().is_ok()
    })
}
