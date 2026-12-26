//! Torrents, with a stand-in for aria2c (tests/fake) and, where `EYEDM_ARIA2C` names it, the
//! real one: `cargo test -p dm-engine --test torrent -- --ignored --test-threads 1`.
mod common;
#[path = "fake/content.rs"]
#[allow(dead_code)]
mod content;
#[path = "../src/sha1.rs"]
mod sha1;
use common::*;
use content::content;
use dm_api::*;
use serde_json::{json, Value};
use sha1::sha1;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Program, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const EXE: &str = common::program("aria2c", "aria2c.exe");
const NAME: &str = "My Törrent";
const FILES: [(&str, u64); 4] = [
    ("a.bin", 3_000_000),
    ("sub/b é.txt", 100),
    ("sub/c.bin", 700_000),
    ("d.bin", 2_000_000),
];
const PIECE: usize = 262_144;

/// The format of `.torrent` files, for the few values that are in there.
enum B<'a> {
    N(u64),
    S(&'a [u8]),
    L(Vec<Vec<u8>>),
    D(Vec<(&'a str, Vec<u8>)>),
}
fn ben(v: B<'_>) -> Vec<u8> {
    let text = |s: &[u8]| [format!("{}:", s.len()).as_bytes(), s].concat();
    match v {
        B::N(n) => format!("i{n}e").into_bytes(),
        B::S(s) => text(s),
        B::L(l) => [&b"l"[..], &l.concat(), b"e"].concat(),
        B::D(mut d) => {
            d.sort_by_key(|(k, _)| *k);
            let all: Vec<u8> = d
                .into_iter()
                .flat_map(|(k, v)| [text(k.as_bytes()), v].concat())
                .collect();
            [&b"d"[..], &all, b"e"].concat()
        }
    }
}

/// Of the real content, so that also the real program is content with it.
fn torrent(name: &str, files: &[(&str, u64)], single: bool, tracker: &str) -> Vec<u8> {
    let all: Vec<u8> = files.iter().flat_map(|(p, n)| content(p, *n)).collect();
    let pieces: Vec<u8> = all.chunks(PIECE).flat_map(sha1).collect();
    let mut info = vec![
        ("name", ben(B::S(name.as_bytes()))),
        ("piece length", ben(B::N(PIECE as u64))),
        ("pieces", ben(B::S(&pieces))),
    ];
    match single {
        true => info.push(("length", ben(B::N(files[0].1)))),
        false => {
            let f = files.iter().map(|(p, n)| {
                let path = p.split('/').map(|p| ben(B::S(p.as_bytes()))).collect();
                ben(B::D(vec![
                    ("length", ben(B::N(*n))),
                    ("path", ben(B::L(path))),
                ]))
            });
            info.push(("files", ben(B::L(f.collect()))));
        }
    }
    ben(B::D(vec![
        ("announce", ben(B::S(tracker.as_bytes()))),
        ("info", ben(B::D(info))),
    ]))
}

struct T {
    r: Rig,
}

fn plan(more: Value) -> Value {
    let mut v = json!({"name": NAME, "files": FILES});
    v.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    v
}

impl T {
    fn new(script: Value) -> T {
        let r = Rig::new();
        r.close();
        let tools = r.dir.path().join("tools");
        fs::create_dir(&tools).unwrap();
        fs::copy(env!("CARGO_BIN_EXE_fake-aria2c"), tools.join(EXE)).unwrap();
        *r.aria2c.borrow_mut() = Some(tools.join(EXE));
        let t = T { r };
        t.script(script);
        t.r.open();
        t
    }
    fn tools(&self) -> PathBuf {
        self.r.dir.path().join("tools")
    }
    fn script(&self, s: Value) {
        fs::write(self.tools().join("script.json"), s.to_string()).unwrap();
    }
    fn calls(&self) -> Vec<Value> {
        let s = fs::read_to_string(self.tools().join("calls.log")).unwrap_or_default();
        s.lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    /// Those that came through stdin the last time.
    fn options(&self) -> Vec<String> {
        serde_json::from_value(self.calls().pop().unwrap()["options"].clone()).unwrap()
    }
    fn nothing_runs(&self) -> bool {
        let Ok(dir) = fs::read_dir(self.tools().join("locks")) else {
            return true;
        };
        dir.flatten().all(|e| {
            let mut o = fs::OpenOptions::new();
            o.write(true);
            #[cfg(windows)]
            std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 0);
            let f = o.open(e.path());
            f.is_ok_and(|f| cfg!(windows) || f.try_lock().is_ok())
        })
    }
    fn send_probe(&self, source: TorrentSource) -> usize {
        let from = self.r.mark();
        self.r.send(Command::ProbeTorrent {
            req: RequestId(900),
            source,
        });
        from
    }
    fn probed(&self, from: usize) -> Result<TorrentInfo, EngineError> {
        self.r.wait(from, |e| match e {
            Event::TorrentProbed { req, result } if req.0 == 900 => Some(result.clone()),
            _ => None,
        })
    }
    fn probe(&self, source: TorrentSource) -> Result<TorrentInfo, EngineError> {
        self.probed(self.send_probe(source))
    }
    fn info(&self) -> TorrentInfo {
        let t = torrent(NAME, &FILES, false, "http://127.0.0.1:1/SECRET/announce");
        self.probe(TorrentSource::File(t)).unwrap()
    }
    fn item(&self, i: &TorrentInfo, files: &[u32]) -> AddTorrent {
        AddTorrent {
            data: i.data.clone(),
            files: match files.is_empty() {
                true => i.files.iter().map(|f| f.number).collect(),
                false => files.to_vec(),
            },
            dir: self.r.out(),
            file_name: i.name.clone(),
            category: Category::General,
            description: String::new(),
            start: StartMode::Now,
        }
    }
    fn try_add(&self, item: AddTorrent) -> Result<DownloadId, EngineError> {
        let from = self.r.mark();
        self.r.send(Command::AddTorrent {
            req: RequestId(901),
            item,
        });
        self.r.wait(from, |e| match e {
            Event::AddDone { req, result } if req.0 == 901 => Some(result.clone()),
            _ => None,
        })
    }
    fn add(&self, files: &[u32]) -> DownloadId {
        self.try_add(self.item(&self.info(), files)).unwrap()
    }
    fn own(&self, id: DownloadId) -> PathBuf {
        self.r.data().join("downloads").join(id.0.to_string())
    }
    /// Exactly these are in the finished folder, and right.
    fn check(&self, name: &str, files: &[(&str, u64)]) {
        let top = self.r.out().join(name);
        let mut found = BTreeMap::new();
        let mut left = vec![top.clone()];
        while let Some(d) = left.pop() {
            for e in fs::read_dir(&d).unwrap().flatten() {
                match e.path().is_dir() {
                    true => left.push(e.path()),
                    false => {
                        let rel = e.path().strip_prefix(&top).unwrap().to_path_buf();
                        let rel = rel.to_str().unwrap().replace('\\', "/");
                        found.insert(rel, fs::read(e.path()).unwrap());
                    }
                }
            }
        }
        let names: Vec<&String> = found.keys().collect();
        assert_eq!(names.len(), files.len(), "{names:?}");
        for (p, n) in files {
            assert!(found[*p] == content(p, *n), "wrong content: {p}");
        }
        let l = self.r.listing();
        assert!(!l.iter().any(|n| n.ends_with(".part")), "{l:?}");
    }
    fn delete(&self, id: DownloadId, files: DeleteFiles) {
        let from = self.r.mark();
        self.r.send(Command::Delete {
            ids: vec![id],
            files,
        });
        self.r.wait(from, |e| {
            matches!(e, Event::Removed(i) if *i == id).then_some(())
        });
    }
}

#[test]
fn a_whole_folder() {
    let t = T::new(plan(json!({})));
    let i = t.info();
    assert_eq!((i.name.as_str(), i.files.len()), (NAME, 4));
    assert_eq!(i.files[1].path, "sub/b é.txt");
    assert!(i.url.len() == 60 && !i.url.contains("SECRET"));
    let from = t.r.mark();
    let id = t.add(&[]);
    t.r.complete(from, id);
    t.check(NAME, &FILES);
    let d = t.r.info(id);
    assert_eq!((d.size, d.downloaded), (Some(5_700_100), 5_700_100));
    assert!(d.torrent && d.url == i.url);
    // Nothing for others to see, and nothing left behind but what a second time needs.
    assert!(!t.calls()[0]["args"].to_string().contains("Törrent"));
    assert!(!t.own(id).join("torrent").exists() && t.own(id).join("meta.torrent").exists());
    let state = fs::read_to_string(t.own(id).join("state.json")).unwrap();
    assert!(!state.contains("SECRET"));
    // The same again gets a name of its own.
    let from = t.r.mark();
    let second = t.add(&[]);
    t.r.complete(from, second);
    let name = t.r.info(second).file_name;
    assert_ne!(name, NAME);
    t.check(&name, &FILES);
}

#[test]
fn one_file() {
    let t = T::new(json!({"name": "film.mp4", "files": [["x", 900_000]], "single": true}));
    let data = torrent("film.mp4", &[("x", 900_000)], true, "http://127.0.0.1:1/");
    let i = t.probe(TorrentSource::File(data)).unwrap();
    assert_eq!((i.category, i.files.len()), (Category::Video, 1));
    let from = t.r.mark();
    let id = t.try_add(t.item(&i, &[])).unwrap();
    t.r.complete(from, id);
    let got = fs::read(t.r.out().join("film.mp4")).unwrap();
    assert!(got == content("x", 900_000));
    t.delete(id, DeleteFiles::TempAndFinished);
    assert!(t.r.listing().iter().all(|n| n != "film.mp4"));
}

#[test]
fn some_files() {
    let t = T::new(plan(json!({})));
    let from = t.r.mark();
    let id = t.add(&[1, 3, 77]);
    t.r.complete(from, id);
    assert!(t.options().contains(&" select-file=1,3".to_string()));
    t.check(NAME, &[FILES[0], FILES[2]]);
    let e = t.try_add(t.item(&t.info(), &[77])).unwrap_err();
    assert!(matches!(e, EngineError::InvalidInput(_)));
}

#[test]
fn stop_and_go_on() {
    let t = T::new(plan(json!({"stall_at": 1_000_000, "step": 100_000})));
    let id = t.add(&[]);
    t.r.until("some data", || t.r.downloaded(id) >= 1_000_000);
    assert_eq!(t.r.status(id), Status::Downloading);
    t.r.stop(id);
    assert!(t.nothing_runs());
    t.r.close();
    t.r.open();
    assert_eq!(t.r.info(id).downloaded, 1_000_000);
    t.script(plan(json!({})));
    let from = t.r.mark();
    t.r.send(Command::Resume(vec![id]));
    t.r.complete(from, id);
    // It trusted its notes.
    assert_eq!(t.options(), Vec::<String>::new());
    t.check(NAME, &FILES);
}

#[test]
fn a_broken_line() {
    let t = T::new(plan(json!({"break_at": 1_500_000, "step": 100_000})));
    let from = t.r.mark();
    let id = t.add(&[]);
    t.r.complete(from, id);
    assert_eq!(t.calls().len(), 2);
    t.check(NAME, &FILES);
}

#[test]
fn what_goes_wrong() {
    let t = T::new(plan(json!({"exit": 9})));
    let fails = |code: Value| {
        t.script(plan(json!({ "exit": code })));
        let from = t.r.mark();
        let id = t.add(&[]);
        t.r.failed(from, id)
    };
    assert_eq!(fails(json!(9)), EngineError::DiskFull);
    let bad = EngineError::Torrent(TorrentError::NotATorrent);
    assert_eq!(fails(json!(26)), bad);
    let EngineError::Io(m) = fails(json!(6)) else {
        panic!()
    };
    assert!(!m.contains("SECRET"));
    let n = t.calls().len();
    assert_eq!(n, 2 + 6, "tries again only where that can help");
    assert_eq!(t.probe(TorrentSource::File(b"<html>".to_vec())), Err(bad));

    fs::remove_file(t.tools().join(EXE)).unwrap();
    let from = t.r.mark();
    let id = t.add(&[]);
    let missing = EngineError::Torrent(TorrentError::ToolMissing);
    assert_eq!(t.r.failed(from, id), missing);
    assert_eq!(
        t.probe(TorrentSource::Magnet(magnet_of(&t.info()))),
        Err(missing)
    );
}

fn magnet_of(i: &TorrentInfo) -> String {
    format!(
        "{}&dn=x%0A%20dir=/tmp&tr=http://t.test/%0A%20dir=/tmp",
        i.url
    )
}

#[test]
fn magnets() {
    let t = T::new(plan(json!({})));
    let i = t.info();
    fs::write(t.tools().join("offered.torrent"), &i.data).unwrap();
    assert_eq!(t.probe(TorrentSource::Magnet(magnet_of(&i))).unwrap(), i);
    assert_eq!(t.options(), Vec::<String>::new(), "somebody else's option");
    // Something else than what was asked for.
    let other = magnet_of(&i).replace(&i.url[20..24], "0123");
    let e = t.probe(TorrentSource::Magnet(other)).unwrap_err();
    assert_eq!(e, EngineError::DataMismatch);
    let e = t.probe(TorrentSource::Magnet("magnet:?dn=x".into()));
    assert_eq!(e, Err(EngineError::InvalidUrl));

    // Nobody has it. The user gives up.
    t.script(json!({"nobody": true}));
    let n = t.calls().len();
    t.send_probe(TorrentSource::Magnet(magnet_of(&i)));
    t.r.until("asking", || t.calls().len() > n && !t.nothing_runs());
    t.r.send(Command::CancelProbe(RequestId(900)));
    t.r.until("the end", || t.nothing_runs());
    // Or the program ends meanwhile.
    t.send_probe(TorrentSource::Magnet(magnet_of(&i)));
    t.r.until("asking", || t.calls().len() > n + 1 && !t.nothing_runs());
    t.r.close();
    assert!(t.nothing_runs());
}

#[test]
fn deleting() {
    let t = T::new(plan(json!({})));
    let from = t.r.mark();
    let id = t.add(&[]);
    t.r.complete(from, id);
    let mine = t.r.out().join(NAME).join("sub").join("mine.txt");
    fs::write(&mine, "x").unwrap();
    t.delete(id, DeleteFiles::TempAndFinished);
    assert!(mine.exists() && !t.own(id).exists());
    assert_eq!(fs::read_dir(t.r.out().join(NAME)).unwrap().count(), 1);

    // In the middle.
    t.script(plan(json!({"stall_at": 1_000_000, "step": 100_000})));
    let id = t.add(&[]);
    t.r.until("some data", || t.r.downloaded(id) >= 1_000_000);
    t.delete(id, DeleteFiles::TempOnly);
    t.r.until("all gone", || t.nothing_runs() && !t.own(id).exists());
}

#[test]
fn once_more() {
    let t = T::new(plan(json!({})));
    let from = t.r.mark();
    let id = t.add(&[1, 2]);
    t.r.complete(from, id);
    fs::remove_dir_all(t.r.out().join(NAME)).unwrap();
    let from = t.r.mark();
    t.r.send(Command::Redownload(vec![id]));
    t.r.complete(from, id);
    t.check(NAME, &FILES[..2]);
    let e = Command::Refresh {
        id,
        request: t.r.item("/x", "x").request,
    };
    let from = t.r.mark();
    t.r.send(e);
    t.r.wait(from, |e| {
        matches!(e, Event::CommandFailed { id: Some(i), .. } if *i == id).then_some(())
    });
}

#[test]
fn limits() {
    let t = T::new(plan(json!({"step": 50_000, "tick": 50})));
    let id = t.add(&[]);
    t.r.until("some data", || t.r.downloaded(id) > 0);
    let from = t.r.mark();
    t.r.settings(|s| s.speed_limit = Some(200_000));
    t.r.until("a slower one", || t.calls().len() == 2);
    let args = t.calls()[1]["args"].to_string();
    assert!(
        args.contains("--max-overall-download-limit=200000"),
        "{args}"
    );
    assert!(args.contains("--max-overall-upload-limit=200000"), "{args}");
    t.r.settings(|_| {});
    t.r.complete(from, id);
    t.check(NAME, &FILES);
}

// ---- crash ----

const VAR: &str = "EYEDM_TORRENT_CHILD";

/// Not a test of its own: the program that gets killed.
#[test]
fn child_process() {
    let Ok(root) = std::env::var(VAR) else { return };
    let root = Path::new(&root);
    let cfg = dm_engine::EngineConfig {
        data_dir: root.join("data"),
        video: Default::default(),
        aria2c: Some(root.join("tools").join(EXE)),
    };
    let e = dm_engine::start(cfg, Arc::new(|| {})).unwrap();
    let id = e.initial_state().downloads[0].id;
    e.send(Command::Resume(vec![id])).unwrap();
    std::thread::sleep(Duration::from_secs(600));
}

/// Stopped at a million bytes, then killed with 1.5 there.
fn killed(t: &T) -> DownloadId {
    t.script(plan(json!({"stall_at": 1_000_000, "step": 100_000})));
    let id = t.add(&[]);
    t.r.until("some data", || t.r.downloaded(id) >= 1_000_000);
    t.r.stop(id);
    t.r.close();
    t.script(plan(json!({"stall_at": 1_500_000, "step": 100_000})));
    let mut child = Program::new(std::env::current_exe().unwrap())
        .args(["child_process", "--exact", "--nocapture"])
        .env(VAR, t.r.dir.path())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let notes = t
        .own(id)
        .join("torrent/files")
        .join(format!("{NAME}.aria2"));
    t.r.until("more data", || {
        fs::read_to_string(&notes).is_ok_and(|s| s == "1500000")
    });
    child.kill().unwrap();
    child.wait().unwrap();
    t.r.until("the end of its program", || t.nothing_runs());
    id
}

#[test]
fn after_a_crash_all_is_checked() {
    let t = T::new(plan(json!({})));
    let id = killed(&t);
    // What a power cut can do: noted, but never written.
    let first = t.own(id).join("torrent/files").join(NAME).join("a.bin");
    let mut data = fs::read(&first).unwrap();
    data[1_200_000..].fill(0);
    fs::write(&first, data).unwrap();
    t.script(plan(json!({})));
    t.r.open();
    let from = t.r.mark();
    t.r.send(Command::Resume(vec![id]));
    t.r.complete(from, id);
    assert!(t.options().contains(&" check-integrity=true".to_string()));
    t.check(NAME, &FILES);
}

/// Everything had come, and also its last name, but that was not on record yet.
#[test]
fn after_a_crash_at_the_very_end() {
    let t = T::new(plan(json!({})));
    let id = killed(&t);
    let work = t.own(id).join("torrent");
    fs::remove_dir_all(work.join("files")).unwrap();
    for (p, n) in FILES {
        let p = work.join("done").join(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content(FILES.iter().find(|f| f.1 == n).unwrap().0, n)).unwrap();
    }
    let n = t.calls().len();
    t.r.open();
    let from = t.r.mark();
    t.r.send(Command::Resume(vec![id]));
    t.r.complete(from, id);
    assert_eq!(t.calls().len(), n, "nothing to load");
    t.check(NAME, &FILES);
}

// ---- the real one ----

struct Seeder(Child);
impl Drop for Seeder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Tells all who ask about each other.
fn tracker() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/SECRET/announce", l.local_addr().unwrap());
    let ports = Arc::new(Mutex::new(Vec::<u16>::new()));
    std::thread::spawn(move || {
        for s in l.incoming() {
            let (mut s, ports) = (s.unwrap(), ports.clone());
            std::thread::spawn(move || {
                let mut q = vec![];
                let mut b = [0; 4096];
                while !q.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(n) if n > 0 => q.extend(&b[..n]),
                        _ => return,
                    }
                }
                let q = String::from_utf8_lossy(&q);
                let Some((_, p)) = q.split_once("&port=") else {
                    return;
                };
                let p: String = p.chars().take_while(char::is_ascii_digit).collect();
                let p: u16 = p.parse().unwrap();
                let mut all = ports.lock().unwrap();
                all.retain(|x| *x != p);
                let others: Vec<u8> = all
                    .iter()
                    .flat_map(|p| [&[127, 0, 0, 1][..], &p.to_be_bytes()].concat())
                    .collect();
                if !q.contains("event=stopped") {
                    all.push(p);
                }
                drop(all);
                let body = ben(B::D(vec![
                    ("interval", ben(B::N(2))),
                    ("peers", ben(B::S(&others))),
                ]));
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(&[head.as_bytes(), &body].concat());
            });
        }
    });
    url
}

