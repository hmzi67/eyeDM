//! The program listens on a socket in its data folder.
use super::*;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};

/// The bundle, from `EyeDM.app/Contents/MacOS/eyedm-host`.
pub fn program(me: &Path) -> Option<PathBuf> {
    let bundle = me.ancestors().nth(3)?;
    (bundle.extension()? == "app").then(|| bundle.to_path_buf())
}

/// A socket that nobody listens on, left by a crash, is refused like a missing one.
pub fn find(dir: &Path) -> Option<UnixStream> {
    UnixStream::connect(socket_path(dir)).ok()
}

/// None = no answer in time, or the program has gone.
pub fn send(mut s: UnixStream, bytes: &[u8], limit: Duration) -> Option<isize> {
    let end = Instant::now() + limit;
    let left = || Some(end.saturating_duration_since(Instant::now())).filter(|d| !d.is_zero());
    let all = [&(bytes.len() as u32).to_le_bytes(), bytes].concat();
    s.set_read_timeout(Some(limit)).ok()?;
    let mut rest = &all[..];
    while !rest.is_empty() {
        s.set_write_timeout(Some(left()?)).ok()?;
        match s.write(rest) {
            Ok(0) => return None,
            Ok(n) => rest = &rest[n..],
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    let mut answer = [0];
    loop {
        // Refused by macOS once the program has answered and closed; then nothing has to wait.
        let _ = s.set_read_timeout(Some(left()?));
        match s.read(&mut answer) {
            Ok(1) => return Some(answer[0].into()),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            _ => return None,
        }
    }
}

/// Launch Services starts it, so it does not belong to the browser and outlives it. Only fixed
/// words and our own paths: nothing the browser said.
pub fn start(bundle: &Path, dev: &Dev) -> Result<(), Problem> {
    let mut c = Command::new("/usr/bin/open");
    c.arg("-g").arg("-a").arg(bundle);
    if dev.data_dir.is_some() {
        // Beside one that uses another folder.
        c.arg("-n");
    }
    c.args(["--args", "--minimized"]);
    if let Some(d) = &dev.data_dir {
        c.arg("--data-dir").arg(d);
    }
    // Our output is the browser's.
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match c.status() {
        Ok(s) if s.success() => Ok(()),
        _ => Err(Problem::NoAnswer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tph-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = std::fs::remove_file(socket_path(&dir));
        dir
    }
    fn place(dir: &Path) -> Place {
        Place {
            exe: "/none/EyeDM.app".into(),
            dev: Dev {
                data_dir: Some(dir.into()),
            },
        }
    }
    /// Answers each message, given with its number, by a byte; None closes without a word.
    fn listen(dir: &Path, f: impl Fn(usize, Vec<u8>) -> Option<u8> + Send + 'static) {
        let l = UnixListener::bind(socket_path(dir)).unwrap();
        std::thread::spawn(move || {
            for (i, s) in l.incoming().enumerate() {
                let mut s = s.unwrap();
                let mut n = [0; 4];
                s.read_exact(&mut n).unwrap();
                let mut b = vec![0; u32::from_le_bytes(n) as usize];
                s.read_exact(&mut b).unwrap();
                if let Some(a) = f(i, b) {
                    let _ = s.write_all(&[a]);
                }
            }
        });
    }
    #[test]
    fn where_the_program_is() {
        let p = |s: &str| program(Path::new(s));
        assert_eq!(
            p("/A b/EyeDM.app/Contents/MacOS/eyedm-host"),
            Some("/A b/EyeDM.app".into())
        );
        assert_eq!(p("/x/target/debug/eyedm-host"), None);
    }
    #[test]
    fn answers() {
        let want = [
            (Some(TAKEN as u8), Ok(())),
            (Some(CLOSING as u8), Err(Problem::Closing)),
            (Some(REFUSED as u8), Err(Problem::Refused)),
            (None, Err(Problem::NoAnswer)),
        ];
        let dir = dir("answers");
        let big = vec![b'x'; MAX_MESSAGE];
        let same = big.clone();
        listen(&dir, move |i, b| {
            assert_eq!(b, same);
            want[i].0
        });
        for (_, r) in want {
            assert_eq!(forward_to(place(&dir), &big), r);
        }
    }
    /// macOS refuses to set a timeout once the other side has closed, even if its answer waits.
    #[test]
    fn a_quick_answer_counts() {
        let dir = dir("quick");
        listen(&dir, |_, _| Some(TAKEN as u8));
        for i in 0..3000 {
            assert_eq!(forward_to(place(&dir), b"{}"), Ok(()), "{i}");
        }
    }
    #[test]
    fn a_socket_left_behind_is_no_program() {
        let dir = dir("stale");
        drop(UnixListener::bind(socket_path(&dir)).unwrap());
        assert!(socket_path(&dir).exists());
        // It goes on to start the program, which is not there.
        assert_eq!(forward_to(place(&dir), b"{}"), Err(Problem::NotInstalled));
    }
    #[test]
    fn a_program_that_hangs_is_asked_once() {
        let dir = dir("hangs");
        let (tx, rx) = std::sync::mpsc::channel();
        listen(&dir, move |_, _| {
            tx.send(()).unwrap();
            std::thread::sleep(Duration::from_secs(20));
            None
        });
        let t0 = Instant::now();
        assert_eq!(forward_to(place(&dir), b"{}"), Err(Problem::NoAnswer));
        assert!(t0.elapsed() < ANSWER_LIMIT + Duration::from_secs(1));
        assert_eq!(rx.try_iter().count(), 1);
    }
}
