//! Torrents. aria2c, a program of its own, exchanges the data with others; this keeps it in hand.
//! See `docs/TORRENTS.md`.
use crate::assemble::{assemble_video, Trouble};
use crate::download::Outcome;
use crate::metainfo::{self, Meta};
use crate::proc;
use crate::state::{Env, Shared};
use crate::store::{self, patient, Ready};
use crate::util::{disk_err, lock, now_ms};
use crate::video::Limit;
use crate::winfs;
use crate::ytdlp::{environment, proxy_url, real_file};
use dm_api::*;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TICK: Duration = Duration::from_millis(50);
const SAVE_EVERY: Duration = Duration::from_secs(5);
/// It reports every second, whether anything happens or not.
const SILENCE: Duration = Duration::from_secs(120);
const MAX_LINE: usize = 4096;
/// Others get some while the download runs, but not the whole line.
const UPLOAD: u64 = 512 * 1024;
/// The `.torrent` in the download's folder. It stays, to download again.
pub const META: &str = "meta.torrent";
/// List of the finished files, `<this>.json`: all that EyeDM may ever delete in a finished folder.
pub const LIST: &str = "files";
/// What is finished gets this name, whatever the torrent calls it.
const DONE: &str = "done";

pub fn folder(download: &Path) -> PathBuf {
    download.join("torrent")
}

/// Beside our own program. On a Mac also a copy the user has installed, for a build without one.
fn tool(env: &Env) -> Result<PathBuf, EngineError> {
    let found = match &env.aria2c {
        Some(p) => real_file(p),
        None => {
            let own = std::env::current_exe().ok();
            let own = own.as_deref().and_then(Path::parent);
            #[cfg(windows)]
            let all = own.map(|d| d.join("tools").join("aria2c.exe"));
            #[cfg(not(windows))]
            let all = own
                .map(|d| d.join("aria2c"))
                .into_iter()
                .chain(crate::ytdlp::USUAL.map(|d| Path::new(d).join("aria2c")));
            all.into_iter().find_map(|p| real_file(&p))
        }
    };
    found.ok_or(EngineError::Torrent(TorrentError::ToolMissing))
}

/// `what` and its options go through stdin, where nobody can read them in the list of processes.
fn spawn(
    env: &Env,
    dir: &Path,
    tmp: &Path,
    args: &[String],
    what: &str,
    options: &[String],
) -> Result<(proc::Tree, fs::File, fs::File), EngineError> {
    let exe = tool(env)?;
    let mut all: Vec<OsString> = [
        "--no-conf",
        "--no-netrc",
        "--input-file=-",
        "--summary-interval=1",
        "--show-console-readout=false",
        "--human-readable=false",
        "--enable-color=false",
        "--console-log-level=error",
        "--file-allocation=none",
        "--auto-save-interval=5",
        "--follow-torrent=false",
        // Not a sharing program: it ends when everything is there.
        "--seed-time=0",
        "--bt-remove-unselected-file=true",
        // Without it, a torrent that names no tracker would find nobody the first time.
        "--dht-entry-point=dht.transmissionbt.com:6881",
    ]
    .map(Into::into)
    .into();
    let mut dht = OsString::from("--dht-file-path=");
    dht.push(&env.dht);
    all.push(dht);
    all.extend(args.iter().map(Into::into));
    let mut input = format!("{what}\n");
    let proxy = env.proxy().map(|p| format!("all-proxy={}", proxy_url(&p)));
    for o in options.iter().chain(&proxy) {
        input += &format!(" {o}\n");
    }
    proc::spawn(&exe, &all, dir, &environment(tmp), input.into_bytes()).map_err(|e| {
        match e.kind() {
            io::ErrorKind::NotFound => EngineError::Torrent(TorrentError::ToolMissing),
            _ => disk_err(&e),
        }
    })
}

/// What it says every second.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct News {
    have: u64,
    total: u64,
    /// Everything is there.
    complete: bool,
    others: u8,
    rate: u64,
}

#[derive(Clone, Copy, Default)]
struct Heard {
    /// Of any kind; a sign of life.
    lines: u64,
    count: u64,
    news: News,
}

