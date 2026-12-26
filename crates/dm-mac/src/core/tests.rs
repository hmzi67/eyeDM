use super::*;
use dm_api::browser::socket_path;
use dm_testserver::{Resource, TestServer};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

struct Rig {
    core: Arc<Core>,
    server: TestServer,
    dir: PathBuf,
    /// Came together with the one that was waited for.
    rest: RefCell<VecDeque<Value>>,
}
impl Rig {
    fn new(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("tpm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        // Never the real programs: they would go online.
        let video = dm_engine::VideoTools {
            yt_dlp: Some(dir.join("yt-dlp")),
            ffmpeg: Some(dir.join("none")),
            node: Some(dir.join("none")),
        };
        let r = Rig {
            core: Core::start_with(
                dir.join("data"),
                video,
                Some(dir.join("aria2c")),
                Arc::new(|| {}),
            )
            .unwrap(),
            server: TestServer::start().unwrap(),
            dir,
            rest: RefCell::default(),
        };
        // Never the real Downloads folder.
        r.run(json!({ "c": "options", "connections": 4, "limit": null, "dir": r.dir.join("out"), "at_once": 2 }));
        r.wait(|v| v["options"]["connections"] == 4);
        r
    }
    fn run(&self, c: Value) -> bool {
        self.core.command(&c.to_string())
    }
    /// The first event like this from now on; those before it are dropped.
    fn wait(&self, f: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            let mut rest = self.rest.borrow_mut();
            for v in self.core.drain().iter().flat_map(|v| v.as_array().unwrap()) {
                rest.push_back(v.clone());
            }
            while let Some(v) = rest.pop_front() {
                if f(&v) {
                    return v;
                }
            }
            drop(rest);
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("it did not come");
    }
    /// From now on yt-dlp says this; null: nothing, for a long time.
    fn yt_dlp(&self, answer: Value) {
        use std::os::unix::fs::PermissionsExt;
        let (exe, json) = (self.dir.join("yt-dlp"), self.dir.join("answer.json"));
        std::fs::write(&json, answer.to_string()).unwrap();
        let end = match answer {
            Value::Null => "exec sleep 60".into(),
            _ => format!("exec cat '{}'", json.display()),
        };
        let more = format!("echo x >>'{}'", self.dir.join("calls").display());
        // Put in its place whole: a program that is being written cannot be started.
        let new = self.dir.join("new");
        std::fs::write(&new, format!("#!/bin/sh\ncat >/dev/null\n{more}\n{end}\n")).unwrap();
        std::fs::set_permissions(&new, PermissionsExt::from_mode(0o755)).unwrap();
        std::fs::rename(new, exe).unwrap();
    }
    fn calls(&self) -> usize {
        let calls = std::fs::read_to_string(self.dir.join("calls"));
        calls.map_or(0, |s| s.lines().count())
    }
    fn until(&self, f: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !f() {
            assert!(Instant::now() < end, "it did not happen");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn html(&self, path: &str, text: &str) {
        let mut res = Resource::new(text.len() as u64, 1);
        res.bytes = Some(Arc::new(text.into()));
        self.server.set(path, res);
    }
    /// Asks for what is at this address, and gives the number of the offer.
    fn look_for(&self, kind: &str, url: &str) -> Value {
        assert!(self.run(json!({ "c": "offer", "text": url, "kind": kind })));
        let token = self.wait(|v| v["t"] == kind)["token"].clone();
        assert!(self.run(json!({ "c": "probe", "token": token })));
        token
    }
    /// Nothing is said about this offer any more.
    fn quiet(&self, token: &Value) {
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end {
            let new = self.core.drain().unwrap_or(json!([]));
            let of = |v: &Value| v["token"] == *token;
            assert!(!new.as_array().unwrap().iter().any(of), "{new}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    /// As the host does it.
    fn browser(&self, m: &str) -> isize {
        let mut s = UnixStream::connect(socket_path(&self.dir.join("data"))).unwrap();
        s.write_all(&(m.len() as u32).to_le_bytes()).unwrap();
        s.write_all(m.as_bytes()).unwrap();
        let mut a = [0];
        s.read_exact(&mut a).unwrap();
        a[0].into()
    }
    fn hand_over(&self, urls: &[String]) -> isize {
        let items: Vec<_> = urls
            .iter()
            .map(|u| json!({ "url": u, "cookies": [{ "url": u, "header": "s=secret" }] }))
            .collect();
        self.browser(&json!({ "v": 1, "type": "add", "items": items }).to_string())
    }
}
impl Drop for Rig {
    fn drop(&mut self) {
        self.core.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn from_the_browser_to_the_disk() {
    let r = Rig::new("whole");
    let mut res = Resource::new(300_000, 1);
    res.cookie = Some("s=secret".into());
    r.server.set("/a.zip", res);
    let url = r.server.url("/a.zip");
    assert_eq!(r.hand_over(&[url]), TAKEN);
    let v = r.wait(|v| v["t"] == "offer");
    let text = v.to_string();
    assert!(!text.contains("secret"), "{text}");
    let f = &v["files"][0];
    assert_eq!(f["name"], "a.zip");
    // Nothing starts without the user.
    std::thread::sleep(Duration::from_millis(300));
    assert!(r.server.log().is_empty());
    let token = f["token"].clone();
    assert!(r.run(json!({ "c": "probe", "token": token })));
    let p = r.wait(|v| v["t"] == "probed");
    assert_eq!((&p["ok"], &p["size"]), (&json!(true), &json!("292.97 KB")));
    let add = |existing: &str| {
        r.run(
            json!({ "c": "add", "token": token, "name": p["name"], "dir": p["dir"],
                "start": "now", "existing": existing }),
        )
    };
    let there = PathBuf::from(p["dir"].as_str().unwrap()).join("a.zip");
    std::fs::create_dir_all(there.parent().unwrap()).unwrap();
    std::fs::write(&there, "old").unwrap();
    assert!(add("ask"));
    let no = r.wait(|v| v["t"] == "refused");
    assert_eq!(no["exists"], true);
    assert_eq!(std::fs::read(&there).unwrap(), b"old");
    assert!(add("replace"));
    r.wait(|v| v["t"] == "row" && v["complete"] == true);
    assert_eq!(
        std::fs::read(&there).unwrap(),
        dm_testserver::content(1, 300_000)
    );
    // It is decided.
    assert!(!add("keep"));
}

#[test]
fn undecided_downloads_are_kept_when_the_app_closes() {
    let r = Rig::new("kept");
    let urls: Vec<_> = ["/1.zip", "/2.pdf", "/1.zip"]
        .map(|p| r.server.url(p))
        .into();
    assert_eq!(r.hand_over(&urls), TAKEN);
    let v = r.wait(|v| v["t"] == "offer");
    assert_eq!(v["files"].as_array().unwrap().len(), 3);
    // One the user had typed can be typed again.
    assert!(r.run(json!({ "c": "offer", "text": "https://a.test/typed.zip" })));
    r.core.shutdown();
    assert_eq!(r.hand_over(&urls), CLOSING);
    let c = dm_engine::EngineConfig {
        data_dir: r.dir.join("data"),
        video: Default::default(),
        aria2c: None,
    };
    let e = dm_engine::start(c, Arc::new(|| {})).unwrap();
    let mut d = e.initial_state().downloads;
    d.sort_by_key(|i| i.file_name.clone());
    let got: Vec<_> = d
        .iter()
        .map(|i| (i.file_name.as_str(), &i.status))
        .collect();
    assert_eq!(
        got,
        [("1.zip", &Status::Stopped), ("2.pdf", &Status::Stopped)]
    );
    e.shutdown();
}

/// Once a site has shown that it checks for a real browser, the browser keeps its files.
#[test]
fn only_browsers() {
    let r = Rig::new("only");
    let mut f = Resource::new(1000, 1);
    f.browsers_only = Some(0);
    r.server.set("/f.jpg", f);
    // By this name, as the other tests go on using the number.
    let url = r.server.url("/f.jpg").replace("127.0.0.1", "localhost");
    assert_eq!(r.hand_over(std::slice::from_ref(&url)), TAKEN);
    let token = r.wait(|v| v["t"] == "offer")["files"][0]["token"].clone();
    assert!(r.run(json!({ "c": "probe", "token": token })));
    let p = r.wait(|v| v["t"] == "probed");
    let note = p["note"].as_str().unwrap();
    assert!(note.contains("files to browsers only"), "{note}");
    assert_eq!(r.hand_over(&[url]), REFUSED);
    assert_eq!(r.hand_over(&[r.server.url("/other")]), TAKEN);
}

#[test]
fn what_is_offered() {
    let r = Rig::new("offers");
    for (bad, want) in [("hello", REFUSED), (r#"{"v":1,"type":"ping"}"#, TAKEN)] {
        assert_eq!(r.browser(bad), want);
    }
    assert_eq!(r.browser(r#"{"v":1,"type":"open"}"#), TAKEN);
    r.wait(|v| v["t"] == "open");
    // A second copy with the same data.
    assert!(Core::start(r.dir.join("data"), Arc::new(|| {})).is_err());
    assert!(crate::listen::elsewhere(&r.dir.join("data"), true));
    r.wait(|v| v["t"] == "open");
    assert!(!crate::listen::elsewhere(&r.dir.join("none"), false));
    let page = r#"{"v":1,"type":"video","page":{"url":"https://a.test/w","title":"T"}}"#;
    assert_eq!(r.browser(page), TAKEN);
    let v = r.wait(|v| v["t"] == "video");
    assert_eq!(v["title"], "T");
    // A choice that was never offered.
    assert!(!r.run(
        json!({ "c": "add", "token": v["token"], "name": "x", "dir": "/tmp", "start": "now", "existing": "ask", "choice": 0 })
    ));
    assert!(!r.run(json!({ "c": "offer", "text": "nothing here" })));
    assert!(!r.core.command("nonsense"));
    // Videos leave the batch, each once.
    let y = "https://youtu.be/aqz-KE-bpKQ";
    let text = format!("{y} {y} https://me:pw@a.test/a.zip https://a.test/b.zip");
    assert!(r.run(json!({ "c": "offer", "text": text })));
    let all = r.core.drain().unwrap();
    let kinds: Vec<_> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["t"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["video", "offer"]);
    assert!(!all.to_string().contains("pw"));
    // The browser hears when there are too many.
    let many: Vec<_> = (0..500).map(|n| format!("https://a.test/{n}")).collect();
    let taken = (0..5).map(|_| r.hand_over(&many)).filter(|a| *a == TAKEN);
    assert_eq!(taken.count(), 3);
    let tokens: Vec<_> = r.core.lock().offers.keys().copied().collect();
    assert!(r.run(json!({ "c": "dismiss", "tokens": tokens })));
    assert_eq!(r.hand_over(&many), TAKEN);
}

#[test]
fn a_client_that_says_nothing_holds_nobody_up_for_long() {
    let r = Rig::new("silent");
    let _quiet = UnixStream::connect(socket_path(&r.dir.join("data"))).unwrap();
    let t0 = Instant::now();
    assert_eq!(r.browser(r#"{"v":1,"type":"ping"}"#), TAKEN);
    assert!(t0.elapsed() < Duration::from_secs(3));
}

#[test]
fn chunks_are_parts_of_the_whole() {
    let seg = |start, end, done, active| SegmentView {
        start,
        end,
        done,
        active,
    };
    let mut d = Details {
        progress: Progress::default(),
        segments: vec![seg(0, Some(50), 50, false), seg(50, None, 25, true)],
        connections: vec![],
    };
    assert!(chunks(&d).is_empty());
    d.progress.size = Some(100);
    let want = [[0.0, 0.5, 0.5, 0.0], [0.5, 1.0, 0.75, 1.0]];
    assert_eq!(chunks(&d), want);
}

/// Adds a slow file and stops it when a part has arrived.
fn part_of(r: &Rig, name: &str, size: u64) -> u64 {
    let mut res = Resource::new(size, 7);
    res.throttle = Some(10_000);
    r.server.set(&format!("/{name}"), res);
    let url = r.server.url(&format!("/{name}"));
    r.run(json!({ "c": "offer", "text": url }));
    let f = r.wait(|v| v["t"] == "offer")["files"][0].clone();
    r.run(
        json!({ "c": "add", "token": f["token"], "name": name, "dir": r.dir.join("out"),
        "start": "now", "existing": "ask" }),
    );
    let id = r.wait(|v| v["t"] == "row" && v["working"] == true)["id"].clone();
    let end = Instant::now() + Duration::from_secs(10);
    while r.core.progress()[0]["part"].as_f64().unwrap_or(0.0) < 0.1 {
        assert!(Instant::now() < end, "{}", r.core.progress());
        r.core.drain();
        r.rest.borrow_mut().clear();
        std::thread::sleep(Duration::from_millis(20));
    }
    r.run(json!({ "c": "stop", "ids": [id] }));
    r.wait(|v| v["t"] == "row" && v["id"] == id && v["canResume"] == true);
    // The address works no longer.
    r.server.set(&format!("/{name}"), Resource::new(1, 1));
    id.as_u64().unwrap()
}

#[test]
fn an_expired_link_goes_on_from_the_browser() {
    let r = Rig::new("renew");
    let id = part_of(&r, "a.zip", 400_000);
    let mut fresh = Resource::new(400_000, 7);
    fresh.cookie = Some("s=secret".into());
    r.server.set("/fresh", fresh);
    let from_browser = |path: &str, more: Value| {
        let u = r.server.url(path);
        let mut i = json!({ "url": u, "cookies": [{ "url": u, "header": "s=secret" }] });
        i.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        r.browser(&json!({ "v": 1, "type": "add", "items": [i] }).to_string())
    };
    // The name fits but the file does not: a download like any other.
    r.server.set("/other/a.zip", Resource::new(9_000, 3));
    r.run(json!({ "c": "renew", "id": id }));
    from_browser("/other/a.zip", json!({}));
    let v = r.wait(|v| v["t"] == "offer" || v["t"] == "renewed");
    assert_eq!(v["files"][0]["name"], "a.zip", "{v}");
    // The same when it is typed, only that the user is told.
    let url = r.server.url("/other/a.zip");
    assert!(!r.run(json!({ "c": "refresh", "id": id, "url": "nonsense" })));
    r.run(json!({ "c": "refresh", "id": id, "url": url }));
    let v = r.wait(|v| v["t"] == "renewed");
    assert!(v["note"].as_str().unwrap().contains("another file"), "{v}");
    // Nobody waits for it: also an offer.
    r.run(json!({ "c": "renew", "id": null }));
    from_browser("/fresh", json!({ "size": 400_000 }));
    r.wait(|v| v["t"] == "offer");
    r.run(json!({ "c": "renew", "id": id }));
    from_browser("/fresh", json!({ "size": 400_000 }));
    let v = r.wait(|v| v["t"] == "offer" || v["t"] == "renewed");
    assert_eq!((&v["t"], &v["note"]), (&json!("renewed"), &Value::Null));
    r.wait(|v| v["t"] == "row" && v["id"] == id && v["complete"] == true);
    let got = std::fs::read(r.dir.join("out/a.zip")).unwrap();
    assert!(got == dm_testserver::content(7, 400_000));
    // It went on, and did not begin again. The first 4 KB are only compared.
    let log = r.server.log();
    let mut from = log.iter().filter(|l| l.path == "/fresh");
    assert!(from.all(|l| l
        .range
        .as_deref()
        .is_some_and(|r| r == "bytes=0-4095" || !r.starts_with("bytes=0-"))));
}

#[test]
fn the_schedule_starts_only_what_waits_for_it() {
    let r = Rig::new("schedule");
    let add = |name: &str, start: &str| {
        r.server.set(&format!("/{name}"), Resource::new(1000, 1));
        let url = r.server.url(&format!("/{name}"));
        r.run(json!({ "c": "offer", "text": url }));
        let f = r.wait(|v| v["t"] == "offer")["files"][0].clone();
        r.run(
            json!({ "c": "add", "token": f["token"], "name": name, "dir": r.dir.join("out"),
            "start": start, "existing": "ask" }),
        );
        r.wait(|v| v["t"] == "row" && v["name"] == name)
    };
    let v = add("tonight.zip", "schedule");
    assert_eq!(
        (&v["scheduled"], &v["badge"]),
        (&json!(true), &json!("Queued"))
    );
    let later = add("later.zip", "later")["id"].clone();
    // Several files added at once start the main queue, and not this one.
    add("now.zip", "queue");
    r.wait(|v| v["t"] == "row" && v["name"] == "now.zip" && v["complete"] == true);
    assert!(!r.dir.join("out/tonight.zip").exists());
    let now = crate::win32::local_time(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64,
    );
    let minute = u16::from(now.hour) * 60 + u16::from(now.minute);
    r.run(
        json!({ "c": "schedule", "at_once": 2, "schedule": { "enabled": true,
        "start_min": minute, "stop_min": null, "days": 127, "once_date": null } }),
    );
    let o = r.wait(|v| v["options"]["schedule"]["enabled"] == true);
    assert_eq!(o["options"]["schedule"]["start_min"], minute);
    r.wait(|v| v["t"] == "row" && v["name"] == "tonight.zip" && v["complete"] == true);
    assert!(!r.dir.join("out/later.zip").exists());
    let row = |v: &Value| v["t"] == "row" && v["id"] == later;
    r.run(json!({ "c": "enqueue", "ids": [later], "on": true }));
    r.wait(|v| row(v) && v["scheduled"] == true);
    r.run(json!({ "c": "enqueue", "ids": [later], "on": false }));
    r.wait(|v| row(v) && v["scheduled"] == false);
}

#[test]
fn quick_changes_of_the_settings_all_stay() {
    let r = Rig::new("settings");
    let sites = json!([{ "pattern": "https://A.test/x", "connections": 2 },
        { "pattern": "*.b.test", "connections": 1 }, { "pattern": "a.test", "connections": 4 }]);
    let proxy = |host: Value, port: u16, user: &str, password: &str| {
        r.run(
            json!({ "c": "proxy", "host": host, "port": port, "user": user, "password": password }),
        )
    };
    assert!(r.run(json!({ "c": "sites", "sites": sites })));
    assert!(proxy("http://Proxy.test/".into(), 3128, "me", "pw-9"));
    assert!(r.run(
        json!({ "c": "types", "category": "Video", "extensions": "*.MP4, zip", "dir": "/tmp/v" })
    ));
    let v = r.wait(|v| v["t"] == "options" && v["options"]["types"][4]["dir"] == "/tmp/v");
    let o = &v["options"];
    assert_eq!(
        o["sites"],
        json!([{ "pattern": "*.b.test", "connections": 1 }, { "pattern": "a.test", "connections": 4 }])
    );
    assert_eq!(o["proxy"], json!({ "host": "proxy.test", "port": 3128 }));
    assert_eq!(o["proxyUser"], "me");
    assert_eq!(o["types"][4]["extensions"], "mp4 zip");
    // A type belongs to one category.
    let zips = o["types"][0]["extensions"].as_str().unwrap();
    assert!(zips.starts_with("rar"), "{zips}");
    // What cannot be used changes nothing.
    for (host, port, user, password) in [
        ("a b", 1, "", ""),
        ("", 1, "", ""),
        ("p.test", 0, "", ""),
        ("p.test", 1, "you", ""),
        ("p.test", 1, "a:b", "x"),
    ] {
        assert!(!proxy(host.into(), port, user, password), "{host} {user}");
    }
    assert!(!r.run(json!({ "c": "sites", "sites": [{ "pattern": "a b", "connections": 1 }] })));
    assert!(!r.run(json!({ "c": "types", "category": "General", "extensions": "", "dir": "/tmp" })));
    // Refused by the engine: the app hears what is still true.
    r.run(json!({ "c": "sites", "sites": [{ "pattern": "a.test", "connections": 99 }] }));
    r.wait(|v| v["t"] == "error");
    let v = r.core.state();
    assert_eq!(v["options"]["sites"].as_array().unwrap().len(), 2);
    // The saved password stays where it is, and is never told.
    assert!(proxy("p.test".into(), 1, "me", ""));
    assert_eq!(r.core.lock().proxy_user, "me");
    assert!(!r.core.state().to_string().contains("pw-9"));
    let kept = std::fs::read_to_string(r.dir.join("data").join(UI_FILE)).unwrap();
    assert_eq!(kept, r#"{"proxy_user":"me"}"#);
    assert!(proxy(Value::Null, 0, "", ""));
    r.wait(|v| v["t"] == "options" && v["options"]["proxy"].is_null());
}

#[test]
fn it_tells_when_everything_is_finished() {
    let r = Rig::new("done");
    r.run(json!({ "c": "whenDone", "on": true }));
    r.server.set("/a.zip", Resource::new(1000, 1));
    let url = r.server.url("/a.zip");
    r.run(json!({ "c": "offer", "text": url }));
    let f = r.wait(|v| v["t"] == "offer")["files"][0].clone();
    r.run(
        json!({ "c": "add", "token": f["token"], "name": "a.zip", "dir": r.dir.join("out"),
        "start": "now", "existing": "ask" }),
    );
    r.wait(|v| v["t"] == "finished");
    assert!(r.dir.join("out/a.zip").exists());
}

const LIST: &str = "https://www.youtube.com/playlist?list=PL1";

fn three() -> Value {
    let one = |n: u64| json!({ "_type": "url", "ie_key": "Youtube", "title": format!("T\u{202e}{n}"), "url": format!("https://v.example/{n}"), "duration": 60 + n });
    json!({ "_type": "playlist", "title": "My list", "entries": [one(1), one(2), one(3)] })
}

#[test]
fn the_picked_videos_of_a_list() {
    let r = Rig::new("list");
    r.yt_dlp(three());
    // Known by its address, wherever it comes from.
    assert!(r.run(json!({ "c": "offer", "text": format!("{LIST} {LIST}") })));
    let v = r.wait(|v| v["t"] == "list");
    assert_eq!((&v["url"], &v["ok"]), (&json!(LIST), &json!(false)));
    assert_eq!(r.hand_over(&[LIST.into()]), TAKEN);
    r.wait(|v| v["t"] == "list");
    let token = v["token"].clone();
    let add = |picked: Value, dir: Value, start: &str| {
        r.run(
            json!({ "c": "addList", "token": token, "picked": picked, "quality": { "UpTo": 720 },
                "dir": dir, "start": start }),
        )
    };
    let out = json!(r.dir.join("out"));
    // Not before it is known what is in it.
    assert!(!add(json!([0]), out.clone(), "later"));
    assert!(r.run(json!({ "c": "probe", "token": token })));
    let v = r.wait(|v| v["t"] == "listed");
    assert_eq!((&v["title"], &v["cut"]), (&json!("My list"), &json!(false)));
    assert_eq!(
        v["entries"][1],
        json!({ "title": "T2", "length": "1 min 2 sec" })
    );
    assert!(!add(json!([3]), out.clone(), "later"));
    // Refused: it can be sent again as it is.
    assert!(add(json!([2, 0]), json!("not/a/full/path"), "later"));
    assert!(!add(json!([2, 0]), out.clone(), "later"));
    let v = r.wait(|v| v["t"] == "refused");
    assert_eq!(v["token"], token);
    assert!(!v["note"].as_str().unwrap().is_empty());
    assert!(r.core.lock().downloads.is_empty());
    assert!(add(json!([2, 0]), out, "later"));
    r.wait(|v| v["t"] == "added" && v["token"] == token);
    let mut got: Vec<_> = r.core.lock().downloads.values().cloned().collect();
    got.sort_by_key(|i| i.id);
    assert_eq!(got.len(), 2);
    assert!(got[0].file_name.contains('3') && got[1].file_name.contains('1'));
    for i in got {
        assert_eq!((i.status, i.category), (Status::Stopped, Category::Video));
        assert_eq!(i.queue, None);
    }
    assert!(!r.core.lock().queue(MAIN_QUEUE).unwrap().running);
}

#[test]
fn a_list_started_now_uses_the_main_queue() {
    let r = Rig::new("list-now");
    r.yt_dlp(three());
    // An address that does not look like one, with the video that was open in it.
    let token = r.look_for(
        "list",
        "https://www.youtube.com/watch?v=aqz-KE-bpKQ&list=PL1",
    );
    r.wait(|v| v["t"] == "listed" && v["ok"] == true);
    let add = json!({ "c": "addList", "token": token, "picked": [0, 1, 2], "quality": "SoundOnly",
        "dir": r.dir.join("out"), "start": "now" });
    assert!(r.run(add));
    r.wait(|v| v["t"] == "added");
    r.until(|| {
        r.core.drain();
        r.core.lock().queue(MAIN_QUEUE).unwrap().running
    });
    let n = r.core.lock();
    assert_eq!(n.downloads.len(), 3);
    let in_main = |i: &DownloadInfo| i.queue == Some(MAIN_QUEUE) && i.category == Category::Music;
    assert!(n.downloads.values().all(in_main));
}

#[test]
fn a_question_that_is_closed_or_asked_again_gets_no_old_answer() {
    let r = Rig::new("stale");
    r.yt_dlp(Value::Null);
    let token = r.look_for("list", LIST);
    r.until(|| r.calls() == 1);
    // Asked again, the first one is given up, and answers no more.
    r.yt_dlp(three());
    assert!(r.run(json!({ "c": "probe", "token": token })));
    let v = r.wait(|v| v["t"] == "listed");
    assert_eq!((&v["ok"], &v["token"]), (&json!(true), &token));
    r.quiet(&token);
    r.yt_dlp(Value::Null);
    let token = r.look_for("list", LIST);
    r.until(|| r.calls() == 3);
    assert!(r.run(json!({ "c": "dismiss", "tokens": [token] })));
    r.quiet(&token);
    assert!(!r.run(json!({ "c": "probe", "token": token })));

    let mut slow = Resource::new(100_000, 1);
    slow.throttle = Some(1000);
    r.server.set("/slow", slow);
    let token = r.look_for("page", &r.server.url("/slow"));
    r.until(|| r.server.log().iter().any(|l| l.path == "/slow"));
    assert!(r.run(json!({ "c": "dismiss", "tokens": [token] })));
    r.quiet(&token);
    // Closed at the moment the answer is already there.
    r.html("/p", "<a href=a.zip>A</a>");
    let token = r.look_for("page", &r.server.url("/p"));
    r.until(|| r.server.log().iter().any(|l| l.path == "/p"));
    std::thread::sleep(Duration::from_millis(200));
    assert!(r.run(json!({ "c": "dismiss", "tokens": [token] })));
    r.quiet(&token);
}

#[test]
fn a_list_that_cannot_be_read() {
    let r = Rig::new("no-list");
    // No yt-dlp at all.
    let token = r.look_for("list", LIST);
    let v = r.wait(|v| v["t"] == "listed");
    assert_eq!((&v["ok"], &v["update"]), (&json!(false), &json!(false)));
    // The same question can be tried again.
    r.yt_dlp(json!({ "title": "Now", "is_live": true, "live_status": "is_live" }));
    assert!(r.run(json!({ "c": "probe", "token": token })));
    let v = r.wait(|v| v["t"] == "listed");
    let note = v["note"].as_str().unwrap();
    assert!(note.contains("live broadcast"), "{note}");
    // Lists and pages are read over the web, one at a time.
    let y = "https://a.test/1 https://a.test/2";
    for kind in ["list", "page"] {
        for bad in ["ftp://a.test/x", "hello", y] {
            let c = json!({ "c": "offer", "text": bad, "kind": kind });
            assert!(!r.run(c), "{kind} {bad}");
        }
    }
}

#[test]
fn the_picked_links_of_a_page() {
    let r = Rig::new("page");
    let page = format!(
        "<title>Files</title><a href=/a.zip>The &#x202e;file</a><a href=b.pdf><b>B</b></a>\
         <a href=https://other.test/c.zip>C</a><a href=ftp://other.test/d.zip>D</a>\
         <a href={y}aqz-KE-bpKQ>Film 1</a><a href={y}aqz-KE-bpKR>Film 2</a>",
        y = "https://youtu.be/"
    );
    let mut res = Resource::new(page.len() as u64, 1);
    res.bytes = Some(Arc::new(page.into()));
    res.auth = Some(("me".into(), "pw-7".into()));
    r.server.set("/list", res);
    let mut a = Resource::new(1000, 1);
    a.auth = Some(("me".into(), "pw-7".into()));
    r.server.set("/a.zip", a);
    let url = r.server.url("/list");
    let token = r.look_for("page", &url);
    let v = r.wait(|v| v["t"] == "read");
    assert_eq!((&v["ok"], &v["auth"]), (&json!(false), &json!(true)));
    let login = json!({ "user": "me", "password": "pw-7" });
    assert!(r.run(json!({ "c": "probe", "token": token, "login": login })));
    let v = r.wait(|v| v["t"] == "read");
    assert!(!v.to_string().contains("pw-7"));
    assert_eq!((&v["title"], &v["cut"]), (&json!("Files"), &json!(false)));
    let links = v["links"].as_array().unwrap();
    assert_eq!(links.len(), 6);
    assert_eq!(
        links[0],
        json!({ "name": "a.zip", "text": "The file", "url": r.server.url("/a.zip"),
            "category": "Compressed", "elsewhere": false })
    );
    assert_eq!(links[2]["elsewhere"], true);

    let take = |picked: Value| r.run(json!({ "c": "takeLinks", "token": token, "picked": picked }));
    assert!(!take(json!([])));
    assert!(!take(json!((0..2001).map(|_| 0).collect::<Vec<_>>())));
    assert!(take(json!([0, 2, 3, 4, 5])));
    // Files are asked about as those of the browser are.
    let v = r.wait(|v| v["t"] == "offer");
    let files = v["files"].as_array().unwrap();
    let names: Vec<_> = files.iter().map(|f| f["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["a.zip", "c.zip", "d.zip"]);
    // Several videos are one list, about which nobody has to be asked.
    assert_eq!(r.wait(|v| v["t"] == "list")["ok"], true);
    let l = r.wait(|v| v["t"] == "listed");
    assert_eq!(l["entries"][1]["title"], "Film 2");
    assert_eq!(r.calls(), 0);
    r.wait(|v| v["t"] == "added" && v["token"] == token);
    assert!(!take(json!([0])));
    // The login stays with its site.
    {
        let n = r.core.lock();
        let of = |f: &Value| match &n.offers[&f["token"].as_u64().unwrap()].what {
            What::File { request, .. } => request.clone(),
            _ => panic!(),
        };
        assert!(of(&files[0]).credentials.is_some());
        assert_eq!(of(&files[0]).referer.as_deref(), Some(&*url));
        assert!(of(&files[1]).credentials.is_none());
        assert!(of(&files[2]).credentials.is_none());
    }
    let add = json!({ "c": "add", "token": files[0]["token"], "name": "a.zip",
        "dir": r.dir.join("out"), "start": "queue", "existing": "keep" });
    assert!(r.run(add));
    r.wait(|v| v["t"] == "row" && v["complete"] == true);

    r.html("/none", "<p>Nothing</p>");
    r.look_for("page", &r.server.url("/none"));
    let v = r.wait(|v| v["t"] == "read");
    assert_eq!((&v["ok"], &v["links"]), (&json!(true), &json!([])));
}

#[test]
fn a_recording_is_ended_and_kept() {
    let r = Rig::new("live");
    // One second of a film each, as far as anyone looks.
    let mut piece = vec![7u8; 188 * 20];
    piece.iter_mut().step_by(188).for_each(|b| *b = 0x47);
    let bytes = |b: Vec<u8>| {
        let mut res = Resource::new(b.len() as u64, 1);
        res.bytes = Some(Arc::new(b));
        res
    };
    r.server.set("/1.ts", bytes(piece.clone()));
    r.html(
        "/x.m3u8",
        "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n1.ts\n",
    );
    r.yt_dlp(
        json!({ "id": "s", "title": "A show", "is_live": true, "live_status": "is_live",
        "formats": [{ "format_id": "5", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a",
            "height": 180, "protocol": "m3u8_native", "url": r.server.url("/x.m3u8") }] }),
    );
    r.run(json!({ "c": "offer", "text": "https://youtu.be/aqz-KE-bpKQ" }));
    let token = r.wait(|v| v["t"] == "video")["token"].clone();
    r.run(json!({ "c": "probe", "token": token }));
    let v = r.wait(|v| v["t"] == "looked");
    assert_eq!((&v["ok"], &v["live"]), (&json!(true), &json!(true)), "{v}");
    let add = json!({ "c": "add", "token": token, "name": "show.mp4", "dir": r.dir.join("out"),
        "start": "now", "existing": "ask", "choice": 0 });
    assert!(r.run(add));
    let v = r.wait(|v| v["t"] == "row" && v["recording"] == true);
    assert_eq!((&v["lossy"], &v["canStop"]), (&json!(false), &json!(true)));
    let id = v["id"].clone();
    r.until(|| {
        r.core.drain();
        let p = r.core.progress();
        p[0]["detail"].as_str().is_some_and(|d| d.contains("KB"))
    });
    r.run(json!({ "c": "stop", "ids": [id] }));
    let v = r.wait(|v| v["t"] == "row" && v["complete"] == true);
    // `live` stays with it, but nothing is recorded any more.
    assert!(r.core.lock().downloads.values().all(|i| i.live));
    assert_eq!(
        (&v["recording"], &v["lossy"]),
        (&json!(false), &json!(false))
    );
    let file = r.dir.join("out").join(v["name"].as_str().unwrap());
    assert_eq!(std::fs::read(file).unwrap(), piece);
}

#[test]
fn what_is_said_of_a_broadcast() {
    let r = Rig::new("live-words");
    let mut i = crate::model::tests::info(1, "a.mp4", None, Status::Connecting);
    (i.live, i.resumable) = (true, Some(false));
    let get = |i: &DownloadInfo| {
        let v = r.core.lock().row(i);
        (
            v["recording"] == true,
            v["badge"].as_str().unwrap().to_owned(),
        )
    };
    // Nothing there yet: an ordinary stop.
    assert!(!get(&i).0);
    i.downloaded = 5;
    assert!(get(&i).0);
    i.status = Status::Stopped;
    assert_eq!(get(&i), (false, "Stopped".into()));
    i.status = Status::Assembling;
    assert!(!get(&i).0);
    (i.live, i.status) = (false, Status::Downloading);
    assert!(!get(&i).0);
    assert_eq!(r.core.lock().row(&i)["lossy"], true);
}

#[test]
fn files_of_an_ftp_server() {
    let r = Rig::new("ftp");
    let ftp = dm_testserver::FtpServer::start().unwrap();
    ftp.file("pub/a b.bin", 5000, 7);
    let url = ftp.url("pub/a%20b.bin");
    assert!(r.run(json!({ "c": "offer", "text": format!("Look: {url}") })));
    let token = r.wait(|v| v["t"] == "offer")["files"][0]["token"].clone();
    let login = json!({ "user": "me", "password": "pw" });
    assert!(r.run(json!({ "c": "probe", "token": token, "login": login })));
    let v = r.wait(|v| v["t"] == "probed");
    assert_eq!((&v["ok"], &v["name"]), (&json!(true), &json!("a b.bin")));
    let add = json!({ "c": "add", "token": token, "name": "a b.bin", "dir": r.dir.join("out"),
        "start": "now", "existing": "ask" });
    assert!(r.run(add));
    r.wait(|v| v["t"] == "row" && v["complete"] == true);
    let size = std::fs::metadata(r.dir.join("out/a b.bin")).unwrap().len();
    assert_eq!(size, 5000);
}

#[test]
fn a_torrent_from_a_file_and_a_magnet() {
    let r = Rig::new("torrent");
    let file = r.dir.join("x.torrent");
    let data = "d4:infod5:filesld6:lengthi3e4:pathl1:aeed6:lengthi2000e4:pathl1:beee4:name4:Pack\
                12:piece lengthi16384e6:pieces0:ee";
    std::fs::write(&file, data).unwrap();
    assert!(!r.run(json!({ "c": "openTorrent", "path": r.dir.join("none") })));
    assert!(r.run(json!({ "c": "openTorrent", "path": file })));
    let token = r.wait(|v| v["t"] == "torrent")["token"].clone();
    assert!(r.run(json!({ "c": "probe", "token": token })));
    let v = r.wait(|v| v["t"] == "opened");
    assert_eq!((&v["ok"], &v["name"]), (&json!(true), &json!("Pack")));
    assert_eq!(v["parts"][1]["size"], "1.95 KB");

    // The stand-in "loads" one file.
    use std::os::unix::fs::PermissionsExt;
    let exe = r.dir.join("aria2c");
    let sh = "#!/bin/sh\ncat >/dev/null\nmkdir Pack && printf abc >Pack/a\n";
    std::fs::write(&exe, sh).unwrap();
    std::fs::set_permissions(&exe, PermissionsExt::from_mode(0o755)).unwrap();
    let add = |picked: &[usize]| {
        r.run(
            json!({ "c": "addTorrent", "token": token, "picked": picked, "name": "Pack",
            "dir": r.dir.join("out"), "start": "now" }),
        )
    };
    assert!(!add(&[7]));
    assert!(add(&[0]));
    let row = r.wait(|v| v["t"] == "row" && v["complete"] == true);
    assert_eq!(row["canRefresh"], false);
    assert_eq!(std::fs::read(r.dir.join("out/Pack/a")).unwrap(), b"abc");

    let magnet = format!("magnet:?xt=urn:btih:{}&tr=http://t.test/a", "ab".repeat(20));
    let text = format!("{magnet}\n{}", r.server.url("/x.zip"));
    assert!(!r.run(json!({ "c": "offer", "text": magnet, "kind": "list" })));
    assert!(r.run(json!({ "c": "offer", "text": text })));
    r.wait(|v| v["t"] == "torrent");
    let files = r.wait(|v| v["t"] == "offer")["files"].clone();
    assert_eq!(files.as_array().unwrap().len(), 1);
}