/// Everything with the real program: a magnet address, a stop in the middle, a new start, a
/// choice of files, a second download after the end.
#[test]
#[ignore = "needs the real aria2c in EYEDM_ARIA2C"]
fn the_real_program() {
    let exe = PathBuf::from(std::env::var_os("EYEDM_ARIA2C").expect("EYEDM_ARIA2C"));
    let r = Rig::new();
    r.close();
    *r.aria2c.borrow_mut() = Some(exe.clone());
    r.open();
    let t = T { r };
    let url = tracker();
    let data = torrent(NAME, &FILES, false, &url);
    let seed = t.r.dir.path().join("seed");
    for (p, n) in FILES {
        let f = seed.join(NAME).join(p);
        fs::create_dir_all(f.parent().unwrap()).unwrap();
        fs::write(f, content(p, n)).unwrap();
    }
    fs::write(seed.join("x.torrent"), &data).unwrap();
    let mut p = Program::new(&exe);
    p.args(["--no-conf", "--enable-dht=false", "--seed-ratio=0"]);
    p.args([
        "--check-integrity=true",
        "--listen-port=7100-7199",
        "x.torrent",
    ]);
    p.current_dir(&seed).stdout(Stdio::null());
    let _seeder = Seeder(p.spawn().unwrap());

    let i = t.probe(TorrentSource::File(data)).unwrap();
    let tr = url.replace(':', "%3A").replace('/', "%2F");
    let magnet = format!("{}&tr={tr}", i.url);
    let m = t.probe(TorrentSource::Magnet(magnet)).unwrap();
    assert_eq!((&m.name, &m.files, &m.url), (&i.name, &i.files, &i.url));

    t.r.settings(|s| s.speed_limit = Some(600_000));
    let id = t.try_add(t.item(&i, &[])).unwrap();
    t.r.until("some data", || t.r.downloaded(id) > 4_200_000);
    t.r.stop(id);
    let had = t.r.info(id).downloaded;
    t.r.close();
    t.r.open();
    let from = t.r.mark();
    t.r.send(Command::Resume(vec![id]));
    t.r.until("where it was", || {
        let n = t.r.downloaded(id);
        // It notes what it has every five seconds, here 3 MB, and is killed in between.
        assert!(n == 0 || n + 3_600_000 > had, "{n} after {had}");
        n > had
    });
    t.r.settings(|_| {});
    t.r.complete(from, id);
    t.check(NAME, &FILES);
    assert_eq!(t.r.info(id).size, Some(5_700_100));

    let from = t.r.mark();
    let some = t.try_add(t.item(&m, &[2, 3])).unwrap();
    t.r.complete(from, some);
    t.check(&t.r.info(some).file_name, &FILES[1..3]);

    let mine = t.r.out().join(NAME).join("mine");
    fs::write(&mine, "x").unwrap();
    t.delete(id, DeleteFiles::TempAndFinished);
    assert!(mine.exists() && !t.r.out().join(NAME).join("a.bin").exists());
    fs::remove_dir_all(t.r.out().join(t.r.info(some).file_name)).unwrap();
    let from = t.r.mark();
    t.r.send(Command::Redownload(vec![some]));
    t.r.complete(from, some);
    t.check(&t.r.info(some).file_name, &FILES[1..3]);
}
