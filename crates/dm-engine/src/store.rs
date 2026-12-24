//! Files in the data folder: atomic writes, backups, validation on load.
use crate::splitter::{Seg, Table};
use crate::util::{disk_err, lock};
use crate::winfs;
use dm_api::{Category, EngineError, QueueInfo, Settings, Status, UnixMs, VideoQuality};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const SCHEMA: u32 = 1;
const MAX_STATE_FILE: u64 = 64 << 20;

/// Retries for a moment while a virus scanner or indexer has the file open.
pub fn patient<T>(mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    for _ in 0..20 {
        match f() {
            Err(e) if winfs::is_busy(&e) || winfs::is_denied(&e) => {
                std::thread::sleep(Duration::from_millis(25));
            }
            r => return r,
        }
    }
    f()
}

pub fn remove_if_there(p: &Path) -> io::Result<()> {
    match patient(|| fs::remove_file(p)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Removes a folder in the data folder with everything in it. Links are not followed.
pub fn remove_dir(p: &Path) -> io::Result<()> {
    match patient(|| fs::remove_dir_all(p)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// All files in it, or the file itself, with their sizes. Links are not followed.
pub fn files_in(p: &Path) -> io::Result<Vec<(PathBuf, u64)>> {
    let (mut out, mut left) = (vec![], vec![p.to_path_buf()]);
    while let Some(p) = left.pop() {
        let m = fs::symlink_metadata(&p)?;
        if m.is_dir() {
            for e in fs::read_dir(&p)? {
                left.push(e?.path());
            }
        } else if m.is_file() {
            out.push((p, m.len()));
        }
    }
    Ok(out)
}

pub fn size_of(p: &Path) -> io::Result<u64> {
    Ok(files_in(p)?.iter().map(|(_, n)| n).sum())
}

/// Removes a file or folder that only we can have made.
pub fn remove_part(p: &Path) -> io::Result<()> {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => remove_dir(p),
        _ => remove_if_there(p),
    }
}

/// A folder can be moved on Windows only when nobody has a file in it open, and virus scanners
/// look at new files.
pub fn move_patiently(from: &Path, to: &Path) -> io::Result<()> {
    let t0 = std::time::Instant::now();
    loop {
        match winfs::move_no_replace(from, to) {
            Err(e)
                if (winfs::is_busy(&e) || winfs::is_denied(&e))
                    && t0.elapsed() < Duration::from_secs(10) =>
            {
                std::thread::sleep(Duration::from_millis(100));
            }
            r => return r,
        }
    }
}

/// Is there room for `left` more bytes in the folder `work`, and then for the whole file of `size`
/// bytes in `dest`? `twice` is what is on both sides for a while when they share a drive.
/// Where the system does not tell, there is.
pub fn room_for(work: &Path, left: u64, dest: &Path, size: u64, twice: u64) -> bool {
    // The folder to save to is made only when the file is finished.
    let there = dest.ancestors().find(|p| p.is_dir()).unwrap_or(dest);
    let room = |p: &Path, n: u64| winfs::free_space(p).is_none_or(|f| f >= n);
    match winfs::same_volume(work, there) {
        true => room(work, left.saturating_add(twice)),
        false => room(work, left) && room(there, size),
    }
}

/// Writes `<name>.json`, keeping the previous version as `<name>.bak`.
pub fn write_json<T: Serialize>(dir: &Path, name: &str, v: &T) -> Result<(), EngineError> {
    write(dir, name, v, true)
}

fn write<T: Serialize>(dir: &Path, name: &str, v: &T, backup: bool) -> Result<(), EngineError> {
    let bytes = serde_json::to_vec(v).map_err(|e| EngineError::Io(e.to_string()))?;
    let main = dir.join(format!("{name}.json"));
    let new = dir.join(format!("{name}.new"));
    let go = || -> io::Result<()> {
        let mut f = patient(|| File::create(&new))?;
        f.write_all(&bytes)?;
        winfs::sync(&f)?;
        drop(f);
        if backup && main.exists() {
            patient(|| fs::copy(&main, dir.join(format!("{name}.bak"))))?;
        }
        patient(|| winfs::move_replace(&new, &main))
    };
    go().map_err(|e| disk_err(&e))
}

pub enum Loaded<T> {
    Ok(T),
    Missing,
    Corrupt,
}

/// Reads `<name>.json`, falling back to `<name>.bak` if it does not parse or `check` fails.
pub fn read_json<T: DeserializeOwned + Serialize>(
    dir: &Path,
    name: &str,
    check: impl Fn(&T) -> bool,
) -> Loaded<T> {
    let read = |ext: &str| -> Result<T, bool> {
        let p = dir.join(format!("{name}.{ext}"));
        match fs::metadata(&p) {
            Ok(m) if m.is_file() && m.len() <= MAX_STATE_FILE => {}
            Ok(_) => return Err(true),
            Err(e) => return Err(e.kind() != io::ErrorKind::NotFound),
        }
        let bytes = patient(|| fs::read(&p)).map_err(|_| true)?;
        serde_json::from_slice(&bytes)
            .ok()
            .filter(|v| check(v))
            .ok_or(true)
    };
    let present = match read("json") {
        Ok(v) => return Loaded::Ok(v),
        Err(present) => present,
    };
    match read("bak") {
        Ok(v) => {
            // Repair now, without copying the bad file over the good backup.
            let _ = write(dir, name, &v, false);
            Loaded::Ok(v)
        }
        Err(bak) if present || bak => Loaded::Corrupt,
        Err(_) => Loaded::Missing,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Existing {
    AutoRename,
    Fail,
    Overwrite,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Assembly {
    pub part: PathBuf,
    /// Segments (from the front of the table) already in the part file, flushed.
    pub done_segs: usize,
    pub len: u64,
    /// Name the part file is about to get.
    pub target: Option<PathBuf>,
    /// Identity of the part file, recorded with `target`. It survives renaming, so after a
    /// crash the file under that name can be told from somebody else's.
    #[serde(default)]
    pub file_id: Option<winfs::FileId>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SegRec {
    pub id: u32,
    pub start: u64,
    pub end: Option<u64>,
    pub synced: u64,
}

/// A piece number and the length of the file up to there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub piece: u64,
    pub len: u64,
    /// Of what followed. The same must follow again when the download goes on from here.
    #[serde(default)]
    pub next: Option<Print>,
}
/// Tells one film from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Print {
    pub len: u32,
    pub hash: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    /// Hash of the site's id.
    pub id: u64,
    pub secs: Option<u64>,
}
/// The finished video in the download's own folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ready {
    pub name: String,
    pub len: u64,
}
/// Only for videos; see `video.rs`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoRec {
    /// Page, streams and the like: DPAPI blob, hex.
    pub page: String,
    /// A `formats::Choice`.
    pub choice: String,
    /// From the description of the video.
    pub expected: Option<u64>,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub size: Option<u64>,
    /// Exact size of each format, to notice when the file on the server changes.
    #[serde(default)]
    pub totals: BTreeMap<String, u64>,
    /// Number of pieces of each format, for the same reason.
    #[serde(default)]
    pub counts: BTreeMap<String, u64>,
    #[serde(default)]
    pub identity: Option<Identity>,
    /// The last marks in each file that comes in pieces. All of it has been flushed.
    #[serde(default)]
    pub trail: BTreeMap<String, Vec<Mark>>,
    /// Flushed length of the other files.
    #[serde(default)]
    pub flushed: BTreeMap<String, u64>,
    /// All formats, complete and flushed, to be joined.
    #[serde(default)]
    pub parts: Option<Vec<Ready>>,
    #[serde(default)]
    pub ready: Option<Ready>,
    /// The formats are plain files, which the engine fetches itself.
    #[serde(default)]
    pub direct: bool,
    /// What the user asked for before anybody knew the formats. Until they are, `choice` only
    /// stands in for one.
    #[serde(default)]
    pub wish: Option<VideoQuality>,
    /// A broadcast that is recorded; see `video/live.rs`.
    #[serde(default)]
    pub live: bool,
    /// Set to end the recording that runs.
    #[serde(skip)]
    pub over: Arc<AtomicBool>,
}

impl VideoRec {
    pub fn reset(&mut self) {
        self.bytes = 0;
        self.size = self.expected;
        self.forget();
        self.parts = None;
        self.ready = None;
    }
    /// What is only of use while the download runs.
    pub fn forget(&mut self) {
        self.totals.clear();
        self.counts.clear();
        self.identity = None;
        self.trail.clear();
        self.flushed.clear();
    }
    fn valid(&self) -> bool {
        let name = |r: &Ready| good_file(&r.name);
        crate::formats::Choice::parse(&self.choice).is_some()
            && self.ready.as_ref().is_none_or(name)
            && self.parts.iter().flatten().all(name)
    }
}

/// Only for torrents; see `torrent.rs`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TorrentRec {
    /// The files the user wants, by aria2c's numbers. None = all.
    pub files: Option<Vec<u32>>,
    /// Of these files.
    pub expected: u64,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub size: Option<u64>,
    #[serde(default)]
    pub ready: Option<Ready>,
}
impl TorrentRec {
    pub fn reset(&mut self) {
        (self.bytes, self.size, self.ready) = (0, Some(self.expected), None);
    }
}

/// "v.mp4" or "v.f137.mp4": a film in a video's own folder.
pub fn good_file(n: &str) -> bool {
    let Some((v, ext)) = n.rsplit_once('.') else {
        return false;
    };
    let plain = |c: char| c.is_ascii_graphic() && !r#"\/:*?"<>|"#.contains(c);
    (v == "v" || v.starts_with("v.f")) && n.chars().all(plain) && crate::formats::known_ext(ext)
}

/// `downloads\<id>\state.json`
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Record {
    pub schema: u32,
    pub id: u64,
    pub url: String,
    pub referer: Option<String>,
    /// DPAPI blob, hex.
    pub credentials: Option<String>,
    /// The browser's cookies: DPAPI blob, hex. Gone once the download is complete.
    #[serde(default)]
    pub cookies: Option<String>,
    /// The browser's own; None = EyeDM's. Gone once the download is complete.
    #[serde(default)]
    pub user_agent: Option<String>,
    pub dir: PathBuf,
    pub file_name: String,
    pub category: Category,
    pub description: String,
    pub existing: Existing,
    pub max_connections: Option<u8>,
    pub speed_limit: Option<u64>,
    pub queue: Option<u32>,
    pub queue_pos: u32,
    pub added: UnixMs,
    pub last_try: Option<UnixMs>,
    pub status: Status,
    pub resumable: Option<bool>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// The server rejects range requests outright.
    pub no_range: bool,
    /// The address was replaced and nothing from the new one has been compared yet.
    #[serde(default)]
    pub refreshed: bool,
    /// Segment files were flushed and closed properly.
    pub clean: bool,
    /// The start of the system (`winfs::boot_id`) in which the segment files were written. While
    /// that lasts, only the program can have crashed, and the system still has all it wrote.
    #[serde(default)]
    pub boot: Option<String>,
    pub size: Option<u64>,
    pub next_seg: u32,
    pub segs: Vec<SegRec>,
    pub assembly: Option<Assembly>,
    pub finished: Option<PathBuf>,
    #[serde(default)]
    pub video: Option<VideoRec>,
    #[serde(default)]
    pub torrent: Option<TorrentRec>,
}

impl Record {
    /// The browser it came from, as far as servers can tell.
    pub fn browser(&self) -> crate::http::Browser {
        let cookies = self.cookies.as_deref().and_then(crate::dpapi::open_cookies);
        crate::http::Browser::new(&cookies.unwrap_or_default(), self.user_agent.as_deref())
    }

    pub fn ready(&self) -> Option<&Ready> {
        match &self.torrent {
            Some(t) => t.ready.as_ref(),
            None => self.video.as_ref()?.ready.as_ref(),
        }
    }

    pub fn take_table(&mut self, t: &Table) {
        self.size = t.size();
        self.next_seg = t.next_id();
        self.segs = t
            .segs()
            .iter()
            .map(|s| SegRec {
                id: s.id,
                start: s.start,
                end: s.end,
                synced: s.synced,
            })
            .collect();
    }

    fn valid(&self, id: u64) -> bool {
        let bare = |p: &Path| {
            p.is_absolute()
                && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    p.parent()
                        .and_then(|d| crate::filename::join(d, n))
                        .is_some()
                })
        };
        self.schema == SCHEMA
            && self.id == id
            && match self.torrent {
                Some(_) => crate::metainfo::is_address(&self.url),
                None => crate::http::parse_url(&self.url).is_ok(),
            }
            && self.dir.is_absolute()
            && crate::filename::join(&self.dir, &self.file_name).is_some()
            && self.max_connections.is_none_or(|n| (1..=32).contains(&n))
            && self.finished.as_deref().is_none_or(bare)
            && self.assembly.as_ref().is_none_or(|a| {
                // Only files the engine itself names like this are ever touched.
                bare(&a.part)
                    && a.part.parent() == Some(&*self.dir)
                    && is_part_name(&a.part, id)
                    && a.target.as_deref().is_none_or(bare)
                    && a.done_segs <= self.segs.len()
            })
            && self.video.as_ref().is_none_or(VideoRec::valid)
            && self.table_without_files().is_some()
    }

    fn table_without_files(&self) -> Option<Table> {
        let segs = self
            .segs
            .iter()
            .map(|s| Seg {
                id: s.id,
                start: s.start,
                end: s.end,
                pos: s.start,
                synced: 0,
                owner: None,
            })
            .collect();
        Table::from_parts(self.size, segs, self.next_seg)
    }
}

