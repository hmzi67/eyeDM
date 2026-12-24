//! The program leads a process group of its own. macOS has nothing that ends a group together
//! with Tidepull, so a small shell beside it waits for that and does it.
use super::POLL;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Write};
use std::mem::size_of;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// For the whole tree. A page without an end would otherwise fill the memory of the Mac; YouTube
/// with its scripts and films in 4K need a fraction of it.
const MEMORY: u64 = 2 << 30;
const MEMORY_CHECK: Duration = Duration::from_millis(250);

/// Dropping it ends the tree.
pub struct Tree {
    /// Collected only at the very end: until then nobody else can get its number, which is
    /// also that of the group.
    leader: Child,
    guard: Child,
    measured: Mutex<Instant>,
    spent: AtomicBool,
}

fn started(c: &Child) -> libc::pid_t {
    c.id() as libc::pid_t
}

/// Starts `exe` in `dir`, gives it `input` on stdin and returns its stdout and stderr.
pub fn spawn(
    exe: &Path,
    args: &[OsString],
    dir: &Path,
    env: &BTreeMap<&str, OsString>,
    input: Vec<u8>,
) -> io::Result<(Tree, File, File)> {
    // macOS cannot make a pipe that is private from the start. One at a time, so that no tree
    // inherits the pipes of another.
    static ONE: Mutex<()> = Mutex::new(());
    let one = crate::util::lock(&ONE);
    let mut leader = Command::new(exe)
        .args(args)
        .current_dir(dir)
        .env_clear()
        .envs(env)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pipes = (
        leader.stdin.take(),
        leader.stdout.take(),
        leader.stderr.take(),
    );
    // `read` ends when Tidepull does, however that happens. Until nobody is left, as one that is
    // just being started may miss the first.
    let guard = Command::new("/bin/sh")
        .args([
            "-c",
            "read x; while kill -9 -$1; do /bin/sleep 0.05; done",
            "sh",
        ])
        .arg(leader.id().to_string())
        .env_clear()
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    drop(one);
    let guard = match guard {
        Ok(g) => g,
        Err(e) => {
            // SAFETY: a plain call. The leader is not collected yet, so the group is ours.
            unsafe { libc::killpg(started(&leader), libc::SIGKILL) };
            let _ = leader.wait();
            return Err(e);
        }
    };
    let tree = Tree {
        leader,
        guard,
        measured: Mutex::new(Instant::now()),
        spent: AtomicBool::new(false),
    };
    let (Some(mut stdin), Some(out), Some(err)) = pipes else {
        return Err(io::ErrorKind::BrokenPipe.into());
    };
    std::thread::Builder::new()
        .name("video-input".into())
        .spawn(move || {
            // Fails when the program ends without reading everything; nothing is lost then.
            let _ = stdin.write_all(&input);
        })?;
    Ok((tree, OwnedFd::from(out).into(), OwnedFd::from(err).into()))
}

impl Tree {
    /// The exit code of the first process, once it has ended.
    pub fn exit_code(&self) -> Option<u32> {
        self.measure();
        self.code()
    }

    fn code(&self) -> Option<u32> {
        // SAFETY: the structure is plain data, and a child of ours is asked for without
        // collecting it.
        unsafe {
            let mut i: libc::siginfo_t = std::mem::zeroed();
            let how = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
            let r = libc::waitid(libc::P_PID, self.leader.id(), &mut i, how);
            if r != 0 || i.si_pid == 0 {
                return None;
            }
            Some(match i.si_code {
                libc::CLD_EXITED => i.si_status() as u32 & 0xFF,
                _ => 128 + i.si_status() as u32,
            })
        }
    }