/// "[#2089b0 400896B/33816576B(1%) CN:1 SD:5 DL:115712B ETA:4m]"
fn read_line(l: &str) -> Option<News> {
    // On Windows it clears the line first.
    let l = l.rsplit('\r').next()?.strip_prefix("[#")?;
    // "] [Checksum:…" can follow.
    let mut words = l.split_once(']')?.0.split(' ').skip(1);
    let bytes = |s: &str| s.strip_suffix('B')?.parse::<u64>().ok();
    let mut n = News::default();
    let amount = words.next()?;
    if amount.starts_with("SEED(") {
        n.complete = true;
    } else {
        let (have, total) = amount.split('(').next()?.split_once('/')?;
        (n.have, n.total) = (bytes(have)?, bytes(total)?);
    }
    for w in words {
        if let Some(c) = w.strip_prefix("CN:") {
            n.others = c.parse::<u64>().ok()?.min(255) as u8;
        } else if let Some(r) = w.strip_prefix("DL:") {
            n.rate = bytes(r)?;
        }
    }
    Some(n)
}

/// Its own numbers. Its words may hold addresses that are nobody's business.
fn meaning(code: u32) -> EngineError {
    match code {
        9 => EngineError::DiskFull,
        15..=18 => EngineError::Io("aria2c cannot write its files".into()),
        25..=27 => EngineError::Torrent(TorrentError::NotATorrent),
        n => EngineError::Io(format!("aria2c ended with code {n}")),
    }
}

// ---- before the download ----

pub fn describe(env: &Env, data: Vec<u8>) -> Result<TorrentInfo, EngineError> {
    let m = metainfo::read(&data)?;
    let largest = m.files.iter().max_by_key(|f| f.size);
    let (category, suggested_dir) =
        crate::settings::categorize(&env.settings(), largest.map_or("", |f| &f.path));
    Ok(TorrentInfo {
        name: file_name(&m),
        url: metainfo::address(&m.hash),
        files: m.files,
        data,
        category,
        suggested_dir,
    })
}

pub fn file_name(m: &Meta) -> String {
    crate::filename::sanitize(&m.name.replace(['/', '\\'], "_")).unwrap_or_else(|| "torrent".into())
}

/// Until somebody who has it has been found, however long that takes, or `cancel` is set.
pub fn probe(
    env: &Env,
    source: TorrentSource,
    work: &Path,
    cancel: &AtomicBool,
) -> Result<TorrentInfo, EngineError> {
    let m = match source {
        TorrentSource::File(data) => return describe(env, data),
        TorrentSource::Magnet(m) => metainfo::magnet(&m)?,
    };
    let stop = || cancel.load(Ordering::Acquire);
    let (dir, tmp) = (work.join("files"), work.join("tmp"));
    for d in [&dir, &tmp] {
        fs::create_dir_all(d).map_err(|e| disk_err(&e))?;
    }
    let args = ["--bt-metadata-only=true", "--bt-save-metadata=true"].map(String::from);
    let (tree, out, err) = spawn(env, &dir, &tmp, &args, &m.uri, &[])?;
    let io = |e: io::Error| EngineError::Io(e.to_string());
    let out = proc::read_lines(out, MAX_LINE, |_| {}).map_err(io)?;
    let err = proc::read_lines(err, MAX_LINE, |_| {}).map_err(io)?;
    let code = loop {
        match tree.exit_code() {
            Some(c) => break c,
            None if stop() => return Err(EngineError::Timeout),
            None => std::thread::sleep(TICK),
        }
    };
    tree.kill();
    let _ = (out.finish(), err.finish());
    if code != 0 {
        return Err(meaning(code));
    }
    // On Windows it can fail to give the file its last name, so any name will do.
    let file = fs::read_dir(&dir).map_err(|e| disk_err(&e))?.flatten();
    let file = file.map(|e| e.path()).find(|p| p.is_file());
    let file = file.ok_or(EngineError::Torrent(TorrentError::NotATorrent))?;
    let small = fs::metadata(&file).is_ok_and(|m| m.len() <= metainfo::MAX_TORRENT as u64);
    if !small {
        return Err(EngineError::Torrent(TorrentError::NotATorrent));
    }
    let data = patient(|| fs::read(&file)).map_err(|e| disk_err(&e))?;
    let info = describe(env, data)?;
    match info.url == metainfo::address(&m.hash) {
        true => Ok(info),
        false => Err(EngineError::DataMismatch),
    }
}