pub fn part_name(name: &str, id: u64, attempt: u32) -> String {
    match attempt {
        0 => format!("{name}.{id}.part"),
        n => format!("{name}.{id}.{n}.part"),
    }
}

fn is_part_name(p: &Path, id: u64) -> bool {
    let Some(n) = p.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let Some(n) = n.strip_suffix(".part") else {
        return false;
    };
    let id = id.to_string();
    let mut it = n.rsplit('.');
    it.next() == Some(&*id) || it.next() == Some(&*id)
}

pub fn seg_path(dir: &Path, id: u32) -> PathBuf {
    dir.join(format!("seg-{id}.tmp"))
}

/// Deletes the `seg-*.tmp` files in one download's folder that `keep` does not list.
pub fn prune_segments(dir: &Path, keep: &dyn Fn(u32) -> bool) -> io::Result<()> {
    for e in fs::read_dir(dir)? {
        let e = e?;
        let name = e.file_name();
        let Some(n) = name.to_str() else { continue };
        let Some(n) = n.strip_prefix("seg-").and_then(|n| n.strip_suffix(".tmp")) else {
            continue;
        };
        if !n.parse::<u32>().is_ok_and(keep) {
            remove_if_there(&e.path())?;
        }
    }
    Ok(())
}

/// Loads one download and brings table and segment files into agreement.
pub fn load_download(dir: &Path, id: u64) -> Result<(Record, Table), EngineError> {
    let mut rec: Record = match read_json(dir, "state", |r: &Record| r.valid(id)) {
        Loaded::Ok(r) => r,
        Loaded::Missing => return Err(EngineError::NotFound),
        Loaded::Corrupt => return Err(EngineError::StateCorrupt),
    };
    let complete = rec.status == Status::Complete && rec.finished.is_some();
    if rec.torrent.is_some() {
        rec.segs.clear();
        return Ok((rec, Table::new(None)));
    }
    if rec.video.is_some() {
        // Its files are looked at when it starts again. Only this one is of no use to anybody,
        // and it can be large. Not fatal: that start removes it too.
        let _ = remove_if_there(&crate::video::folder(dir).join(crate::join::OUT));
        rec.segs.clear();
        return Ok((rec, Table::new(None)));
    }
    if let (Some(a), Some(s)) = (&mut rec.assembly, rec.segs.first()) {
        // Cut off after `assemble::move_first` had moved it and before that was on record.
        let len = s.end.map(|e| e - s.start);
        let there = fs::metadata(&a.part).ok().map(|m| m.len());
        if a.done_segs == 0 && len.is_some() && there == len && !seg_path(dir, s.id).exists() {
            (a.done_segs, a.len) = (1, len.unwrap_or(0));
        }
    }
    let flush = |p: &Path| winfs::sync(&fs::OpenOptions::new().write(true).open(p)?);
    let same_boot = rec.boot.is_some() && rec.boot == winfs::boot_id(dir);
    let in_part = rec.assembly.as_ref().map_or(0, |a| a.done_segs);
    let mut segs = Vec::with_capacity(rec.segs.len());
    for (i, s) in rec.segs.iter().enumerate() {
        let mut seg = Seg {
            id: s.id,
            start: s.start,
            end: s.end,
            pos: s.start,
            synced: 0,
            owner: None,
        };
        if complete || i < in_part {
            seg.pos = s.end.ok_or(EngineError::StateCorrupt)?;
            seg.synced = seg.pos - seg.start;
        } else {
            let p = seg_path(dir, s.id);
            let have = match fs::metadata(&p) {
                Ok(m) => m.len(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
                Err(e) => return Err(disk_err(&e)),
            };
            let mut keep = s.end.map_or(have, |e| have.min(e - s.start));
            // After a power cut only flushed bytes can be trusted, whatever the length says.
            // The others become flushed ones now, as the table calls them that.
            if !rec.clean && keep > s.synced && !(same_boot && flush(&p).is_ok()) {
                keep = s.synced;
            }
            if keep < have {
                patient(|| fs::OpenOptions::new().write(true).open(&p)?.set_len(keep))
                    .map_err(|e| disk_err(&e))?;
            }
            seg.pos = s.start.checked_add(keep).ok_or(EngineError::StateCorrupt)?;
            seg.synced = keep;
        }
        segs.push(seg);
    }
    let table = Table::from_parts(rec.size, segs, rec.next_seg).ok_or(EngineError::StateCorrupt)?;
    let known: std::collections::HashSet<u32> = rec.segs.iter().map(|s| s.id).collect();
    prune_segments(dir, &|n| known.contains(&n)).map_err(|e| disk_err(&e))?;
    if complete {
        // Not fatal: the next start tries again.
        let _ = drop_old_cookies(dir);
    }
    rec.take_table(&table);
    Ok((rec, table))
}

/// Removes older versions of a completed download's state that still have the browser's cookies.
pub fn drop_old_cookies(dir: &Path) -> io::Result<()> {
    remove_if_there(&dir.join("state.new"))?;
    let bak = dir.join("state.bak");
    let clean = fs::read(&bak)
        .is_ok_and(|b| serde_json::from_slice::<Record>(&b).is_ok_and(|r| r.cookies.is_none()));
    if clean {
        return Ok(());
    }
    remove_if_there(&bak)
}

/// Removes one download's folder: only files the engine writes, then the empty folder.
pub fn delete_download(dir: &Path) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    prune_segments(dir, &|_| false)?;
    remove_dir(&crate::video::folder(dir))?;
    remove_dir(&crate::torrent::folder(dir))?;
    // The state goes last, so an interrupted delete can be repeated.
    for n in [
        crate::torrent::META,
        "files.new",
        "files.bak",
        "files.json",
        "state.new",
        "state.bak",
        "state.json",
    ] {
        remove_if_there(&dir.join(n))?;
    }
    patient(|| fs::remove_dir(dir))
}