    /// The processes of the group that still run. `None` if the system does not tell.
    fn members(&self) -> Option<Vec<libc::pid_t>> {
        const PGRP_ONLY: u32 = 2;
        const ZOMBIE: u32 = 5;
        let mut all = vec![0 as libc::pid_t; 1024];
        // SAFETY: the buffers have the sizes we say, and the structure is plain data.
        unsafe {
            let n = libc::proc_listpids(
                PGRP_ONLY,
                self.leader.id(),
                all.as_mut_ptr().cast(),
                size_of_val(&all[..]) as i32,
            );
            if n < 0 {
                return None;
            }
            all.truncate(n as usize / size_of::<libc::pid_t>());
            all.retain(|p| {
                let mut i: libc::proc_bsdinfo = std::mem::zeroed();
                let size = size_of::<libc::proc_bsdinfo>() as i32;
                let to = (&raw mut i).cast();
                *p > 0
                    && libc::proc_pidinfo(*p, libc::PROC_PIDTBSDINFO, 0, to, size) == size
                    && i.pbi_status != ZOMBIE
            });
        }
        Some(all)
    }

    /// Processes of the tree that still exist.
    pub fn alive(&self) -> u32 {
        let leader = started(&self.leader);
        // It disappears from the list a moment before its exit code can be had.
        let others = self.members().map(|mut m| {
            m.retain(|p| *p != leader);
            m.len() as u32
        });
        others.map_or(u32::MAX, |n| n + u32::from(self.code().is_none()))
    }

    /// macOS has no limit for a whole tree, so everybody who waits for its end looks after it.
    fn measure(&self) {
        {
            let mut last = crate::util::lock(&self.measured);
            if last.elapsed() < MEMORY_CHECK {
                return;
            }
            *last = Instant::now();
        }
        let used = |p: &libc::pid_t| {
            // SAFETY: the structure is plain data of the version we ask for.
            unsafe {
                let mut i: libc::rusage_info_v2 = std::mem::zeroed();
                let r = libc::proc_pid_rusage(*p, libc::RUSAGE_INFO_V2, (&raw mut i).cast());
                if r == 0 {
                    i.ri_phys_footprint
                } else {
                    0
                }
            }
        };
        let all: u64 = self.members().iter().flatten().map(used).sum();
        if all > MEMORY {
            self.spent.store(true, Ordering::Release);
            self.end();
        }
    }

    /// Did the tree want more memory than it may have?
    pub fn memory_spent(&self) -> bool {
        self.spent.load(Ordering::Acquire)
    }

    fn end(&self) {
        // SAFETY: a plain call. The leader is not collected yet, so the group is ours.
        unsafe { libc::killpg(started(&self.leader), libc::SIGKILL) };
    }

    /// Waits for the end of all processes. `false` if some are left.
    pub fn wait_gone(&self, limit: Duration) -> bool {
        let t0 = Instant::now();
        while self.alive() != 0 {
            if t0.elapsed() > limit {
                return false;
            }
            std::thread::sleep(POLL);
        }
        true
    }

