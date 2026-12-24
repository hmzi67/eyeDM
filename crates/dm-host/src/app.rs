//! Finds the running program, or starts the one beside this file, and hands a message over.
use crate::Problem;
use dm_api::browser::*;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(windows)]
#[path = "app/windows.rs"]
mod sys;
#[cfg(target_os = "macos")]
#[path = "app/macos.rs"]
mod sys;

/// The add-on gets its answer within ten seconds of asking, whatever happens. It holds the
/// browser's own download meanwhile.
const LIMIT: Duration = Duration::from_millis(9500);
const ANSWER_LIMIT: Duration = Duration::from_secs(4);
/// With less than this left, a program that is only a little slow would take the message after
/// we have given up, and the browser would download the file as well.
const LEAST: Duration = Duration::from_millis(500);

/// Test aid, never installed: `tidepull-host.dev.json` beside this file.
#[derive(Clone, Deserialize, Default)]
struct Dev {
    data_dir: Option<PathBuf>,
    /// Adds `--no-shell --no-clipboard`.
    #[cfg(windows)]
    #[serde(default)]
    quiet: bool,
}

struct Place {
    exe: PathBuf,
    dev: Dev,
}
impl Place {
    fn find() -> Option<Place> {
        let me = std::env::current_exe().ok()?;
        let dev = std::fs::read(me.with_file_name("tidepull-host.dev.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Some(Place {
            exe: sys::program(&me)?,
            dev,
        })
    }
    fn installed(&self) -> Result<(), Problem> {
        match self.exe.exists() {
            true => Ok(()),
            false => Err(Problem::NotInstalled),
        }
    }
}

pub fn installed() -> Result<(), Problem> {
    Place::find().ok_or(Problem::NotInstalled)?.installed()
}

/// `bytes` is a message that has been checked.
pub fn forward(bytes: &[u8]) -> Result<(), Problem> {
    let p = Place::find().ok_or(Problem::NotInstalled)?;
    forward_to(p, bytes)
}
fn forward_to(p: Place, bytes: &[u8]) -> Result<(), Problem> {
    let t0 = Instant::now();
    let left = || LIMIT.saturating_sub(t0.elapsed());
    let mut started = false;
    while left() > LEAST {
        // Asked for each time: the name can change when the folder is made.
        let dir = p.dev.data_dir.clone().unwrap_or_else(default_data_dir);
        match sys::find(&dir) {
            Some(h) => match sys::send(h, bytes, left().min(ANSWER_LIMIT)) {
                Some(TAKEN) => return Ok(()),
                Some(CLOSING) => return Err(Problem::Closing),
                Some(REFUSED) => return Err(Problem::Refused),
                // It is there but is not ready yet.
                Some(_) => {}
                // It may still take the message later, so sending it again could double it.
                None => return Err(Problem::NoAnswer),
            },
            None if !started => {
                p.installed()?;
                let (exe, dev) = (p.exe.clone(), p.dev.clone());
                // A virus scanner can hold this up for long.
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || tx.send(sys::start(&exe, &dev)));
                rx.recv_timeout(left()).unwrap_or(Err(Problem::NoAnswer))?;
                started = true;
            }
            None => {}
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(Problem::NoAnswer)
}
