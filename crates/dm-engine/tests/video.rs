//! Videos, with a stand-in for yt-dlp (tests/fake). For the real one see video_real.rs.
mod common;
#[path = "fake/content.rs"]
mod content;
use common::*;
use content::{content, HEADER};
use dm_api::*;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const PAGE: &str = "https://video.example/watch?v=SECRETID&t=1";
const BOTH: &str = "1|0|1080@60|mp4|299+140";

struct Video {
    r: Rig,
}

fn formats() -> Value {
    let f = |id: &str, h: u32, v: &str, a: &str, ext: &str| {
        json!({"format_id": id, "ext": ext, "vcodec": v, "acodec": a, "height": h,
            "protocol": "https", "filesize": 300_000})
    };
    json!([
        f("140", 0, "none", "mp4a.40.2", "m4a"),
        f("18", 360, "avc1", "mp4a", "mp4"),
        f("299", 1080, "avc1", "none", "mp4"),
        f("401", 2160, "av01", "none", "mp4"),
    ])
}

const YT_DLP: &str = common::program("yt-dlp", "yt-dlp.exe");
const FFMPEG: &str = common::program("ffmpeg", "ffmpeg.exe");

fn info() -> Value {
    json!({"title": "A film: part 1/2", "duration": 61.4, "formats": formats()})
}

impl Video {
    fn new(script: Value) -> Video {
        let r = Rig::new();
        r.close();
        let tools = r.dir.path().join("tools");
        fs::create_dir(&tools).unwrap();
        let exe = tools.join(YT_DLP);
        fs::copy(env!("CARGO_BIN_EXE_fake-ytdlp"), &exe).unwrap();
        let ffmpeg = tools.join(FFMPEG);
        fs::copy(&exe, &ffmpeg).unwrap();
        *r.video.borrow_mut() = dm_engine::VideoTools {
            yt_dlp: Some(exe),
            ffmpeg: Some(ffmpeg),
            node: Some(tools.join("none.exe")),
        };
        let v = Video { r };
        v.script(script);
        v.r.open();
        v
    }
    fn tools(&self) -> PathBuf {
        self.r.dir.path().join("tools")
    }
    fn script(&self, s: Value) {
        fs::write(self.tools().join("script.json"), s.to_string()).unwrap();
    }
    fn calls(&self) -> Vec<Value> {
        let s = fs::read_to_string(self.tools().join("calls.log")).unwrap_or_default();
        let v: Vec<Value> = s
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert!(!v.contains(&json!("COLLISION")), "two in one folder");
        v
    }
    fn config(&self) -> Vec<String> {
        let c = self.calls().pop().unwrap();
        serde_json::from_value(c["config"].clone()).unwrap()
    }
    /// No process of the stand-in is left: each holds a file as long as it lives.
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
    fn page(&self) -> VideoPage {
        VideoPage {
            url: PAGE.into(),
            ..Default::default()
        }
    }
    fn item(&self, key: &str) -> AddVideo {
        AddVideo {
            page: self.page(),
            choice: VideoChoice {
                key: key.into(),
                label: "from the interface".into(),
                file_name: String::new(),
                size: Some(600_000),
                size_is_estimate: false,
                sound_only: false,
            },
            dir: self.r.out(),
            file_name: "film.mp4".into(),
            category: Category::Video,
            description: String::new(),
            start: StartMode::Now,
            on_existing: OnExisting::AutoRename,
        }
    }
    fn try_add(&self, item: AddVideo) -> Result<DownloadId, EngineError> {
        let from = self.r.mark();
        self.r.send(Command::AddVideo {
            req: RequestId(900),
            item,
        });
        self.r.wait(from, |e| match e {
            Event::AddDone { req, result } if req.0 == 900 => Some(result.clone()),
            _ => None,
        })
    }
    fn add(&self, key: &str) -> DownloadId {
        self.try_add(self.item(key)).unwrap()
    }
    fn probe(&self, page: VideoPage) -> Result<VideoInfo, EngineError> {
        let from = self.r.mark();
        self.r.send(Command::ProbeVideo {
            req: RequestId(901),
            page,
        });
        self.r.wait(from, |e| match e {
            Event::VideoProbed { req, result } if req.0 == 901 => Some(result.clone()),
            _ => None,
        })
    }
    fn update(&self) -> Result<String, EngineError> {
        let from = self.r.mark();
        self.r.send(Command::UpdateVideoTool(RequestId(902)));
        self.updated(from)
    }
    fn updated(&self, from: usize) -> Result<String, EngineError> {
        self.r.wait(from, |e| match e {
            Event::VideoToolUpdated { req, result } if req.0 == 902 => Some(result.clone()),
            _ => None,
        })
    }
    fn folder(&self, id: DownloadId) -> PathBuf {
        self.r.data().join("downloads").join(id.0.to_string())
    }
    fn work(&self, id: DownloadId) -> PathBuf {
        self.folder(id).join("video")
    }
    fn state(&self, id: DownloadId) -> String {
        fs::read_to_string(self.folder(id).join("state.json")).unwrap()
    }
    fn check(&self, name: &str, parts: &[(&str, u64)]) {
        let want: Vec<u8> = parts.iter().flat_map(|(f, n)| content(f, *n)).collect();
        let got = fs::read(self.r.out().join(name)).unwrap();
        assert_eq!(got.len(), want.len());
        assert!(got == want, "wrong content");
        let l = self.r.listing();
        assert!(!l.iter().any(|n| n.ends_with(".part")), "{l:?}");
    }
    /// Another EyeDM that goes on with the first download until it is killed.
    fn child(&self) -> std::process::Child {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["child_process", "--exact"])
            .env(VAR, self.r.dir.path())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }
    fn receiving(&self, id: DownloadId, more_than: u64) {
        self.r.until("bytes", || self.r.downloaded(id) > more_than);
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.r.close();
            assert!(self.nothing_runs(), "a process outlived the engine");
            self.calls();
            let tmp = self.r.data().join("video-tmp");
            let left = fs::read_dir(tmp).map_or(0, |d| d.count());
            assert_eq!(left, 0, "left-overs of questions");
        }
    }
}

fn slow() -> Value {
    json!({"info": info(), "rate": 200_000})
}