#[derive(Serialize, Deserialize)]
pub struct SettingsFile {
    pub schema: u32,
    pub settings: Settings,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct QueueRec {
    pub info: QueueInfo,
    /// Last scheduled start that was carried out.
    pub last_start: Option<String>,
}
#[derive(Serialize, Deserialize)]
pub struct QueuesFile {
    pub schema: u32,
    /// Never reused, so an old event cannot refer to a new download.
    pub next_id: u64,
    pub queues: Vec<QueueRec>,
}
#[derive(Default, Serialize, Deserialize)]
pub struct SecretsFile {
    pub schema: u32,
    pub entries: Vec<SecretRec>,
}
#[derive(Serialize, Deserialize)]
pub struct SecretRec {
    pub slot: String,
    /// DPAPI blob, hex.
    pub data: String,
}

/// Serialises writers of one download's state file.
#[derive(Default)]
pub struct IoLock(Mutex<()>);
impl IoLock {
    pub fn hold<T>(&self, f: impl FnOnce() -> T) -> T {
        let _g = lock(&self.0);
        f()
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::util::testutil::TempDir;

    pub fn record(id: u64, dir: &Path) -> Record {
        let mut r = Record {
            schema: SCHEMA,
            id,
            url: "http://127.0.0.1/x".into(),
            referer: None,
            credentials: None,
            cookies: None,
            user_agent: None,
            dir: dir.to_path_buf(),
            file_name: "x.bin".into(),
            category: Category::General,
            description: String::new(),
            existing: Existing::AutoRename,
            max_connections: None,
            speed_limit: None,
            queue: None,
            queue_pos: 0,
            added: 1,
            last_try: None,
            status: Status::Stopped,
            resumable: Some(true),
            etag: None,
            last_modified: None,
            no_range: false,
            refreshed: false,
            clean: true,
            boot: None,
            size: None,
            next_seg: 0,
            segs: vec![],
            assembly: None,
            finished: None,
            video: None,
            torrent: None,
        };
        let mut t = Table::new(Some(100_000));
        t.split();
        r.take_table(&t);
        r
    }

    #[test]
    fn room_on_the_drive() {
        let d = TempDir::new();
        let (work, dest) = (d.path(), d.path().join("not/made/yet"));
        let free = winfs::free_space(work).unwrap();
        assert!(winfs::same_volume(work, d.path()));
        assert!(room_for(work, 1, &dest, 1, 0));
        assert!(!room_for(work, free * 2, &dest, 1, 0));
        // On one drive the file is there only once, but for what is copied.
        assert!(room_for(work, 1, &dest, free * 2, 0));
        assert!(!room_for(work, 1, &dest, 1, free * 2));
    }

    #[test]
    fn atomic_write_and_backup() {
        let d = TempDir::new();
        let get = || match read_json::<u32>(d.path(), "n", |_| true) {
            Loaded::Ok(v) => Some(v),
            Loaded::Missing => None,
            Loaded::Corrupt => Some(999),
        };
        assert_eq!(get(), None);
        write_json(d.path(), "n", &1u32).unwrap();
        write_json(d.path(), "n", &2u32).unwrap();
        assert_eq!(get(), Some(2));
        fs::write(d.path().join("n.json"), "{garbage").unwrap();
        assert_eq!(get(), Some(1));
        // The backup survived and the main file was repaired.
        assert_eq!(fs::read(d.path().join("n.json")).unwrap(), b"1");
        assert_eq!(fs::read(d.path().join("n.bak")).unwrap(), b"1");
        fs::write(d.path().join("n.json"), "").unwrap();
        fs::write(d.path().join("n.bak"), [0u8; 50]).unwrap();
        assert_eq!(get(), Some(999));
    }

    #[test]
    fn load_reconciles_files() {
        let d = TempDir::new();
        let p = d.path();
        write_json(p, "state", &record(3, p)).unwrap();
        fs::write(seg_path(p, 0), vec![1; 60_000]).unwrap(); // longer than the segment
        fs::write(seg_path(p, 7), "stray").unwrap();
        fs::write(p.join("other.txt"), "keep").unwrap();
        let (_, t) = load_download(p, 3).unwrap();
        assert_eq!(t.segs()[0].done(), 50_000);
        assert_eq!(fs::metadata(seg_path(p, 0)).unwrap().len(), 50_000);
        assert_eq!(t.segs()[1].done(), 0);
        assert!(!seg_path(p, 7).exists());
        assert!(p.join("other.txt").exists());
        assert!(load_download(p, 4).is_err(), "wrong id must be refused");
    }

    /// A crash right after completion, before the cookies were cleaned up.
    #[test]
    fn completed_ones_keep_no_cookies() {
        let d = TempDir::new();
        let p = d.path();
        let mut r = record(1, p);
        r.cookies = Some("5ea1ed".into());
        write_json(p, "state", &r).unwrap();
        r.cookies = None;
        r.status = Status::Complete;
        r.finished = Some(p.join("x.bin"));
        write_json(p, "state", &r).unwrap();
        // An even earlier crash, while writing.
        fs::write(p.join("state.new"), "{\"cookies\":\"5ea1ed").unwrap();
        load_download(p, 1).unwrap();
        assert!(!p.join("state.bak").exists() && !p.join("state.new").exists());
        // Its only good copy is the backup: that stays, and the main file is repaired.
        write_json(p, "state", &r).unwrap();
        write_json(p, "state", &r).unwrap();
        fs::write(p.join("state.json"), "{").unwrap();
        load_download(p, 1).unwrap();
        fs::remove_file(p.join("state.bak")).unwrap_or(());
        load_download(p, 1).unwrap();
        // One that is not complete keeps its backup.
        let mut r = record(2, p);
        r.cookies = Some("5ea1ed".into());
        write_json(p, "state", &r).unwrap();
        write_json(p, "state", &r).unwrap();
        load_download(p, 2).unwrap();
        assert!(p.join("state.bak").exists());
    }

    /// Power loss: the file has its full length, but the tail was never written.
    #[test]
    fn unclean_exit_trusts_only_synced_bytes() {
        let d = TempDir::new();
        let p = d.path();
        let mut r = record(1, p);
        r.clean = false;
        r.segs[0].synced = 10_000;
        write_json(p, "state", &r).unwrap();
        let mut data = vec![7u8; 10_000];
        data.resize(30_000, 0);
        fs::write(seg_path(p, 0), &data).unwrap();
        let (_, t) = load_download(p, 1).unwrap();
        assert_eq!(t.segs()[0].done(), 10_000);
        assert_eq!(fs::read(seg_path(p, 0)).unwrap(), vec![7u8; 10_000]);
    }

    /// Only the program crashed: the system still has what was written but not flushed.
    #[test]
    fn a_crash_in_the_same_boot_costs_nothing() {
        let here = |p: &Path| winfs::boot_id(p);
        let other = |_: &Path| Some("another".to_string());
        type Boot<'a> = &'a dyn Fn(&Path) -> Option<String>;
        let cases: [(Boot, bool); 3] = [(&here, true), (&other, false), (&|_| None, false)];
        for (boot, same) in cases {
            let d = TempDir::new();
            let p = d.path();
            let mut r = record(1, p);
            (r.clean, r.boot) = (false, boot(p));
            r.segs[0].synced = 10_000;
            write_json(p, "state", &r).unwrap();
            fs::write(seg_path(p, 0), vec![7u8; 30_000]).unwrap();
            let all = same && cfg!(target_os = "macos");
            let want = if all { 30_000 } else { 10_000 };
            let (_, t) = load_download(p, 1).unwrap();
            assert_eq!((t.segs()[0].done(), t.segs()[0].synced), (want, want));
            assert_eq!(fs::metadata(seg_path(p, 0)).unwrap().len(), want);
        }
    }

    /// Killed while everything is forgotten: what is left of the old data must not come back.
    #[test]
    fn a_reset_is_final() {
        let d = TempDir::new();
        let p = d.path();
        let mut r = record(1, p);
        (r.clean, r.boot) = (false, winfs::boot_id(p));
        write_json(p, "state", &r).unwrap();
        fs::write(seg_path(p, 0), "old").unwrap();
        let (r, t) = load_download(p, 1).unwrap();
        crate::download::reset(&crate::state::Shared::new(p.to_path_buf(), r, t)).unwrap();
        // As if it had not come as far as deleting this.
        fs::write(seg_path(p, 0), "old").unwrap();
        assert_eq!(load_download(p, 1).unwrap().1.downloaded(), 0);
    }

    /// States of older versions have no `boot`, and those know nothing of it.
    #[test]
    fn older_states_still_load() {
        let d = TempDir::new();
        let p = d.path();
        let mut v = serde_json::to_value(record(1, p)).unwrap();
        v.as_object_mut().unwrap().remove("boot").unwrap();
        v["clean"] = false.into();
        fs::write(p.join("state.json"), v.to_string()).unwrap();
        fs::write(seg_path(p, 0), "unflushed").unwrap();
        assert_eq!(load_download(p, 1).unwrap().1.downloaded(), 0);
    }

    #[test]
    fn hostile_state_is_refused() {
        let d = TempDir::new();
        let p = d.path();
        type Damage = Box<dyn Fn(&mut Record)>;
        let cases: Vec<(&str, Damage)> = vec![
            ("gap", Box::new(|r| r.segs[1].start += 1)),
            ("no segments", Box::new(|r| r.segs.clear())),
            ("size", Box::new(|r| r.size = Some(5))),
            ("name", Box::new(|r| r.file_name = "..\\x".into())),
            ("scheme", Box::new(|r| r.url = "file:///c:/x".into())),
            ("relative", Box::new(|r| r.dir = "rel".into())),
            ("schema", Box::new(|r| r.schema = 9)),
            (
                "part elsewhere",
                Box::new(|r| {
                    r.assembly = Some(Assembly {
                        part: r.dir.with_file_name("elsewhere").join("x.1.part"),
                        done_segs: 0,
                        len: 0,
                        target: None,
                        file_id: None,
                    })
                }),
            ),
            (
                "part not ours",
                Box::new(|r| {
                    r.assembly = Some(Assembly {
                        part: r.dir.join("precious.doc"),
                        done_segs: 0,
                        len: 0,
                        target: None,
                        file_id: None,
                    })
                }),
            ),
        ];
        for (what, f) in cases {
            let mut r = record(1, p);
            f(&mut r);
            let _ = fs::remove_file(p.join("state.bak"));
            fs::write(p.join("state.json"), serde_json::to_vec(&r).unwrap()).unwrap();
            assert!(
                matches!(load_download(p, 1), Err(EngineError::StateCorrupt)),
                "{what}"
            );
        }
    }

    #[test]
    fn random_garbage_never_panics() {
        let d = TempDir::new();
        let p = d.path();
        let good = serde_json::to_vec(&record(1, p)).unwrap();
        let mut g = crate::util::testutil::Rng(9);
        for _ in 0..300 {
            let mut b = good.clone();
            for _ in 0..1 + g.below(4) {
                let i = g.below(b.len() as u64) as usize;
                b[i] = g.next() as u8;
            }
            b.truncate(g.below(2 * b.len() as u64) as usize + 1);
            fs::write(p.join("state.json"), &b).unwrap();
            let _ = fs::remove_file(p.join("state.bak"));
            let _ = load_download(p, 1);
        }
    }

    #[test]
    fn delete_leaves_foreign_files() {
        let d = TempDir::new();
        let p = d.path().join("5");
        fs::create_dir(&p).unwrap();
        fs::write(p.join("state.json"), "x").unwrap();
        fs::write(seg_path(&p, 0), "x").unwrap();
        delete_download(&p).unwrap();
        assert!(!p.exists());
        fs::create_dir(&p).unwrap();
        fs::write(p.join("mine.txt"), "x").unwrap();
        assert!(delete_download(&p).is_err());
        assert!(p.join("mine.txt").exists());
    }

    #[test]
    fn part_names() {
        let d = Path::new("C:\\d");
        assert!(is_part_name(&d.join(part_name("a.b", 12, 0)), 12));
        assert!(is_part_name(&d.join(part_name("a.b", 12, 3)), 12));
        assert!(!is_part_name(&d.join(part_name("a.b", 12, 0)), 1));
        assert!(!is_part_name(&d.join("a.12"), 12));
    }
}