// ---- the download ----

enum End {
    Stopped,
    Again,
    /// The second: worth another try.
    Fault(EngineError, bool),
}
impl From<EngineError> for End {
    fn from(e: EngineError) -> Self {
        End::Fault(e, false)
    }
}
impl From<io::Error> for End {
    fn from(e: io::Error) -> Self {
        End::Fault(disk_err(&e), false)
    }
}

struct Run<'a> {
    s: &'a Shared,
    env: &'a Arc<Env>,
    stop: &'a AtomicBool,
    report: &'a dyn Fn(Status),
    last: Option<Status>,
    work: PathBuf,
    /// What is on the disk has been flushed: no crash and no power cut since.
    trusted: bool,
}

pub fn run(s: &Shared, env: &Arc<Env>, stop: &AtomicBool, report: &dyn Fn(Status)) -> Outcome {
    let mut r = Run {
        s,
        env,
        stop,
        report,
        last: None,
        work: folder(&s.folder),
        trusted: std::mem::replace(&mut lock(&s.core).rec.clean, false),
    };
    let out = r.go();
    {
        let mut c = lock(&s.core);
        (c.rate, c.others) = (0, 0);
        c.rec.clean |= r.trusted;
    }
    let _ = s.save();
    out
}

impl Run<'_> {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn status(&mut self, s: Status) {
        if self.last.as_ref() != Some(&s) {
            (self.report)(s.clone());
            self.last = Some(s);
        }
    }

    fn bytes(&self) -> u64 {
        lock(&self.s.core).amount().0
    }

    fn go(&mut self) -> Outcome {
        self.status(Status::Connecting);
        {
            let mut c = lock(&self.s.core);
            c.rec.last_try = Some(now_ms());
            (c.received, c.rate) = (0, 0);
        }
        let (mut failures, mut restarts) = (0, 0);
        loop {
            if self.stopped() {
                return Outcome::Stopped;
            }
            if lock(&self.s.core).rec.ready().is_some() {
                self.status(Status::Assembling);
                match assemble_video(self.s, &self.work, &|| self.stopped()) {
                    Ok(()) => return Outcome::Complete,
                    Err(Trouble::Stopped) => return Outcome::Stopped,
                    Err(Trouble::Failed(e)) => return Outcome::Failed(e),
                    // Somebody has deleted it.
                    Err(Trouble::Lost) if restarts == 0 => restarts = 1,
                    Err(Trouble::Lost) => return Outcome::Failed(EngineError::DataMismatch),
                }
            }
            let before = self.bytes();
            let (error, again) = match self.attempt() {
                Ok(()) | Err(End::Again) => continue,
                Err(End::Stopped) => return Outcome::Stopped,
                Err(End::Fault(e, again)) => (e, again),
            };
            if self.stopped() {
                return Outcome::Stopped;
            }
            let settings = self.env.settings();
            failures = if self.bytes() > before {
                1
            } else {
                failures + 1
            };
            if !again || failures > settings.max_retries {
                return Outcome::Failed(error);
            }
            let wait = Duration::from_secs(settings.retry_delay_secs as u64);
            self.status(Status::WaitingRetry {
                at: now_ms().saturating_add(wait.as_millis() as i64),
            });
            let t0 = Instant::now();
            while t0.elapsed() < wait && !self.stopped() {
                std::thread::sleep(TICK);
            }
            self.status(Status::Connecting);
        }
    }

    fn limit(&self) -> Limit {
        let running = self.env.running.load(Ordering::Relaxed);
        let own = lock(&self.s.core).rec.speed_limit;
        Limit::new(own, self.env.settings().speed_limit, running)
    }

    /// One run of aria2c. `Ok` when everything is there and on record.
    fn attempt(&mut self) -> Result<(), End> {
        let files = self.work.join("files");
        if fs::symlink_metadata(self.work.join(DONE)).is_ok() {
            // Cut off just before that was on record.
            return self.record();
        }
        let meta = self.s.folder.join(META);
        let tmp = self.work.join("tmp");
        for d in [&files, &tmp] {
            fs::create_dir_all(d)?;
        }
        let chosen = {
            let c = lock(&self.s.core);
            let t = c.rec.torrent.as_ref();
            let (have, size) = t.map_or((0, None), |t| (t.bytes, t.size));
            let size = size.unwrap_or(0);
            let left = size.saturating_sub(have);
            if !store::room_for(&self.work, left, &c.rec.dir, size, 0) {
                return Err(EngineError::DiskFull.into());
            }
            t.and_then(|t| t.files.clone())
        };
        // Beside its files it keeps a note of what it has. Without that, or after a power cut,
        // it looks at everything again.
        let (data, notes) = contents(&files)?;
        let mut options = vec![];
        if !data.is_empty() && !(self.trusted && notes) {
            options.extend(["check-integrity=true", "allow-overwrite=true"].map(String::from));
        }
        if let Some(n) = chosen {
            let n: Vec<String> = n.iter().map(u32::to_string).collect();
            options.push(format!("select-file={}", n.join(",")));
        }
        let limit = self.limit();
        let mut args = vec![format!(
            "--max-overall-upload-limit={}",
            limit.now.map_or(UPLOAD, |n| n.min(UPLOAD))
        )];
        args.extend(
            limit
                .now
                .map(|n| format!("--max-overall-download-limit={n}")),
        );
        self.trusted = false;
        // On record before anything is written.
        self.s.save()?;
        if !meta.is_file() {
            return Err(EngineError::StateCorrupt.into());
        }
        self.status(Status::Connecting);
        let what = format!("../../{META}");
        let (tree, out, err) = spawn(self.env, &files, &tmp, &args, &what, &options)?;
        let heard = Arc::new(Mutex::new(Heard::default()));
        let io = |e: io::Error| EngineError::Io(e.to_string());
        let h = heard.clone();
        let out = proc::read_lines(out, MAX_LINE, move |l| {
            let mut h = lock(&h);
            h.lines += 1;
            if let Some(n) = read_line(l) {
                (h.count, h.news) = (h.count + 1, n);
            }
        })
        .map_err(io)?;
        let err = proc::read_lines(err, MAX_LINE, |_| {}).map_err(io)?;
        let r = self.watch(&tree, &heard, limit);
        let all_gone = tree.kill();
        let _ = (out.finish(), err.finish());
        // Nothing writes any more. What is flushed now is there after a power cut too.
        self.trusted = all_gone && flush(&files).is_ok();
        let code = r?;
        if code != 0 {
            // A line that is down, a name that is not found and the like.
            let again = matches!(code, 1 | 2 | 6 | 7 | 19);
            return Err(End::Fault(meaning(code), again));
        }
        if !all_gone {
            return Err(EngineError::Io("aria2c did not end".into()).into());
        }
        self.gather(&files)?;
        self.record()
    }

    fn watch(&mut self, tree: &proc::Tree, heard: &Mutex<Heard>, limit: Limit) -> Result<u32, End> {
        let started = Instant::now();
        let (mut before, mut alive) = (Heard::default(), started);
        let (mut told, mut saved) = (started, started);
        let mut other_speed: Option<Instant> = None;
        loop {
            if self.stopped() {
                return Err(End::Stopped);
            }
            if let Some(code) = tree.exit_code() {
                return Ok(code);
            }
            let now = Instant::now();
            let h = *lock(heard);
            if h.count != before.count {
                // The other downloads have to make do with the rest of the common limit.
                let secs = now.duration_since(told).as_secs_f64().min(2.0);
                let got = (h.news.rate as f64 * secs) as u64;
                told = now;
                self.env.global.charge(got);
                self.take(h.news, got);
            }
            if h.lines != before.lines {
                (before, alive) = (h, now);
            } else if now.duration_since(alive) > SILENCE {
                return Err(End::Fault(EngineError::Timeout, true));
            }
            if now.duration_since(saved) >= SAVE_EVERY {
                saved = now;
                self.s.save()?;
            }
            let new = self.limit();
            match limit.patience(&new, now.duration_since(started)) {
                Some(p) => {
                    if now.duration_since(*other_speed.get_or_insert(now)) >= p {
                        return Err(End::Again);
                    }
                }
                None => other_speed = None,
            }
            std::thread::sleep(TICK);
        }
    }

    fn take(&mut self, n: News, got: u64) {
        {
            let mut c = lock(&self.s.core);
            c.received += got;
            (c.rate, c.others) = (n.rate, n.others);
            c.rec.resumable = Some(true);
            if let Some(t) = &mut c.rec.torrent {
                if n.complete {
                    t.bytes = t.size.unwrap_or(t.bytes);
                } else if n.total > 0 {
                    // It counts whole pieces, also where only a part of one was asked for.
                    (t.bytes, t.size) = (n.have, Some(n.total));
                }
            }
        }
        if n.rate > 0 {
            self.status(Status::Downloading);
        }
    }

    /// Gives what has come its fixed name, after writing down what belongs to it.
    fn gather(&self, files: &Path) -> Result<(), End> {
        let (mut data, _) = contents(files)?;
        let (Some(top), true) = (data.pop(), data.is_empty()) else {
            return Err(EngineError::Io("aria2c left no single result".into()).into());
        };
        let mut list = vec![];
        for (p, _) in store::files_in(&top)? {
            let rel = p.strip_prefix(&top).ok().and_then(Path::to_str);
            // One that cannot be written down is left alone later.
            list.extend(rel.map(|r| r.replace('\\', "/")));
        }
        store::write_json(&self.s.folder, LIST, &list)?;
        store::move_patiently(&top, &self.work.join(DONE))?;
        Ok(())
    }

    fn record(&mut self) -> Result<(), End> {
        let len = store::size_of(&self.work.join(DONE))?;
        let mut c = lock(&self.s.core);
        if let Some(t) = &mut c.rec.torrent {
            (t.bytes, t.size) = (len, Some(len));
            t.ready = Some(Ready {
                name: DONE.into(),
                len,
            });
        }
        drop(c);
        self.s.save()?;
        Ok(())
    }
}

