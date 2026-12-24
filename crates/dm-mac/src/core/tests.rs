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
        let r = Rig {
            core: Core::start(dir.join("data"), Arc::new(|| {})).unwrap(),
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
