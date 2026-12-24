//! Runs a program together with everything it starts, and ends all of it for certain.
use std::fs::File;
use std::io::{self, Read};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

#[cfg_attr(windows, path = "proc/windows.rs")]
#[cfg_attr(target_os = "macos", path = "proc/macos.rs")]
mod sys;
pub use sys::{spawn, Tree};

const POLL: Duration = Duration::from_millis(10);

/// One pipe. Its end does not depend on other programs: one that this program starts at the
/// wrong moment can inherit the writing side and keep it open for as long as it runs.
struct Source {
    pipe: File,
    /// The tree is gone, so what is in the pipe now is all.
    over: Arc<AtomicBool>,
}
impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let over = self.over.load(Ordering::Acquire);
            match sys::ready(&self.pipe) {
                Err(_) => return Ok(0),
                Ok(true) => return self.pipe.read(buf),
                Ok(false) if over => return Ok(0),
                Ok(false) => {}
            }
        }
    }
}

/// A thread that reads one pipe to its end.
pub struct Reader<T> {
    result: Receiver<T>,
    over: Arc<AtomicBool>,
}
impl<T: Send + 'static> Reader<T> {
    fn start(pipe: File, f: impl FnOnce(Source) -> T + Send + 'static) -> io::Result<Self> {
        let (tx, result) = sync_channel(1);
        let over = Arc::new(AtomicBool::new(false));
        let source = Source {
            pipe,
            over: over.clone(),
        };
        std::thread::Builder::new()
            .name("video-output".into())
            .spawn(move || {
                let _ = tx.send(f(source));
            })?;
        Ok(Reader { result, over })
    }
    /// Only for use after the tree is gone.
    pub fn finish(self) -> Option<T> {
        self.over.store(true, Ordering::Release);
        self.result.recv_timeout(Duration::from_secs(10)).ok()
    }
}
impl<T> Drop for Reader<T> {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Release);
    }
}

/// Everything up to `cap` bytes; `None` if there is more.
pub fn read_all(f: File, cap: usize) -> io::Result<Reader<Option<Vec<u8>>>> {
    Reader::start(f, move |f| {
        let mut v = Vec::new();
        let _ = f.take(cap as u64 + 1).read_to_end(&mut v);
        // Dropping the pipe here makes a program that goes on writing fail.
        (v.len() <= cap).then_some(v)
    })
}

/// Calls `on` for each line, of which at most `max` bytes are kept.
pub fn read_lines(
    f: File,
    max: usize,
    mut on: impl FnMut(&str) + Send + 'static,
) -> io::Result<Reader<()>> {
    Reader::start(f, move |mut f| {
        let mut buf = vec![0u8; 16 * 1024];
        let mut line = Vec::new();
        let mut give = |line: &mut Vec<u8>| {
            let s = String::from_utf8_lossy(line);
            let s = s.trim_end_matches('\r');
            if !s.is_empty() {
                on(s);
            }
            line.clear();
        };
        while let Ok(n @ 1..) = f.read(&mut buf) {
            for part in buf[..n].split_inclusive(|b| *b == b'\n') {
                let text = part.strip_suffix(b"\n").unwrap_or(part);
                let room = max.saturating_sub(line.len());
                line.extend_from_slice(&text[..text.len().min(room)]);
                if text.len() < part.len() {
                    give(&mut line);
                }
            }
        }
        give(&mut line);
    })
}