fn both() -> [(&'static str, u64); 2] {
    [("299", 300_000), ("140", 300_000)]
}

fn failed(e: VideoError) -> EngineError {
    EngineError::Video(e)
}

#[test]
fn asks_and_downloads() {
    let v = Video::new(json!({"info": info()}));
    let mut page = v.page();
    page.title = Some("the page's title".into());
    page.user_agent = Some("Browser/1 'x' \"y\" # z".into());
    let i = v.probe(page.clone()).unwrap();
    assert_eq!(i.title, "A film: part 1/2");
    assert_eq!(i.duration_secs, Some(61));
    let labels: Vec<&str> = i.choices.iter().map(|c| &*c.label).collect();
    assert_eq!(
        labels,
        ["2160p MP4", "1080p MP4", "360p MP4", "Sound only M4A"]
    );
    assert_eq!(i.default_choice, 1);
    assert_eq!(i.choices[1].file_name, "A film_ part 1_2.mp4");
    assert_eq!(i.choices[3].file_name, "A film_ part 1_2.m4a");
    assert_eq!(i.choices[1].size, Some(600_000));
    assert_eq!(i.suggested_dir, v.r.out().join("video"));

    let from = v.r.mark();
    let mut item = v.item("");
    item.page = page;
    item.choice = i.choices[1].clone();
    item.file_name = item.choice.file_name.clone();
    let id = v.try_add(item).unwrap();
    v.r.complete(from, id);
    v.check("A film_ part 1_2.mp4", &both());
    let d = v.r.info(id);
    assert_eq!(d.url, PAGE);
    assert_eq!(d.video.as_deref(), Some("1080p MP4"));
    assert_eq!((d.downloaded, d.size), (600_000, Some(600_000)));
    assert_eq!(d.category, Category::Video);
    assert!(!v.work(id).exists());
    // Marked as coming from the internet.
    assert!(common::from_internet(
        &v.r.out().join("A film_ part 1_2.mp4")
    ));

    // Nothing about the video where others can see it, and a clean environment.
    for c in v.calls() {
        let args = c["args"].to_string();
        assert!(
            !args.contains("example") && !args.contains("SECRET"),
            "{args}"
        );
        for must in [
            "--ignore-config",
            "--no-plugin-dirs",
            "--no-playlist",
            "--no-update",
        ] {
            assert!(args.contains(must), "{must}");
        }
        let env = c["env"].to_string().to_uppercase();
        for bad in ["PYTHON", "CARGO", "PROXY", "RUST"] {
            assert!(!env.contains(bad), "{env}");
        }
        let words = c["config"].to_string();
        assert!(words.contains("Browser/1 'x' \\\"y\\\" # z"), "{words}");
    }
    // Sealed in the state, also after a restart.
    let state = v.state(id);
    assert!(!state.contains("SECRETID") && !state.contains("watch"));
    v.r.close();
    v.r.open();
    let d = v.r.info(id);
    assert_eq!((d.url.as_str(), d.status), (PAGE, Status::Complete));
    assert_eq!((d.downloaded, d.size), (600_000, Some(600_000)));

    // Again, under a free name.
    let from = v.r.mark();
    v.r.send(Command::Redownload(vec![id]));
    v.r.complete(from, id);
    v.check("A film_ part 1_2 (2).mp4", &both());
}

#[test]
fn stop_ends_everything_and_resume_goes_on() {
    let v = Video::new(slow());
    let from = v.r.mark();
    let id = v.add(BOTH);
    let mut last = 0;
    for step in 1..=4u64 {
        v.receiving(id, step * 80_000);
        let d = v.r.info(id);
        assert_eq!(d.status, Status::Downloading);
        let p = v.r.api().active_progress();
        assert_eq!(p[0].1.connections, 1);
        assert_eq!(p[0].1.size, Some(600_000));
        v.r.stop(id);
        // At once, not some time later.
        assert!(v.nothing_runs());
        let have = v.r.downloaded(id);
        assert!(have >= last, "went back from {last} to {have}");
        last = have;
        assert!(!v.work(id).join("tmp").exists(), "unpacked files left");
        if step == 2 {
            v.r.close();
            v.r.open();
            assert_eq!(v.r.downloaded(id), have);
        }
        v.r.send(Command::Resume(vec![id]));
    }
    v.r.complete(from, id);
    v.check("film.mp4", &both());
    // It really went on: four new starts, but nothing fetched twice.
    let runs = v.calls().len();
    assert_eq!(runs, 5);
    let events = v.r.events.borrow();
    let rank = |s: &Status| match s {
        Status::Connecting => 0,
        Status::Downloading => 1,
        Status::Assembling => 2,
        Status::Complete => 3,
        _ => 9,
    };
    let order: Vec<u8> = events
        .iter()
        .filter_map(|e| match e {
            Event::Changed(i) if i.id == id => Some(rank(&i.status)),
            _ => None,
        })
        .collect();
    assert!(order.ends_with(&[0, 1, 2, 3]), "{order:?}");
}

/// Pieces are appended in two halves, and killed at any moment.
#[test]
fn pieces_are_never_doubled_or_torn() {
    pieces(false);
}

/// The real yt-dlp counts wrongly after going on with these; see video.rs.
#[test]
fn pieces_with_a_header() {
    pieces(true);
}

fn pieces(header: bool) {
    let v = Video::new(json!({"rate": 400_000, "pieces": 60_000, "size": 900_000,
        "header": header}));
    let from = v.r.mark();
    let mut item = v.item("1|0|720@0|mp4|hls-720");
    item.choice.size = None;
    let id = v.try_add(item).unwrap();
    let mut stops = 0;
    for n in 1..=9u64 {
        let done =
            v.r.wait_for(from, Duration::from_millis(180 + n * 37), |e| {
                matches!(e, Event::Completed(_)).then_some(())
            });
        if done.is_some() {
            break;
        }
        v.r.stop(id);
        stops += 1;
        if n % 3 == 0 {
            v.r.close();
            v.r.open();
        }
        v.r.send(Command::Resume(vec![id]));
    }
    v.r.complete(from, id);
    assert!(stops >= 4);
    if header {
        // Players skip the repeated ones.
        let f = v.r.out().join("film.mp4");
        let mut b = fs::read(&f).unwrap();
        assert!(b.starts_with(HEADER));
        let mut n = 0;
        while let Some(i) = b.windows(HEADER.len()).position(|w| w == HEADER) {
            b.drain(i..i + HEADER.len());
            n += 1;
        }
        assert!(n > 2, "never went on");
        fs::write(&f, b).unwrap();
    }
    v.check("film.mp4", &[("hls-720", 900_000)]);
}

#[test]
fn delete_while_running() {
    let v = Video::new(slow());
    let id = v.add(BOTH);
    v.receiving(id, 50_000);
    let from = v.r.mark();
    v.r.send(Command::Delete {
        ids: vec![id],
        files: DeleteFiles::TempAndFinished,
    });
    v.r.wait(from, |e| matches!(e, Event::Removed(_)).then_some(()));
    assert!(v.nothing_runs());
    assert!(!v.folder(id).exists());
    assert_eq!(v.r.listing(), Vec::<String>::new());
}

#[test]
fn delete_keeps_or_takes_the_finished_file() {
    let v = Video::new(json!({}));
    for (files, left) in [
        (DeleteFiles::TempOnly, 1),
        (DeleteFiles::TempAndFinished, 1),
    ] {
        let from = v.r.mark();
        let id = v.add("1|0|360@0|mp4|18");
        v.r.complete(from, id);
        v.r.send(Command::Delete {
            ids: vec![id],
            files,
        });
        v.r.wait(from, |e| matches!(e, Event::Removed(_)).then_some(()));
        assert_eq!(v.r.listing().len(), left);
    }
}

#[test]
fn exit_ends_downloads_and_questions() {
    let v = Video::new(slow());
    let id = v.add(BOTH);
    v.receiving(id, 50_000);
    v.script(json!({"odd": "hang"}));
    v.r.send(Command::ProbeVideo {
        req: RequestId(1),
        page: v.page(),
    });
    v.r.until("the question", || v.calls().len() == 2);
    let t0 = Instant::now();
    v.r.close();
    assert!(t0.elapsed() < Duration::from_secs(9));
    assert!(v.nothing_runs());
    v.script(slow());
    v.r.open();
    assert_eq!(v.r.status(id), Status::Stopped);
    let from = v.r.mark();
    v.r.send(Command::Resume(vec![id]));
    v.r.complete(from, id);
    v.check("film.mp4", &both());
}

#[test]
fn cancelled_question() {
    let v = Video::new(json!({"odd": "hang"}));
    let from = v.r.mark();
    v.r.send(Command::ProbeVideo {
        req: RequestId(5),
        page: v.page(),
    });
    v.r.until("the question", || v.calls().len() == 1);
    v.r.send(Command::CancelProbe(RequestId(5)));
    v.r.until("its end", || v.nothing_runs());
    let more = v.r.wait_for(from, Duration::from_millis(300), |e| {
        matches!(e, Event::VideoProbed { .. }).then_some(())
    });
    assert!(more.is_none());
}

#[test]
fn endless_output() {
    let v = Video::new(json!({"odd": "flood"}));
    let t0 = Instant::now();
    assert!(v.probe(v.page()).is_err());
    v.script(json!({"odd": "flood-errors"}));
    assert!(v.probe(v.page()).is_err());
    // As a download: lines without an end say nothing, so it is stopped by hand.
    let id = v.add(BOTH);
    std::thread::sleep(Duration::from_millis(500));
    v.r.stop(id);
    assert!(v.nothing_runs());
    assert!(t0.elapsed() < Duration::from_secs(60));
}

#[test]
fn silence_is_not_waited_for_forever() {
    let v = Video::new(json!({"odd": "hang"}));
    v.r.settings(|s| {
        s.read_timeout_secs = 1;
        s.max_retries = 0;
    });
    let from = v.r.mark();
    let id = v.add(BOTH);
    assert_eq!(v.r.failed(from, id), EngineError::Timeout);
    assert!(v.nothing_runs());
}

#[test]
fn hostile_addresses_stay_one_word() {
    let v = Video::new(json!({"info": info()}));
    for (sent, seen) in [
        (
            "http://a.example/'%20--exec=calc.exe#x",
            "http://a.example/'%20--exec=calc.exe",
        ),
        (
            "http://a.example/\"'\"'\\ --exec calc",
            "http://a.example/%22'%22'/%20--exec%20calc",
        ),
        (
            "http://a.example/x\n--exec\ncalc",
            "http://a.example/x--execcalc",
        ),
        (
            "http://ann:pw@a.example/#__youtubedl_smuggle=%7B%7D",
            "http://a.example/",
        ),
        (
            "http://bücher.example/ü$(x)`x`",
            "http://xn--bcher-kva.example/%C3%BC$(x)%60x%60",
        ),
    ] {
        let page = VideoPage {
            url: sent.into(),
            ..Default::default()
        };
        v.probe(page).unwrap();
        let words = v.config();
        assert_eq!(words.last().unwrap(), seen);
        assert_eq!(words.len(), 3, "{words:?}");
        assert!(words[..2].iter().all(|w| w.starts_with("--")));
    }
    let bad = |f: &dyn Fn(&mut VideoPage)| {
        let mut p = v.page();
        f(&mut p);
        v.probe(p).unwrap_err()
    };
    let n = v.calls().len();
    assert_eq!(
        bad(&|p| p.url = "--exec=calc".into()),
        EngineError::InvalidUrl
    );
    assert_eq!(
        bad(&|p| p.url = "file:///c:/x".into()),
        EngineError::UnsupportedScheme
    );
    assert_eq!(
        bad(&|p| p.streams = vec!["ytsearch:x".into()]),
        EngineError::UnsupportedScheme
    );
    assert!(matches!(
        bad(&|p| p.streams = vec![PAGE.into(); 6]),
        EngineError::InvalidInput(_)
    ));
    assert!(matches!(
        bad(&|p| p.user_agent = Some("a\n--exec=calc".into())),
        EngineError::InvalidInput(_)
    ));
    assert_eq!(v.calls().len(), n, "started for nothing");
}

#[test]
fn hostile_choices_and_names() {
    let v = Video::new(json!({"info": info()}));
    for key in [
        "",
        "1|0|1080@60|mp4|299\"]/b[x=\"+140",
        "1|0|video|mp4|a\n--exec=calc",
        "1|0|video|exe|18",
        "1|0|video|../../x|18",
        "1|1|video|mp4|18",
    ] {
        let r = v.try_add(v.item(key));
        assert!(matches!(r, Err(EngineError::InvalidInput(_))), "{key}");
    }
    let from = v.r.mark();
    let mut i = v.item("1|0|360@0|mp4|18");
    i.file_name = "..\\..\\evil.exe".into();
    let id = v.try_add(i).unwrap();
    v.r.complete(from, id);
    assert_eq!(v.r.listing(), ["evil.exe.mp4"]);

    let mut odd = info();
    odd["title"] = json!("..\\..\\CON\n\u{202e}\" --exec calc %(title)s");
    v.script(json!({"info": odd}));
    let i = v.probe(v.page()).unwrap();
    assert!(!i.title.contains('\n'));
    let name = &i.choices[0].file_name;
    assert!(!name.contains(['\\', '/', '"', '\n', '\u{202e}']), "{name}");
    let words = v.config();
    assert!(!words.iter().any(|w| w.contains("CON")));
}

#[test]
fn streams_when_the_page_gives_nothing() {
    let v = Video::new(json!({"pages": {
        "watch": "ERROR: Unsupported URL: https://video.example/watch",
        "ad.m3u8": "ERROR: [generic] ad: Unable to download webpage: HTTP Error 404: Not Found",
        "film.m3u8": {"title": "film", "formats": [{"format_id": "1200", "ext": "mp4",
            "height": 720, "vcodec": "avc1", "acodec": "mp4a", "protocol": "m3u8_native"}]},
    }}));
    let mut page = v.page();
    page.title = Some("A page".into());
    page.streams = vec![
        "https://cdn.example/ad.m3u8".into(),
        "https://cdn.example/film.m3u8?token=TOKEN1".into(),
    ];
    let i = v.probe(page.clone()).unwrap();
    assert_eq!(i.title, "A page");
    assert_eq!(i.choices.len(), 1);
    let mut item = v.item(&i.choices[0].key);
    item.page = page.clone();
    let from = v.r.mark();
    let id = v.try_add(item).unwrap();
    v.r.complete(from, id);
    let words = v.config();
    assert_eq!(words.iter().filter(|w| w.starts_with("http")).count(), 1);
    assert!(words.contains(&"https://cdn.example/film.m3u8?token=TOKEN1".into()));
    assert!(words.contains(&format!("--referer={PAGE}")));
    assert!(!v.state(id).contains("TOKEN1"));

    // Nothing anywhere: what the page said counts.
    page.streams.pop();
    assert_eq!(v.probe(page.clone()), Err(failed(VideoError::Unsupported)));
    // Never a way around protection.
    page.streams = vec!["https://cdn.example/film.m3u8".into()];
    for (text, e) in [
        (
            "ERROR: [DRM] The requested site is known to use DRM protection.",
            VideoError::Protected,
        ),
        ("ERROR: [x] a: Private video", VideoError::SignIn),
        (
            "ERROR: [x] a: This live event will begin in 2 hours",
            VideoError::Live,
        ),
    ] {
        v.script(json!({"pages": {"watch": text, "film": info()}}));
        assert_eq!(v.probe(page.clone()), Err(failed(e)));
    }
}

#[test]
fn missing_programs() {
    let v = Video::new(json!({"info": info()}));
    let none = v.tools().join("not-there.exe");
    v.r.close();
    v.r.video.borrow_mut().ffmpeg = Some(none.clone());
    v.r.open();
    let i = v.probe(v.page()).unwrap();
    let labels: Vec<&str> = i.choices.iter().map(|c| &*c.label).collect();
    assert_eq!(labels, ["360p MP4", "Sound only M4A"]);
    let from = v.r.mark();
    let id = v.add(BOTH);
    assert_eq!(v.r.failed(from, id), failed(VideoError::FfmpegMissing));

    v.r.close();
    v.r.video.borrow_mut().yt_dlp = Some(none);
    v.r.open();
    let missing = failed(VideoError::ToolMissing);
    assert_eq!(v.probe(v.page()), Err(missing.clone()));
    assert_eq!(v.update(), Err(missing.clone()));
    let from = v.r.mark();
    let id = v.add("1|0|360@0|mp4|18");
    assert_eq!(v.r.failed(from, id), missing);
}

#[test]
fn retries_like_other_downloads() {
    let v = Video::new(json!({"rate": 2_000_000, "fail_times": 3, "size": 400_000}));
    v.r.settings(|s| s.max_retries = 1);
    let from = v.r.mark();
    // Each try gets further, so one retry is enough for three failures.
    let id = v.add("1|0|360@0|mp4|18");
    v.r.complete(from, id);
    v.check("film.mp4", &[("18", 400_000)]);
    let events = v.r.events.borrow();
    let waits = events.iter().filter(
        |e| matches!(e, Event::Changed(i) if matches!(i.status, Status::WaitingRetry { .. })),
    );
    assert_eq!(waits.count(), 3);
    drop(events);

    // One that cannot get better fails at once.
    let _ = fs::remove_file(v.tools().join("fail_times.count"));
    v.script(json!({"fail_times": 9, "fail_text": "ERROR: [x] a: Private video. Sign in"}));
    let n = v.calls().len();
    let from = v.r.mark();
    let id = v.add("1|0|360@0|mp4|18");
    assert_eq!(v.r.failed(from, id), failed(VideoError::SignIn));
    assert_eq!(v.calls().len(), n + 1);
}

#[test]
fn formats_that_are_gone() {
    let v = Video::new(slow());
    let id = v.add(BOTH);
    v.receiving(id, 100_000);
    v.r.stop(id);
    // The same height under other names.
    let mut new = info();
    new["formats"][2]["format_id"] = json!("new-299");
    v.script(json!({"info": new, "gone": ["299"]}));
    let from = v.r.mark();
    v.r.send(Command::Resume(vec![id]));
    v.r.complete(from, id);
    v.check("film.mp4", &[("new-299", 300_000), ("140", 300_000)]);

    // No such height any more.
    new["formats"][2]["height"] = json!(720);
    v.script(json!({"info": new, "gone": ["299"]}));
    let from = v.r.mark();
    let id = v.add(BOTH);
    assert!(matches!(
        v.r.failed(from, id),
        EngineError::Video(VideoError::Failed(_))
    ));
}

#[test]
fn another_file_under_the_same_number() {
    let v = Video::new(slow());
    let id = v.add("1|0|360@0|mp4|18");
    v.receiving(id, 100_000);
    v.r.stop(id);
    v.script(json!({"size": 310_000, "rate": 1_000_000}));
    let from = v.r.mark();
    v.r.send(Command::Resume(vec![id]));
    v.r.complete(from, id);
    v.check("film.mp4", &[("18", 310_000)]);
    // The old half was thrown away: that takes a third start.
    assert_eq!(v.calls().len(), 3);
}

/// "Latest episode": the same address, format, size and all.
#[test]
fn another_film_is_never_joined_to_the_first() {
    let base = json!({"rate": 400_000, "pieces": 60_000, "size": 600_000, "film": "A"});
    let with = |k: &str, x: Value| {
        let mut s = base.clone();
        s["film"] = json!("B");
        s["rate"] = json!(2_000_000);
        s[k] = x;
        s
    };
    let v = Video::new(base.clone());
    // By its content alone, its id, its length, the number of its pieces.
    for (n, new) in [
        with("film", json!("B")),
        with("id", json!("other")),
        with("secs", json!(75)),
        with("count", json!(11)),
    ]
    .into_iter()
    .enumerate()
    {
        for key in ["1|0|360@0|mp4|18", BOTH] {
            v.script(base.clone());
            let from = v.r.mark();
            let id = v.add(key);
            // With two parts: the first is complete, the second has just begun.
            let at = if key == BOTH { 620_000 } else { 300_000 };
            v.receiving(id, at);
            v.r.stop(id);
            v.script(new.clone());
            v.r.send(Command::Resume(vec![id]));
            v.r.complete(from, id);
            let name = v.r.info(id).file_name;
            let parts: &[(&str, u64)] = match key == BOTH {
                true => &[("299B", 600_000), ("140B", 600_000)],
                false => &[("18B", 600_000)],
            };
            println!("{n} {key}");
            v.check(&name, parts);
        }
    }
}

/// ffmpeg must not even start on them, and nobody gets them as a film.
#[test]
fn lists_that_pose_as_films() {
    let v = Video::new(json!({}));
    for text in [
        "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\"/>",
        "ffconcat version 1.0\nfile 'C:/Windows/win.ini'\n",
        "#EXTM3U\n#EXTINF:1,\nfile:///C:/Windows/win.ini\n#EXT-X-ENDLIST\n",
    ] {
        for (id, key) in [
            ("140", BOTH),
            ("299", BOTH),
            ("18", "1|0|360@0|mp4|18"),
            ("140", "1|0|sound|m4a|140"),
        ] {
            v.script(json!({"bytes": {id: text}}));
            let from = v.r.mark();
            let d = v.add(key);
            let e = v.r.failed(from, d);
            assert!(
                matches!(e, EngineError::Video(VideoError::Failed(_))),
                "{e:?}"
            );
            assert_eq!(v.r.listing(), Vec::<String>::new());
        }
    }
    assert!(!v.tools().join("ffmpeg.log").exists());
    // And yt-dlp never knows of one.
    for c in v.calls() {
        let args: Vec<String> = serde_json::from_value(c["args"].clone()).unwrap();
        let at = args
            .iter()
            .find_map(|a| a.strip_prefix("--ffmpeg-location="));
        assert!(!Path::new(at.unwrap()).exists());
        assert!(args.contains(&"--fixup=never".into()));
    }
}

/// The parts look right, but what ffmpeg makes of them does not.
#[test]
fn joins_that_go_wrong() {
    let v = Video::new(json!({}));
    for how in [
        "endless",
        "full",
        "no-picture",
        "no-sound",
        "empty-sound",
        "short-sound",
        "small",
    ] {
        v.script(json!({"ffmpeg": how}));
        let from = v.r.mark();
        let t0 = Instant::now();
        let id = v.add(BOTH);
        let e = v.r.failed(from, id);
        println!("{how}: {e:?} after {:?}", t0.elapsed());
        match how {
            "full" => assert_eq!(e, EngineError::DiskFull),
            _ => assert!(matches!(e, EngineError::Video(VideoError::Failed(_)))),
        }
        assert!(v.nothing_runs());
        assert!(!v.work(id).join("joined.tmp").exists(), "{how}");
        assert_eq!(v.r.listing(), Vec::<String>::new());
    }
}

#[test]
fn stopped_while_joining() {
    let v = Video::new(json!({"merge_ms": 1500}));
    let from = v.r.mark();
    let id = v.add(BOTH);
    v.r.wait_status(from, id, |s| *s == Status::Assembling);
    v.r.until("ffmpeg", || v.tools().join("ffmpeg.log").exists());
    v.r.stop(id);
    assert!(v.nothing_runs());
    let left = v.work(id).join("joined.tmp");
    assert!(!left.exists());
    v.r.close();
    // As a crash leaves it: gone with the next start of EyeDM, not only of the download.
    fs::write(&left, "half").unwrap();
    v.r.open();
    assert!(!left.exists());
    let n = v.calls().len();
    v.r.send(Command::Resume(vec![id]));
    v.r.complete(from, id);
    v.check("film.mp4", &both());
    assert_eq!(v.calls().len(), n, "downloaded again");
}

/// After a power cut the end of a file can be there in length but not in content.
#[test]
fn only_flushed_data_counts_after_a_crash() {
    if std::env::var(VAR).is_ok() {
        return;
    }
    for pieces in [0, 60_000] {
        let v = Video::new(json!({"rate": 150_000, "pieces": pieces, "size": 1_200_000}));
        let mut i = v.item(BOTH);
        i.start = StartMode::Later;
        let id = v.try_add(i).unwrap();
        v.r.close();
        // Once in the first part, once with the first complete and the second begun.
        for wait in [6500, 5000] {
            let mut c = v.child();
            std::thread::sleep(Duration::from_millis(wait));
            c.kill().unwrap();
            c.wait().unwrap();
            v.r.until("the end of all", || v.nothing_runs());
            let s: Value = serde_json::from_str(&v.state(id)).unwrap();
            assert_eq!(s["clean"], json!(false));
            let mut hit = 0;
            for e in fs::read_dir(v.work(id)).unwrap() {
                let e = e.unwrap();
                let name = e.file_name().into_string().unwrap();
                if !name.starts_with("v.f") || name.ends_with(".ytdl") {
                    continue;
                }
                let last = |v: &Value| {
                    v.as_array()
                        .and_then(|v| v.last())
                        .map(|m| m["len"].as_u64().unwrap())
                };
                let base = name.trim_end_matches(".part");
                let sure = last(&s["video"]["trail"][base])
                    .or(s["video"]["flushed"][&name].as_u64())
                    .or(s["video"]["flushed"][format!("{base}.part")].as_u64())
                    .unwrap_or(0);
                let mut b = fs::read(e.path()).unwrap();
                println!("{name}: {sure} of {} are sure", b.len());
                hit += (b.len() as u64 > sure) as u32;
                b[sure as usize..].fill(0);
                fs::write(e.path(), b).unwrap();
            }
            println!("{hit} damaged");
        }
        v.script(json!({"pieces": pieces, "size": 1_200_000}));
        v.r.open();
        let from = v.r.mark();
        v.r.send(Command::Resume(vec![id]));
        v.r.complete(from, id);
        v.check("film.mp4", &[("299", 1_200_000), ("140", 1_200_000)]);
    }
}

#[test]
fn no_restart_before_data_flows() {
    let v = Video::new(json!({"wait_ms": 4000}));
    let from = v.r.mark();
    let id = v.add(BOTH);
    v.r.until("the start", || v.calls().len() == 1);
    v.r.send(Command::SetSpeedLimit {
        id,
        limit: Some(10_000_000),
    });
    v.r.complete(from, id);
    assert_eq!(v.calls().len(), 1);
}

#[test]
fn speed_limit_and_proxy() {
    let v = Video::new(json!({"size": 400_000}));
    v.r.settings(|s| {
        s.speed_limit = Some(200_000);
        s.proxy = ProxyMode::Http {
            host: "127.0.0.1".into(),
            port: 9,
        };
    });
    v.r.send(Command::SetSecret {
        slot: SecretSlot::Proxy,
        value: Some(creds("us@er", "p'w\"#")),
    });
    let from = v.r.mark();
    let t0 = Instant::now();
    let id = v.add("1|0|360@0|mp4|18");
    v.r.complete(from, id);
    assert!(t0.elapsed() > Duration::from_millis(1700));
    let words = v.config();
    assert!(words.contains(&"--limit-rate=200000".into()), "{words:?}");
    assert!(words.contains(&"--proxy=http://us%40er:p%27w%22%23@127.0.0.1:9".into()));

    // Changed while running: goes on with the new one.
    v.r.settings(|_| {});
    let from = v.r.mark();
    let mut i = v.item("1|0|360@0|mp4|18");
    i.file_name = "two.mp4".into();
    v.script(json!({"size": 900_000, "rate": 150_000}));
    let id = v.try_add(i).unwrap();
    v.receiving(id, 50_000);
    assert!(v.config().contains(&"--proxy=".into()));
    v.r.send(Command::SetSpeedLimit {
        id,
        limit: Some(100_000),
    });
    v.r.until("the new limit", || {
        v.config().contains(&"--limit-rate=100000".into())
    });
    v.r.send(Command::SetSpeedLimit { id, limit: None });
    v.r.complete(from, id);
    v.check("two.mp4", &[("18", 900_000)]);
}

#[test]
fn queue_with_other_downloads() {
    let v = Video::new(json!({"rate": 1_000_000}));
    let from = v.r.mark();
    let mut i = v.item("1|0|360@0|mp4|18");
    i.start = StartMode::Queue(QueueId(0));
    let a = v.try_add(i.clone()).unwrap();
    let mut plain = v.r.item("/file/200000/plain.bin", "plain.bin");
    plain.start = StartMode::Queue(QueueId(0));
    let b = v.r.add(plain);
    i.file_name = "second.mp4".into();
    let c = v.try_add(i).unwrap();
    assert_eq!(v.r.status(a), Status::Queued);
    v.r.send(Command::StartQueue(QueueId(0)));
    for id in [a, b, c] {
        v.r.complete(from, id);
    }
    assert_eq!(v.r.listing(), ["film.mp4", "plain.bin", "second.mp4"]);
}

#[test]
fn existing_files() {
    let v = Video::new(json!({}));
    fs::write(v.r.out().join("film.mp4"), "mine").unwrap();
    let mut i = v.item("1|0|360@0|mp4|18");
    i.on_existing = OnExisting::Fail;
    assert_eq!(v.try_add(i.clone()), Err(EngineError::FileExists));
    let from = v.r.mark();
    i.on_existing = OnExisting::AutoRename;
    let id = v.try_add(i.clone()).unwrap();
    v.r.complete(from, id);
    v.check("film (2).mp4", &[("18", 300_000)]);
    assert_eq!(fs::read(v.r.out().join("film.mp4")).unwrap(), b"mine");
    let from = v.r.mark();
    i.on_existing = OnExisting::Overwrite;
    let id = v.try_add(i).unwrap();
    v.r.complete(from, id);
    v.check("film.mp4", &[("18", 300_000)]);
}

#[test]
fn update() {
    let v = Video::new(json!({"rate": 200_000, "update_ms": 1500}));
    let id = v.add("1|0|360@0|mp4|18");
    v.receiving(id, 10_000);
    assert_eq!(v.update(), Err(EngineError::InvalidState));
    v.r.stop(id);

    let from = v.r.mark();
    v.r.send(Command::UpdateVideoTool(RequestId(902)));
    v.r.until("the update", || {
        v.calls().last().unwrap()["args"]
            .to_string()
            .contains("--update")
    });
    // Meanwhile nothing starts on the program; it waits.
    assert_eq!(v.probe(v.page()), Err(EngineError::InvalidState));
    v.r.send(Command::Resume(vec![id]));
    v.r.wait_status(from, id, |s| *s == Status::Queued);
    assert_eq!(v.updated(from), Ok("2027.01.05".into()));
    v.r.complete(from, id);
    let mut names: Vec<_> = fs::read_dir(v.tools())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.retain(|n| n.starts_with("yt-dlp"));
    assert_eq!(names, [YT_DLP]);
    for c in v.calls() {
        let args = c["args"].to_string();
        assert_ne!(args.contains("--update"), args.contains("--no-update"));
    }

    v.script(json!({"update_error": "ERROR: Unable to obtain version info (<urlopen error timed out>); Please try again later"}));
    assert_eq!(v.update(), Err(EngineError::Timeout));
    // Cut off between its two renames: the old program is put back.
    v.script(json!({"odd": "half-update"}));
    assert!(v.update().is_err());
    assert!(v.tools().join(YT_DLP).exists());
}

#[test]
fn a_plain_download_from_before_is_untouched() {
    let v = Video::new(json!({}));
    let from = v.r.mark();
    let id = v.r.add(v.r.item("/file/100000/a.bin", "a.bin"));
    v.r.complete(from, id);
    v.r.close();
    // As version 1 without videos wrote it.
    let p = v.folder(id).join("state.json");
    let mut s: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
    assert!(s.as_object_mut().unwrap().remove("video").is_some());
    fs::write(&p, s.to_string()).unwrap();
    v.r.open();
    let d = v.r.info(id);
    assert_eq!((d.status, d.video), (Status::Complete, None));
    assert_eq!(d.downloaded, 100_000);
}

#[test]
fn damaged_state_of_a_video() {
    let v = Video::new(slow());
    let ids: Vec<DownloadId> = (0..4).map(|_| v.add("1|0|360@0|mp4|18")).collect();
    ids.iter().for_each(|id| v.receiving(*id, 20_000));
    v.r.close();
    let edit = |id: DownloadId, f: &dyn Fn(&mut Value)| {
        for n in ["state.json", "state.bak"] {
            let p = v.folder(id).join(n);
            let mut s: Value = serde_json::from_slice(&fs::read(&p).unwrap()).unwrap();
            f(&mut s["video"]);
            fs::write(&p, s.to_string()).unwrap();
        }
    };
    edit(ids[0], &|v| v["choice"] = json!("1|0|video|mp4|x\" --exec"));
    edit(ids[1], &|v| {
        v["ready"] = json!({"name": "..\\..\\x.mp4", "len": 1})
    });
    edit(ids[2], &|v| v["page"] = json!("00ff"));
    let from = v.r.mark();
    v.r.open();
    let left: Vec<DownloadId> =
        v.r.api()
            .initial_state()
            .downloads
            .iter()
            .map(|d| d.id)
            .collect();
    assert_eq!(left, ids[2..]);
    v.r.send(Command::Resume(ids[2..].to_vec()));
    assert!(matches!(v.r.failed(from, ids[2]), EngineError::Video(_)));
    v.r.complete(from, ids[3]);
}

// ---- playlists ----

fn entry(n: usize, title: &str) -> VideoListEntry {
    VideoListEntry {
        url: format!("https://video.example/watch?v=SECRETID{n}"),
        title: title.into(),
        duration_secs: None,
    }
}

impl Video {
    fn list(&self) -> Result<VideoList, EngineError> {
        let from = self.r.mark();
        self.r.send(Command::ProbeVideoList {
            req: RequestId(903),
            page: self.page(),
        });
        self.r.wait(from, |e| match e {
            Event::VideoListProbed { req, result } if req.0 == 903 => Some(result.clone()),
            _ => None,
        })
    }
    fn add_list(
        &self,
        entries: Vec<VideoListEntry>,
        quality: VideoQuality,
        start: StartMode,
    ) -> Result<Vec<DownloadId>, EngineError> {
        let from = self.r.mark();
        self.r.send(Command::AddVideoList {
            req: RequestId(904),
            list: AddVideoList {
                entries,
                quality,
                dir: self.r.out(),
                category: Category::Video,
                start,
            },
        });
        self.r.wait(from, |e| match e {
            Event::VideoListAdded { req, result } if req.0 == 904 => Some(result.clone()),
            _ => None,
        })
    }
}

#[test]
fn a_playlist_is_listed() {
    let e = |n: u32, more: Value| {
        let mut e = json!({"_type": "url", "ie_key": "Youtube", "duration": 60,
            "title": format!("T{n}"), "url": format!("https://video.example/{n}#x")});
        let o = e.as_object_mut().unwrap();
        o.extend(more.as_object().unwrap().clone());
        e
    };
    let v = Video::new(
        json!({"list": {"_type": "playlist", "title": "My\nlist", "entries": [
            e(1, json!({"title": "a\u{7}/../b"})),
            e(2, json!({"title": null})),
            e(3, json!({"url": "file:///etc/passwd"})),
            e(4, json!({"live_status": "is_live"})),
            e(5, json!({"title": "[Private video]"})),
            e(6, json!({"url": "https://ann:pw@video.example/6"})),
        ]}}),
    );
    let l = v.list().unwrap();
    let got: Vec<_> = l.entries.iter().map(|e| (&*e.url, &*e.title)).collect();
    assert_eq!(
        got,
        [
            ("https://video.example/1", "a/../b"),
            ("https://video.example/2", "video 2"),
            ("https://video.example/6", "T6"),
        ]
    );
    assert_eq!((&*l.title, l.cut), ("Mylist", false));
    assert_eq!(l.suggested_dir, v.r.out().join("video"));
    // The address only through stdin, and the later of two words counts.
    let call = v.calls().pop().unwrap();
    assert!(!call["args"].to_string().contains("SECRETID"));
    assert!(v.config().contains(&PAGE.into()));
    let args: Vec<String> = serde_json::from_value(call["args"].clone()).unwrap();
    let at = |a: &str| args.iter().position(|x| x == a).unwrap();
    assert!(at("--yes-playlist") > at("--no-playlist"));

    let many: Vec<Value> = (0..501).map(|n| e(n, json!({}))).collect();
    v.script(json!({"list": {"_type": "playlist", "entries": many}}));
    let l = v.list().unwrap();
    assert_eq!((l.entries.len(), l.cut), (500, true));

    v.script(json!({"info": info()}));
    let l = v.list().unwrap();
    assert_eq!((l.entries.len(), &*l.entries[0].url), (1, PAGE));
    v.script(json!({"list": {"_type": "playlist", "entries": []}}));
    assert_eq!(v.list(), Err(failed(VideoError::Unsupported)));
    v.script(json!({"list": "ERROR: [x] a: Private video. Sign in"}));
    assert_eq!(v.list(), Err(failed(VideoError::SignIn)));

    // Cancelled: no answer, and no process.
    v.script(json!({"odd": "hang"}));
    let (from, n) = (v.r.mark(), v.calls().len());
    v.r.send(Command::ProbeVideoList {
        req: RequestId(903),
        page: v.page(),
    });
    v.r.until("the start", || v.calls().len() > n);
    v.r.send(Command::CancelProbe(RequestId(903)));
    v.r.until("the end", || v.nothing_runs());
    let answer = |e: &Event| matches!(e, Event::VideoListProbed { .. }).then_some(());
    let answer = v.r.wait_for(from, Duration::from_millis(300), answer);
    assert_eq!(answer, None);
}

#[test]
fn a_playlist_is_added_in_each_quality() {
    let script = json!({"info": info(), "ext": {"140": "m4a"}});
    let v = Video::new(script);
    let old = json!({"title": "old", "formats": [formats()[0], formats()[1]]});
    for (quality, before, after, name, parts) in [
        (
            VideoQuality::UpTo(1080),
            "Up to 1080p",
            "1080p MP4",
            "Vol. 1.mp4",
            &both()[..],
        ),
        (
            VideoQuality::UpTo(144),
            "Up to 144p",
            "360p MP4",
            "Vol. 1 (2).mp4",
            &[("18", 300_000)],
        ),
        (
            VideoQuality::Best,
            "Best quality",
            "2160p MP4",
            "Vol. 1 (3).mp4",
            &[("401", 300_000), ("140", 300_000)],
        ),
        (
            VideoQuality::SoundOnly,
            "Sound only",
            "Sound only M4A",
            "Vol. 1.m4a",
            &[("140", 300_000)],
        ),
    ] {
        let list = vec![entry(1, "Vol. 1")];
        let id = v.add_list(list, quality, StartMode::Later).unwrap()[0];
        let d = v.r.info(id);
        assert_eq!(d.video.as_deref(), Some(before));
        assert_eq!((d.status, d.size), (Status::Stopped, None));
        // Over a restart too.
        v.r.close();
        assert!(!v.state(id).contains("SECRETID"));
        v.r.open();
        assert_eq!(v.r.info(id).video.as_deref(), Some(before));
        let from = v.r.mark();
        v.r.send(Command::Resume(vec![id]));
        v.r.complete(from, id);
        let d = v.r.info(id);
        assert_eq!(d.video.as_deref(), Some(after));
        assert_eq!(d.file_name, name);
        v.check(name, parts);
    }
    // Lower than all, and what has only lower ones.
    v.script(json!({"info": old}));
    let from = v.r.mark();
    let ids = v.add_list(
        vec![entry(1, "old")],
        VideoQuality::UpTo(2160),
        StartMode::Now,
    );
    v.r.complete(from, ids.unwrap()[0]);
    v.check("old.mp4", &[("18", 300_000)]);
}

#[test]
fn a_playlist_takes_turns() {
    let v = Video::new(json!({"info": info(), "rate": 600_000}));
    // Stopped in the main queue before: that is not started along with them.
    let mut i = v.item("1|0|360@0|mp4|18");
    i.start = StartMode::Queue(QueueId(0));
    let other = v.try_add(i).unwrap();
    v.r.stop(other);

    let titles = ["a/b", "CON", "same", "same", "\u{202e}x", "y", "z"];
    let entries = titles.iter().enumerate().map(|(n, t)| entry(n, t));
    let from = v.r.mark();
    let ids = v
        .add_list(entries.collect(), VideoQuality::UpTo(360), StartMode::Now)
        .unwrap();
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    let most = std::cell::Cell::new(0);
    v.r.until("all complete", || {
        let runs = |id: &&DownloadId| {
            let s = v.r.status(**id);
            !matches!(s, Status::Queued | Status::Complete)
        };
        most.set(most.get().max(ids.iter().filter(runs).count()));
        ids.iter().all(|id| v.r.status(*id) == Status::Complete)
    });
    assert!((2..=4).contains(&most.get()), "{most:?}");
    // In their order.
    let started = |id: DownloadId| {
        let events = v.r.events.borrow();
        let at = events[from..].iter().position(
            |e| matches!(e, Event::Changed(i) if i.id == id && i.status == Status::Connecting),
        );
        at.unwrap()
    };
    v.r.mark();
    assert!(started(ids[0]) < started(ids[5]));
    let mut want = [
        "_CON.mp4",
        "a_b.mp4",
        "same (2).mp4",
        "same.mp4",
        "x.mp4",
        "y.mp4",
        "z.mp4",
    ];
    want.sort();
    assert_eq!(v.r.listing(), want);
    assert_eq!(v.r.status(other), Status::Stopped);
}

#[test]
fn a_playlist_is_added_as_a_whole_or_not_at_all() {
    let v = Video::new(json!({}));
    let add = |l: Vec<VideoListEntry>, start| v.add_list(l, VideoQuality::Best, start);
    let mut bad = entry(2, "b");
    bad.url = "file:///etc/passwd".into();
    let good = entry(1, "a");
    assert!(add(vec![], StartMode::Later).is_err());
    assert!(add(vec![good.clone(), bad], StartMode::Later).is_err());
    assert!(add(vec![good.clone(); 501], StartMode::Later).is_err());
    let nowhere = StartMode::Queue(QueueId(77));
    assert_eq!(add(vec![good.clone()], nowhere), Err(EngineError::NotFound));
    // The third cannot be written.
    let third = v.folder(DownloadId(3));
    fs::write(&third, "in the way").unwrap();
    assert!(add(vec![good.clone(); 4], StartMode::Later).is_err());
    fs::remove_file(&third).unwrap();
    assert_eq!(v.r.api().initial_state().downloads.len(), 0);
    let folders = fs::read_dir(v.r.data().join("downloads")).unwrap();
    assert_eq!(folders.count(), 0);

    let t0 = Instant::now();
    let all: Vec<_> = (0..500).map(|n| entry(n, &format!("t{n}"))).collect();
    let ids = add(all, StartMode::Later).unwrap();
    println!("500 in {:?}", t0.elapsed());
    assert_eq!(v.r.info(ids[499]).file_name, "t499");
    v.r.close();
    v.r.open();
    assert_eq!(v.r.api().initial_state().downloads.len(), 500);
}

#[test]
fn a_wish_that_cannot_be_met() {
    let v = Video::new(json!({"info": {"title": "x", "formats": [formats()[1]]}}));
    let add = |q| {
        let from = v.r.mark();
        let ids = v.add_list(vec![entry(1, "x")], q, StartMode::Now);
        v.r.failed(from, ids.unwrap()[0])
    };
    let e = add(VideoQuality::SoundOnly);
    assert!(matches!(e, EngineError::Video(VideoError::Failed(_))));
    v.script(json!({"info": "ERROR: [x] a: Private video. Sign in"}));
    assert_eq!(add(VideoQuality::Best), failed(VideoError::SignIn));
}

// ---- crash ----

const VAR: &str = "EYEDM_VIDEO_CHILD";

/// Not a test of its own: the program that gets killed.
#[test]
fn child_process() {
    let Ok(root) = std::env::var(VAR) else { return };
    let root = Path::new(&root);
    let tools = root.join("tools");
    let cfg = dm_engine::EngineConfig {
        data_dir: root.join("data"),
        video: dm_engine::VideoTools {
            yt_dlp: Some(tools.join(YT_DLP)),
            ffmpeg: Some(tools.join(FFMPEG)),
            node: Some(tools.join("none.exe")),
        },
    };
    let e = dm_engine::start(cfg, std::sync::Arc::new(|| {})).unwrap();
    let id = e.initial_state().downloads[0].id;
    e.send(Command::Resume(vec![id])).unwrap();
    std::thread::sleep(Duration::from_secs(600));
}

/// EyeDM is killed again and again, at any point up to the finished file.
#[test]
fn crash_ends_everything() {
    if std::env::var(VAR).is_ok() {
        return;
    }
    let v = Video::new(json!({"rate": 500_000, "pieces": 60_000, "merge_ms": 100}));
    let mut i = v.item(BOTH);
    i.start = StartMode::Later;
    let id = v.try_add(i).unwrap();
    v.r.close();
    let mut kills = 0;
    let out = v.r.out().join("film.mp4");
    while !out.exists() && kills < 60 {
        let n = v.calls().len();
        let mut c = v.child();
        v.r.until("a start", || v.calls().len() > n || out.exists());
        std::thread::sleep(Duration::from_millis(100 + (kills * 373) % 1700));
        c.kill().unwrap();
        c.wait().unwrap();
        kills += 1;
        // The system (on macOS the guard beside it) ends the tree. No help from us.
        let t0 = Instant::now();
        while !v.nothing_runs() {
            assert!(t0.elapsed() < Duration::from_secs(3), "left running");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    println!("{kills} kills");
    assert!(kills > 3);
    v.r.open();
    if v.r.status(id) != Status::Complete {
        let from = v.r.mark();
        v.r.send(Command::Resume(vec![id]));
        v.r.complete(from, id);
    }
    v.check("film.mp4", &both());
    assert_eq!(v.r.listing(), ["film.mp4"]);
}

// ---- formats that are plain files, fetched without yt-dlp ----

const PICTURE: u64 = 5_000_000;
const SOUND: u64 = 2_500_000;
const PIECE: u64 = 1 << 20;

/// The film's files are on the server under addresses with this in them.
fn serve(v: &Video, secret: &str, change: impl Fn(&mut dm_testserver::Resource)) {
    let mut formats = vec![];
    for (id, seed, size, picture) in [("299", 1, PICTURE, true), ("140", 2, SOUND, false)] {
        let path = format!("/{secret}/{id}");
        let mut r = dm_testserver::Resource::new(size, seed);
        r.user_agent = Some("Browser/1".into());
        r.bytes = Some(content(id, size).into());
        change(&mut r);
        v.r.server.set(&path, r);
        formats.push(
            json!({"format_id": id, "protocol": "https", "filesize": size,
            "ext": if picture { "mp4" } else { "m4a" }, "height": picture.then_some(1080),
            "vcodec": if picture { "avc1" } else { "none" },
            "acodec": if picture { "none" } else { "mp4a.40.2" },
            "url": v.r.server.url(&path), "http_headers": {"User-Agent": "Browser/1"},
            "downloader_options": {"http_chunk_size": PIECE}}),
        );
    }
    let info = json!({"id": "vid", "title": "film", "duration": 61, "formats": formats});
    // The stand-in's own files are of another length, to tell who fetched them.
    v.script(json!({"info": info, "size": 300_000}));
}

/// Asks, takes the best quality and starts it.
fn ask_and_add(v: &Video) -> DownloadId {
    let i = v.probe(v.page()).unwrap();
    let mut item = v.item("");
    item.choice = i.choices[0].clone();
    assert_eq!(item.choice.key, "1|0|1080@0|mp4|299+140");
    v.try_add(item).unwrap()
}

fn check_direct(v: &Video, id: DownloadId) {
    let mut want = content("299", PICTURE);
    want.extend(content("140", SOUND));
    assert!(fs::read(v.r.out().join("film.mp4")).unwrap() == want);
    assert_eq!(v.r.listing(), ["film.mp4"]);
    let d = v.r.info(id);
    assert_eq!(
        (d.downloaded, d.size),
        (PICTURE + SOUND, Some(PICTURE + SOUND))
    );
}

fn first_byte(l: &dm_testserver::Logged) -> (u64, u64) {
    let r = l.range.as_deref().unwrap().strip_prefix("bytes=").unwrap();
    let (a, b) = r.split_once('-').unwrap();
    (a.parse().unwrap(), b.parse().unwrap())
}

#[test]
fn plain_files_come_at_once_and_in_chunks() {
    let v = Video::new(json!({}));
    serve(&v, "SECRETSIG", |r| r.throttle = Some(400_000));
    let from = v.r.mark();
    let id = ask_and_add(&v);
    v.r.until("several connections to both", || {
        let d = v.r.api().details(id).unwrap();
        let active = |from: u64, to: u64| {
            let here = |s: &&SegmentView| s.active && (from..to).contains(&s.start);
            d.segments.iter().filter(here).count()
        };
        active(0, PICTURE) >= 2 && active(PICTURE, PICTURE + SOUND) >= 1
    });
    // As from another mirror of the site.
    v.r.server
        .edit("/SECRETSIG/299", |r| r.etag = Some("\"other\"".into()));
    let d = v.r.api().details(id).unwrap();
    assert_eq!(d.progress.size, Some(PICTURE + SOUND));
    assert_eq!(d.progress.connections as usize, d.connections.len());
    assert!(d.progress.connections <= 8);
    for (p, bytes) in all_files(&v.r.data()) {
        let there = bytes.windows(9).any(|w| w == b"SECRETSIG");
        assert!(!there, "an address in {}", p.display());
    }
    v.r.complete(from, id);
    check_direct(&v, id);
    assert!(!v.work(id).exists());
    // Only the question needed yt-dlp.
    assert_eq!(v.calls().len(), 1);
    for l in v.r.server.log() {
        let (a, b) = first_byte(&l);
        assert!(b - a < PIECE, "{a}-{b}");
    }
}

#[test]
fn plain_files_go_on_after_a_stop() {
    let v = Video::new(json!({}));
    serve(&v, "one", |r| r.throttle = Some(500_000));
    let from = v.r.mark();
    let id = ask_and_add(&v);
    v.receiving(id, 1_500_000);
    v.r.stop(id);
    let have = v.r.downloaded(id);
    assert!(have >= 1_500_000);
    v.r.send(Command::Resume(vec![id]));
    v.receiving(id, have + 500_000);
    // The next start does not know the addresses any more, and the site has new ones.
    v.r.close();
    serve(&v, "two", |_| {});
    v.r.open();
    let have = v.r.downloaded(id);
    v.r.server.clear_log();
    v.r.send(Command::Resume(vec![id]));
    v.r.complete(from, id);
    check_direct(&v, id);
    assert_eq!(v.calls().len(), 2);
    assert!(v.r.server.log().iter().all(|l| l.path.starts_with("/two/")));
    assert!(have > 2_000_000, "{have}");
    let again = v.r.server.log().iter().any(|l| first_byte(l).0 == 0);
    assert!(!again, "from the beginning");
}

#[test]
fn a_finished_sound_is_not_fetched_again() {
    let v = Video::new(json!({}));
    serve(&v, "one", |_| {});
    let slow = |r: &mut dm_testserver::Resource| r.throttle = Some(100_000);
    v.r.server.edit("/one/299", slow);
    let from = v.r.mark();
    let id = ask_and_add(&v);
    let sound = v.work(id).join("v.f140.m4a");
    let len = || fs::metadata(&sound).map_or(0, |m| m.len());
    v.r.until("the sound in place", || len() == SOUND);
    v.r.stop(id);
    v.r.close();
    serve(&v, "two", |_| {});
    v.r.open();
    let have = v.r.downloaded(id);
    assert!(have >= SOUND, "{have}");
    v.r.send(Command::Resume(vec![id]));
    v.r.complete(from, id);
    check_direct(&v, id);
    assert!(v.r.server.log().iter().all(|l| l.path != "/two/140"));
}

#[test]
fn addresses_that_have_expired() {
    let v = Video::new(json!({}));
    let refuse = |r: &mut dm_testserver::Resource| r.cookie = Some("nobody=has".into());
    // Expired between the question and the start: a new one is asked for.
    serve(&v, "old", refuse);
    let i = v.probe(v.page()).unwrap();
    serve(&v, "new", |_| {});
    let mut item = v.item("");
    item.choice = i.choices[0].clone();
    let from = v.r.mark();
    let id = v.try_add(item.clone()).unwrap();
    v.r.complete(from, id);
    check_direct(&v, id);
    assert_eq!(v.calls().len(), 2);

    // The new ones do not work either: yt-dlp knows more ways.
    serve(&v, "new", refuse);
    item.file_name = "two.mp4".into();
    let from = v.r.mark();
    let id = v.try_add(item).unwrap();
    v.r.complete(from, id);
    let want: Vec<u8> = ["299", "140"]
        .iter()
        .flat_map(|f| content(f, 300_000))
        .collect();
    assert!(fs::read(v.r.out().join("two.mp4")).unwrap() == want);
    assert_eq!(v.calls().len(), 4);
}

#[test]
fn plain_files_share_one_speed_limit() {
    let v = Video::new(json!({}));
    serve(&v, "a", |_| {});
    let i = v.probe(v.page()).unwrap();
    let mut item = v.item("");
    item.choice = i.choices[0].clone();
    item.start = StartMode::Later;
    let id = v.try_add(item).unwrap();
    v.r.send(Command::SetSpeedLimit {
        id,
        limit: Some(2_500_000),
    });
    let (from, t0) = (v.r.mark(), Instant::now());
    v.r.send(Command::Resume(vec![id]));
    v.r.complete(from, id);
    assert!(t0.elapsed() > Duration::from_millis(2500));
    check_direct(&v, id);
}