    /// Ends every process of the tree and waits until they are gone.
    pub fn kill(&self) -> bool {
        let t0 = Instant::now();
        loop {
            // Again each time: one that was just being started may have missed it.
            self.end();
            if self.wait_gone(Duration::from_millis(200)) {
                return true;
            }
            if t0.elapsed() > Duration::from_secs(8) {
                return false;
            }
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        // First the guard, which would otherwise use the number when it belongs to somebody else.
        let gone = self.kill();
        let _ = self.guard.kill();
        let _ = self.guard.wait();
        if gone {
            let _ = self.leader.wait();
        }
    }
}

/// Would a read return at once? Waits a moment for that. Also true at the end.
pub fn ready(pipe: &File) -> io::Result<bool> {
    crate::winfs::wait_readable(pipe.as_raw_fd(), POLL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::{read_all, read_lines};
    use crate::util::testutil::TempDir;

    fn sh(line: &str) -> (Tree, File, File) {
        let env = BTreeMap::from([("PATH", "/usr/bin:/bin".into()), ("TIDE", "pull é".into())]);
        let args = ["-c", line].map(OsString::from);
        spawn(
            Path::new("/bin/sh"),
            &args,
            &std::env::temp_dir(),
            &env,
            vec![],
        )
        .unwrap()
    }

    #[test]
    fn output_code_and_environment() {
        let (t, out, err) = sh("env; exit 7");
        assert!(t.wait_gone(Duration::from_secs(20)));
        assert_eq!(t.exit_code(), Some(7));
        // Asking does not use it up.
        assert_eq!(t.exit_code(), Some(7));
        let out = read_all(out, 100_000).unwrap().finish().unwrap().unwrap();
        let out = String::from_utf8_lossy(&out);
        assert!(out.contains("TIDE=pull é"), "{out}");
        // Nothing of ours leaks in.
        assert!(!out.contains("CARGO"), "{out}");
        assert!(read_all(err, 10).unwrap().finish().unwrap().is_some());
    }

    #[test]
    fn the_whole_tree_ends() {
        let (t, out, _err) = sh("sleep 60 & sleep 60 & wait");
        let t0 = Instant::now();
        while t.alive() < 3 {
            assert!(t0.elapsed() < Duration::from_secs(20), "no second process");
            std::thread::sleep(POLL);
        }
        assert_eq!(t.exit_code(), None);
        assert!(t.kill());
        assert_eq!(t.alive(), 0);
        assert!(t.exit_code().is_some_and(|c| c != 0));
        assert!(read_all(out, 1 << 20).unwrap().finish().is_some());
        assert!(t0.elapsed() < Duration::from_secs(30));
    }

    /// The first process is gone, one it started is not.
    #[test]
    fn those_left_behind_end_too() {
        let (t, _out, _err) = sh("sleep 60 & exit 0");
        let t0 = Instant::now();
        while t.exit_code().is_none() {
            assert!(t0.elapsed() < Duration::from_secs(20));
            std::thread::sleep(POLL);
        }
        assert_eq!((t.exit_code(), t.alive()), (Some(0), 1));
        assert!(t.kill());
    }

    /// What the system does with our pipes when Tidepull is killed.
    #[test]
    fn the_guard_ends_the_tree() {
        let (mut t, _out, _err) = sh("sleep 60 & wait");
        drop(t.guard.stdin.take());
        assert!(t.wait_gone(Duration::from_secs(10)));
    }

    #[test]
    fn memory_has_an_end() {
        // perl comes with macOS.
        let run = |mb: u32| {
            let ask =
                format!("exec perl -e '$a = \"x\" x ({mb} << 20); sleep 2; print \"had it\"'");
            let (t, out, _err) = sh(&ask);
            let out = read_all(out, 5_000).unwrap();
            let t0 = Instant::now();
            while t.exit_code().is_none() {
                assert!(t0.elapsed() < Duration::from_secs(60));
                std::thread::sleep(POLL);
            }
            t.kill();
            let had = out.finish().flatten().unwrap() == b"had it";
            assert_eq!(t.memory_spent(), !had);
            had
        };
        assert!(run(300));
        assert!(!run(1500));
    }

    #[test]
    fn capped_output() {
        let (t, out, _err) = sh("while :; do echo 0123456789; done");
        let r = read_all(out, 5_000).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(t.kill());
        assert_eq!(r.finish(), Some(None));
        let (t, out, _err) = sh("echo 0123456789; echo ab");
        let (tx, rx) = std::sync::mpsc::channel();
        let r = read_lines(out, 4, move |l| tx.send(l.to_string()).unwrap()).unwrap();
        assert!(t.wait_gone(Duration::from_secs(20)));
        r.finish().unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), ["0123", "ab"]);
    }

    #[test]
    fn input_arrives_and_may_be_ignored() {
        let d = TempDir::new();
        let env = BTreeMap::new();
        let go = |exe: &str, input: Vec<u8>| spawn(Path::new(exe), &[], d.path(), &env, input);
        let (t, out, _err) = go("/bin/cat", b"all of it".to_vec()).unwrap();
        assert!(t.wait_gone(Duration::from_secs(20)));
        let got = read_all(out, 100).unwrap().finish().flatten().unwrap();
        assert_eq!(got, b"all of it");
        let (t, _out, _err) = go("/usr/bin/true", vec![b'x'; 2 << 20]).unwrap();
        assert!(t.wait_gone(Duration::from_secs(20)));
        let r = go("/no/such/program", vec![]);
        assert_eq!(r.err().unwrap().kind(), io::ErrorKind::NotFound);
    }
}