/// What aria2c has put into its folder, and whether its notes are there.
fn contents(dir: &Path) -> io::Result<(Vec<PathBuf>, bool)> {
    let mut all = vec![];
    for e in fs::read_dir(dir)? {
        all.push(e?.path());
    }
    let is_note = |p: &PathBuf| {
        // The torrent itself may be called that.
        let own = p.to_str().and_then(|s| s.strip_suffix(".aria2"));
        own.is_some_and(|o| all.iter().any(|p| p == Path::new(o)))
    };
    let (notes, data): (Vec<_>, Vec<_>) = all.iter().cloned().partition(is_note);
    Ok((data, !notes.is_empty()))
}

fn flush(dir: &Path) -> io::Result<()> {
    for (p, _) in store::files_in(dir)? {
        patient(|| winfs::sync(&OpenOptions::new().write(true).open(&p)?))?;
    }
    Ok(())
}

// ---- afterwards ----

/// Deletes a finished download, but nothing that anybody else has put into its folder.
pub fn delete_finished(finished: &Path, download: &Path) -> io::Result<()> {
    match fs::symlink_metadata(finished) {
        Ok(m) if m.is_dir() => {}
        _ => return store::remove_if_there(finished),
    }
    let store::Loaded::Ok(list) = store::read_json(download, LIST, |_: &Vec<String>| true) else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let root = fs::canonicalize(finished)?;
    let mut dirs = BTreeSet::from([finished.to_path_buf()]);
    for rel in &list {
        let rel = Path::new(rel);
        if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            continue;
        }
        let p = finished.join(rel);
        // Not through a link that somebody has put in the place of a folder.
        let inside = p.parent().and_then(|d| fs::canonicalize(d).ok());
        if inside.is_some_and(|d| d.starts_with(&root)) {
            store::remove_if_there(&p)?;
            let up = p.ancestors().skip(1);
            dirs.extend(up.take_while(|d| *d != finished).map(Path::to_path_buf));
        }
    }
    // A folder comes after the one it is in. Those that still hold something stay.
    for d in dirs.iter().rev() {
        let only_the_finder = fs::read_dir(d)
            .is_ok_and(|mut l| l.all(|e| e.is_ok_and(|e| e.file_name() == ".DS_Store")));
        if only_the_finder {
            let _ = store::remove_if_there(&d.join(".DS_Store"));
            let _ = patient(|| fs::remove_dir(d));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::testutil::TempDir;

    /// As aria2c 1.37.0 writes them on a Mac and, with the empty line before, on Windows.
    #[test]
    fn lines() {
        let n = |have, total, others, rate| News {
            have,
            total,
            complete: false,
            others,
            rate,
        };
        for (l, want) in [
            ("[#f9e057 0B/0B CN:1 SD:0 DL:0B]", n(0, 0, 1, 0)),
            (
                "[#008813 1605632B/12700100B(12%) CN:1 SD:1 DL:777545B ETA:14s]",
                n(1605632, 12700100, 1, 777545),
            ),
            (
                "\r        \r[#008813 5B/12B(41%) CN:900 SD:1 DL:7B UL:5B(12B) ETA:1h2m3s]",
                n(5, 12, 255, 7),
            ),
            (
                "[#008813 0B/12B(0%) CN:0] [Checksum:#008813 5B/12B(41%)]",
                n(0, 12, 0, 0),
            ),
        ] {
            assert_eq!(read_line(l), Some(want), "{l}");
        }
        let end = read_line("[#7c1fd5 SEED(0.0) CN:4 SD:0]").unwrap();
        assert!(end.complete && end.others == 4);
        for l in [
            "",
            "FILE: /x/[#008813 5B/12B(41%) CN:1]",
            "[#008813 5KiB/12B CN:1]",
            "[#",
            "[DL:0B][#a 1B/2B]",
        ] {
            assert_eq!(read_line(l), None, "{l}");
        }
    }

    #[test]
    fn whose_files() {
        let d = TempDir::new();
        let mk = |n: &str| fs::write(d.path().join(n), "x").unwrap();
        let look = || {
            let (v, notes) = contents(d.path()).unwrap();
            let v: Vec<_> = v
                .iter()
                .map(|p| p.file_name().unwrap().to_owned())
                .collect();
            (v, notes)
        };
        mk("a.aria2");
        assert_eq!(look(), (vec!["a.aria2".into()], false));
        mk("a.aria2.aria2");
        assert_eq!(look(), (vec!["a.aria2".into()], true));
        fs::remove_file(d.path().join("a.aria2")).unwrap();
        fs::remove_file(d.path().join("a.aria2.aria2")).unwrap();
        mk("film");
        mk("film.aria2");
        assert_eq!(look(), (vec!["film".into()], true));
    }

    #[test]
    fn deletes_only_its_own() {
        let d = TempDir::new();
        let (own, out) = (d.path().join("own"), d.path().join("Film"));
        let other = d.path().join("other");
        for p in [&own, &out.join("a/b"), &out.join("c"), &other] {
            fs::create_dir_all(p).unwrap();
        }
        for p in [
            "Film/1",
            "Film/a/b/2",
            "Film/c/3",
            "Film/c/mine",
            "other/4",
            "5",
        ] {
            fs::write(d.path().join(p), "x").unwrap();
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, out.join("link")).unwrap();
        // Without a list nothing is touched.
        assert!(delete_finished(&out, &own).is_err() && out.join("1").exists());
        let list = ["1", "a/b/2", "c/3", "link/4", "../5", "gone", "/etc/none"];
        store::write_json(&own, LIST, &list.map(String::from).to_vec()).unwrap();
        delete_finished(&out, &own).unwrap();
        assert!(!out.join("1").exists() && !out.join("a").exists() && !out.join("c/3").exists());
        assert!(out.join("c/mine").exists());
        assert!(other.join("4").exists() && d.path().join("5").exists());
        fs::remove_file(out.join("c/mine")).unwrap();
        let _ = fs::remove_file(out.join("link"));
        fs::write(out.join(".DS_Store"), "x").unwrap();
        delete_finished(&out, &own).unwrap();
        assert!(!out.exists());
    }
}
