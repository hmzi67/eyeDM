use super::*;
use dm_api::browser::socket_path;
use dm_testserver::{Resource, TestServer};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

struct Rig {
    core: Arc<Core>,
    server: TestServer,
    dir: PathBuf,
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
        };
        // Never the real Downloads folder.
        r.run(json!({ "c": "options", "connections": 4, "limit": null, "dir": r.dir.join("out"), "at_once": 2 }));
        r.wait(|v| v["t"] == "options" && v["connections"] == 4);
        r
    }
    fn run(&self, c: Value) -> bool {
        self.core.command(&c.to_string())
    }
    /// The first event like this from now on; those before it are dropped.
    fn wait(&self, f: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(10);
        while Instant::now() < end {
            for v in self.core.drain().iter().flat_map(|v| v.as_array().unwrap()) {
                if f(v) {
                    return v.clone();
                }
            }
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
