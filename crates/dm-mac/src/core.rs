//! What the app shows and what the user has not decided yet. Nothing here starts a download by
//! itself: what the browser hands over only becomes an offer, about which the app asks.
use crate::hint::{matches, problem, Hint, Match};
use crate::{format, listen, model, urls};
use dm_api::browser::{left_to_it, parse, Item, Message, CLOSING, REFUSED, TAKEN};
use dm_api::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const MAX_WAITING: usize = 2000;
/// The engine takes no more in one list.
const MAX_VIDEOS: usize = 500;
/// For handing what is undecided to the engine when the app is closed.
const SAVE_LIMIT: Duration = Duration::from_secs(5);
const MAIN_QUEUE: QueueId = QueueId(0);
/// Its own, because the main one is started whenever several files are added at once.
const SCHEDULED: QueueId = QueueId(1);
/// Beside the engine's files, in the form the Windows app gives it. The engine keeps the password.
const UI_FILE: &str = "ui.json";

#[derive(Deserialize)]
#[serde(tag = "c", rename_all = "camelCase")]
enum Do {
    /// Addresses the user typed or dropped.
    Offer {
        text: String,
        #[serde(default)]
        kind: Kind,
    },
    /// Ask the server about a file, or the page about its video, videos or links.
    Probe {
        token: u64,
        login: Option<Login>,
    },
    Dismiss {
        tokens: Vec<u64>,
    },
    Add {
        token: u64,
        name: String,
        dir: PathBuf,
        start: Start,
        existing: Existing,
        /// Of the qualities of a video.
        choice: Option<usize>,
    },
    /// The picked videos of a list, by their places in it.
    AddList {
        token: u64,
        picked: Vec<usize>,
        quality: VideoQuality,
        dir: PathBuf,
        start: Start,
    },
    /// A file the user has chosen.
    OpenTorrent {
        path: PathBuf,
    },
    AddTorrent {
        token: u64,
        picked: Vec<usize>,
        name: String,
        dir: PathBuf,
        start: Start,
    },
    /// The picked links of a page become offers like any other.
    TakeLinks {
        token: u64,
        picked: Vec<usize>,
    },
    Resume {
        ids: Vec<u64>,
    },
    Stop {
        ids: Vec<u64>,
    },
    Restart {
        ids: Vec<u64>,
    },
    Delete {
        ids: Vec<u64>,
        files: bool,
    },
    ClearFinished,
    Answer {
        prompt: u64,
        restart: bool,
        login: Option<Login>,
    },
    Options {
        connections: u8,
        limit: Option<u64>,
        dir: PathBuf,
        at_once: u8,
    },
    /// All of them.
    Sites {
        sites: Vec<SiteLimit>,
    },
    /// Without a host there is none, without a user no login. No password: the saved one stays.
    Proxy {
        host: Option<String>,
        port: u16,
        user: String,
        password: String,
    },
    /// Which files belong to a category, and where they go.
    Types {
        category: Category,
        extensions: String,
        dir: PathBuf,
    },
    Schedule {
        schedule: Schedule,
        at_once: u8,
    },
    /// Starts or stops what waits for the schedule.
    RunSchedule {
        on: bool,
    },
    Enqueue {
        ids: Vec<u64>,
        on: bool,
    },
    /// The window "Get a New Link" is open for this one, or for none.
    Renew {
        id: Option<u64>,
    },
    /// The new link, typed there.
    Refresh {
        id: u64,
        url: String,
    },
    WhenDone {
        on: bool,
    },
    UpdateTool,
}
#[derive(Deserialize)]
struct Login {
    user: String,
    password: String,
    #[serde(default)]
    remember: bool,
}
impl Login {
    fn split(self) -> (Credentials, bool) {
        let c = Credentials {
            user: self.user,
            password: Secret(self.password),
        };
        (c, self.remember)
    }
}
/// What the user looks for at an address.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Kind {
    #[default]
    Files,
    List,
    Page,
}
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Start {
    Now,
    Later,
    Queue,
    Schedule,
}
impl Start {
    fn mode(self) -> StartMode {
        match self {
            Start::Now => StartMode::Now,
            Start::Later => StartMode::Later,
            Start::Queue => StartMode::Queue(MAIN_QUEUE),
            Start::Schedule => StartMode::Queue(SCHEDULED),
        }
    }
}
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Existing {
    Ask,
    Keep,
    Replace,
}

enum What {
    File {
        request: RequestSpec,
        hint: Hint,
        name: String,
    },
    Video {
        page: VideoPage,
        info: Option<VideoInfo>,
    },
    List {
        page: VideoPage,
        info: Option<VideoList>,
    },
    Page {
        request: RequestSpec,
        info: Option<PageLinks>,
    },
    Torrent {
        source: TorrentSource,
        info: Option<TorrentInfo>,
    },
}
struct Offer {
    what: What,
    /// The browser has dropped its own copy, so this one must not get lost.
    browser: bool,
    probe: Option<RequestId>,
    /// On its way to the engine, which has not answered yet.
    sent: bool,
    /// How often it was sent while closing.
    tries: u32,
}

enum Asked {
    Probe(u64),
    Add(u64),
    /// Whether a new link leads to the same file.
    Renew {
        id: DownloadId,
        request: RequestSpec,
        /// From the browser: what it becomes if it does not.
        offer: Option<(u64, Value)>,
    },
    Tool,
}

struct Inner {
    engine: Arc<dyn EngineApi>,
    offers: BTreeMap<u64, Offer>,
    next: u64,
    asked: HashMap<RequestId, Asked>,
    out: Vec<Value>,
    closing: bool,
    downloads: HashMap<DownloadId, DownloadInfo>,
    settings: Settings,
    /// Changes of the settings the engine has not confirmed yet.
    unsettled: usize,
    queues: Vec<QueueInfo>,
    /// The download that waits for a new link.
    renew: Option<DownloadId>,
    plan: model::Plan,
    proxy_user: String,
    /// Questions about the login of the proxy.
    proxy_prompts: HashSet<PromptId>,
}
/// The app's place for what the engine does not keep.
fn ui_file(dir: &Path) -> Value {
    let v = std::fs::read(dir.join(UI_FILE)).ok();
    v.and_then(|b| serde_json::from_slice(&b).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}
impl Inner {
    fn send(&self, c: Command) {
        // Fails only while closing.
        let _ = self.engine.send(c);
    }
    /// The next change builds on this one, also before the engine has answered.
    fn change(&mut self, f: impl FnOnce(&mut Settings)) {
        f(&mut self.settings);
        self.unsettled += 1;
        self.send(Command::SetSettings(self.settings.clone()));
    }
    fn change_queue(&mut self, id: QueueId, f: impl FnOnce(&mut QueueInfo)) {
        if let Some(q) = self.queues.iter_mut().find(|q| q.id == id) {
            f(q);
            let q = q.clone();
            self.send(Command::PutQueue(q));
        }
    }
    fn queue(&self, id: QueueId) -> Option<&QueueInfo> {
        self.queues.iter().find(|q| q.id == id)
    }
    /// The one that waits for a new link, while it still can use one.
    fn renewing(&self) -> Option<&DownloadInfo> {
        let i = self.renew.and_then(|i| self.downloads.get(&i));
        i.filter(|i| model::can_refresh(i))
    }
    fn renewed(&mut self, id: DownloadId, request: RequestSpec) {
        self.renew = None;
        self.send(Command::Refresh { id, request });
        self.out.push(json!({ "t": "renewed", "id": id.0 }));
    }
    /// Asks the server what is behind a new link before anything changes.
    fn test(&mut self, id: DownloadId, request: RequestSpec, offer: Option<(u64, Value)>) {
        let mut test = request.clone();
        let page = self.downloads.get(&id).and_then(|i| i.referer.clone());
        test.referer = test.referer.or(page);
        let req = self.ask(Asked::Renew { id, request, offer });
        self.send(Command::Probe { req, request: test });
    }
    fn tested(
        &mut self,
        id: DownloadId,
        request: RequestSpec,
        offer: Option<(u64, Value)>,
        r: Result<ProbeInfo, EngineError>,
    ) {
        let bad = match (self.renewing().filter(|i| i.id == id), r) {
            (None, _) => Some(String::new()),
            (Some(i), Ok(p)) => problem(i, &p),
            // The engine asks for the login itself.
            (_, Err(EngineError::AuthRequired)) => None,
            (_, Err(e)) => Some(say(&e)),
        };
        match (bad, offer) {
            (None, offer) => {
                if let Some((token, _)) = offer {
                    self.offers.remove(&token);
                }
                self.renewed(id, request);
            }
            // Not for this download after all, so it is a new one.
            (_, Some((_, v))) => self.out.push(json!({ "t": "offer", "files": [v] })),
            (Some(note), None) => {
                let v = json!({ "t": "renewed", "id": id.0, "note": note });
                self.out.push(v)
            }
        }
    }
    /// Something still runs or is going to.
    fn busy(&self) -> bool {
        let on = self.queues.iter().filter(|q| q.running);
        let on: Vec<_> = on.map(|q| q.id).collect();
        self.downloads.values().any(|i| model::is_working(i, &on))
    }
    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
    fn ask(&mut self, a: Asked) -> RequestId {
        let r = RequestId(self.number());
        self.asked.insert(r, a);
        r
    }
    fn dir_for(&self, c: Category) -> PathBuf {
        let find = |c| self.settings.categories.iter().find(|r| r.category == c);
        find(c)
            .or_else(|| find(Category::General))
            .map(|r| r.dir.clone())
            .unwrap_or_default()
    }
    fn category(&self, name: &str) -> Category {
        urls::category_of(name, &self.settings.categories)
    }
    fn offer(&mut self, what: What, browser: bool) -> u64 {
        let token = self.number();
        let o = Offer {
            what,
            browser,
            probe: None,
            sent: false,
            tries: 0,
        };
        self.offers.insert(token, o);
        token
    }
    /// Offers these files, all in one window, and videos and lists of them each in one of their own,
    /// because every video needs its own choice of quality.
    fn offer_files(&mut self, items: Vec<Item>, browser: bool) {
        let mut files = vec![];
        let mut videos = HashSet::new();
        let single = items.len() == 1;
        for i in items {
            if urls::is_video_list(&i.request.url) {
                let url = urls::split_login(&i.request.url).0;
                if videos.insert(url.clone()) {
                    let page = VideoPage {
                        url,
                        user_agent: i.request.user_agent,
                        ..Default::default()
                    };
                    self.offer_list(page, None, browser);
                }
                continue;
            }
            if let Some(url) = urls::video_page(&i.request.url) {
                if videos.insert(url.clone()) {
                    let page = VideoPage {
                        url,
                        user_agent: i.request.user_agent,
                        ..Default::default()
                    };
                    self.offer_video(page, browser);
                }
                continue;
            }
            let hint = Hint::new(&i);
            let wanted = self.renewing().filter(|_| browser && single);
            let wanted = wanted.map(|w| (w.id, matches(w, &hint)));
            let mut request = i.request;
            let (url, login) = urls::split_login(&request.url);
            (request.url, request.credentials) = (url, login.or(request.credentials));
            if let Some((id, Match::Sure)) = wanted {
                return self.renewed(id, request);
            }
            let test = request.clone();
            let guess = || urls::guess_name(&request.url);
            let name = hint.name.clone().unwrap_or_else(guess);
            let c = self.category(&name);
            let mut v = json!({
                "url": request.url,
                "name": name,
                "dir": self.dir_for(c),
                "size": hint.size.map(format::size),
            });
            v["token"] = self
                .offer(
                    What::File {
                        request,
                        hint,
                        name,
                    },
                    browser,
                )
                .into();
            if let (Some((id, Match::Maybe)), Some(token)) = (wanted, v["token"].as_u64()) {
                return self.test(id, test, Some((token, v)));
            }
            files.push(v);
        }
        if !files.is_empty() {
            self.out.push(json!({ "t": "offer", "files": files }));
        }
    }
    fn offer_video(&mut self, page: VideoPage, browser: bool) {
        let (url, title) = (page.url.clone(), page.title.clone());
        let token = self.offer(What::Video { page, info: None }, browser);
        self.out
            .push(json!({ "t": "video", "token": token, "url": url, "title": title }));
    }
    fn offer_torrent(&mut self, source: TorrentSource) {
        let what = What::Torrent { source, info: None };
        let token = self.offer(what, false);
        self.out.push(json!({ "t": "torrent", "token": token }));
    }
    /// With `info` nobody has to be asked what is in it.
    fn offer_list(&mut self, page: VideoPage, info: Option<VideoList>, browser: bool) {
        let url = page.url.clone();
        let known = info.as_ref().map(show_list);
        let token = self.offer(What::List { page, info }, browser);
        self.out
            .push(json!({ "t": "list", "token": token, "url": url, "ok": known.is_some() }));
        if let Some(mut v) = known {
            v["token"] = token.into();
            self.out.push(v);
        }
    }
    fn row(&self, i: &DownloadInfo) -> Value {
        let mut v = self.look(i, &model::Rates::new());
        let more = json!({
            "t": "row",
            "id": i.id.0,
            "url": i.url,
            "dir": i.dir,
            "bytes": i.size.unwrap_or(0),
            "added": i.added,
            "complete": i.status == Status::Complete,
            "failed": matches!(i.status, Status::Failed(_)),
            "working": model::is_active(&i.status) && i.status != Status::WaitingUser,
            "canStop": model::can_stop(&i.status) || i.status == Status::Queued,
            "canResume": model::can_resume(&i.status),
            "canRefresh": model::can_refresh(i),
            "page": i.referer,
            "scheduled": i.queue == Some(SCHEDULED),
            // A recording cannot go on either, but what there is of it is kept.
            "lossy": !i.live && !model::lost_by_stopping(std::iter::once(i)).is_empty(),
            "live": i.live,
            "torrent": i.torrent,
            "recording": is_recording(i),
        });
        if let (Value::Object(v), Value::Object(more)) = (&mut v, more) {
            v.extend(more);
        }
        v
    }
    /// What changes while it runs.
    fn look(&self, i: &DownloadInfo, r: &model::Rates) -> Value {
        let q = self.queues.iter().find(|q| Some(q.id) == i.queue);
        let mut r = model::row(i, r, q.map(|q| q.name.as_str()));
        if i.live && i.status == Status::Stopped && r.badge.starts_with("Paused") {
            r.badge = "Stopped".into();
        }
        json!({ "id": i.id.0, "name": r.name, "detail": r.detail, "badge": r.badge,
            "part": r.part.map(|p| f64::from(p) / 1000.0) })
    }
    fn options(&self) -> Value {
        let s = &self.settings;
        let types = s.categories.iter();
        let types = types.filter(|r| r.category != Category::General);
        let proxy = match &s.proxy {
            ProxyMode::None => Value::Null,
            ProxyMode::Http { host, port } => json!({ "host": host, "port": port }),
        };
        let schedule = self.queue(SCHEDULED);
        json!({
            "connections": s.max_connections,
            "limit": s.speed_limit,
            "dir": self.dir_for(Category::General),
            "atOnce": self.queue(MAIN_QUEUE).map_or(1, |q| q.max_active),
            "sites": s.site_limits,
            "proxy": proxy,
            "proxyUser": self.proxy_user,
            "types": types.map(|r| json!({
                "category": r.category, "extensions": r.extensions.join(" "), "dir": r.dir,
            })).collect::<Vec<_>>(),
            "schedule": schedule.map(|q| &q.schedule),
            "scheduleAtOnce": schedule.map_or(1, |q| q.max_active),
            "scheduleRuns": schedule.is_some_and(|q| q.running),
        })
    }
    fn options_event(&self) -> Value {
        json!({ "t": "options", "options": self.options() })
    }
    /// Puts one event of the engine into the app's words.
    fn event(&mut self, e: Event) {
        let v = match e {
            Event::Changed(i) => {
                let v = self.row(&i);
                let now = i.status.clone();
                let old = self.downloads.insert(i.id, i);
                self.plan.changed(old.map(|o| o.status).as_ref(), &now);
                v
            }
            Event::Removed(id) => {
                self.downloads.remove(&id);
                json!({ "t": "removed", "id": id.0 })
            }
            Event::Completed(_) => return,
            Event::QueuesChanged(q) => {
                self.queues = q;
                self.options_event()
            }
            Event::SettingsChanged(s) => {
                self.unsettled = self.unsettled.saturating_sub(1);
                // An older answer must not undo what was changed since.
                if self.unsettled > 0 {
                    return;
                }
                self.settings = s;
                self.options_event()
            }
            Event::ProbeDone { req, result } => match self.asked.remove(&req) {
                Some(Asked::Probe(token)) => match self.probed(token, result) {
                    Some(v) => v,
                    None => return,
                },
                Some(Asked::Renew { id, request, offer }) => {
                    return self.tested(id, request, offer, result)
                }
                _ => return,
            },
            Event::VideoProbed { req, result } => match self.asked.remove(&req) {
                Some(Asked::Probe(token)) => match self.looked(token, result) {
                    Some(v) => v,
                    None => return,
                },
                _ => return,
            },
            Event::VideoListProbed { req, result } => match self.asked.remove(&req) {
                Some(Asked::Probe(token)) => match self.listed(token, result) {
                    Some(v) => v,
                    None => return,
                },
                _ => return,
            },
            Event::TorrentProbed { req, result } => match self.asked.remove(&req) {
                Some(Asked::Probe(token)) => match self.opened(token, result) {
                    Some(v) => v,
                    None => return,
                },
                _ => return,
            },
            Event::PageRead { req, result } => match self.asked.remove(&req) {
                Some(Asked::Probe(token)) => match self.read(token, result) {
                    Some(v) => v,
                    None => return,
                },
                _ => return,
            },
            Event::AddDone { req, result } => match self.added(req, result.err()) {
                Some(v) => v,
                None => return,
            },
            Event::VideoListAdded { req, result } => match self.added(req, result.err()) {
                Some(v) => v,
                None => return,
            },
            Event::VideoToolUpdated { req, result } => {
                self.asked.remove(&req);
                json!({ "t": "tool", "note": match result {
                    Ok(v) => format!("yt-dlp is now version {v}."),
                    Err(e) => format!("yt-dlp was not updated. {}", say(&e)),
                } })
            }
            Event::Prompt { prompt, id, kind } => {
                if matches!(kind, PromptKind::AuthRequired { proxy: true, .. }) {
                    self.proxy_prompts.insert(prompt);
                }
                self.prompt(prompt, id, &kind)
            }
            Event::PromptWithdrawn(p) => {
                self.proxy_prompts.remove(&p);
                json!({ "t": "withdrawn", "prompt": p.0 })
            }
            Event::CommandFailed { id, error } => {
                if id.is_none() {
                    // A change was refused: back to what the engine has.
                    let s = self.engine.initial_state();
                    (self.settings, self.queues, self.unsettled) = (s.settings, s.queues, 0);
                    let v = self.options_event();
                    self.out.push(v);
                }
                let name = id.and_then(|i| self.downloads.get(&i));
                json!({ "t": "error", "name": name.map(|i| &i.file_name), "note": say(&error) })
            }
        };
        self.out.push(v);
    }
    fn added(&mut self, req: RequestId, problem: Option<EngineError>) -> Option<Value> {
        let Some(Asked::Add(token)) = self.asked.remove(&req) else {
            return None;
        };
        Some(match problem {
            None => {
                self.offers.remove(&token);
                json!({ "t": "added", "token": token })
            }
            Some(e) => {
                if let Some(o) = self.offers.get_mut(&token) {
                    o.sent = false;
                }
                json!({ "t": "refused", "token": token, "note": say(&e),
                    "exists": e == EngineError::FileExists })
            }
        })
    }
    /// None: the user has decided meanwhile.
    fn probed(&mut self, token: u64, r: Result<ProbeInfo, EngineError>) -> Option<Value> {
        let o = self.offers.get_mut(&token).filter(|o| !o.sent)?;
        o.probe = None;
        let What::File { hint, name, .. } = &mut o.what else {
            return None;
        };
        let p = match r {
            Ok(p) => p,
            Err(e) => {
                return Some(
                    json!({ "t": "probed", "token": token, "ok": false, "note": say(&e),
                    "auth": e == EngineError::AuthRequired }),
                )
            }
        };
        // Another file than the browser was offered, such as a login page?
        let other = p.size.zip(hint.size).filter(|(a, b)| a != b);
        let mut notes = vec![];
        if let Some((_, b)) = other {
            notes.push(format!(
                "The browser reported another size: {}.",
                format::size(b)
            ));
        }
        if !p.resumable {
            notes.push("Cannot be paused and continued.".into());
        }
        *name = hint.better_than(&p);
        let (name, own) = (name.clone(), *name == p.file_name);
        let dir = match own {
            true => p.suggested_dir,
            false => self.dir_for(self.category(&name)),
        };
        Some(
            json!({ "t": "probed", "token": token, "ok": true, "name": name, "dir": dir,
            "size": p.size.map_or("Size unknown".into(), format::size), "note": notes.join(" ") }),
        )
    }
    fn looked(&mut self, token: u64, r: Result<VideoInfo, EngineError>) -> Option<Value> {
        let o = self.offers.get_mut(&token).filter(|o| !o.sent)?;
        o.probe = None;
        let What::Video { info, .. } = &mut o.what else {
            return None;
        };
        Some(match r {
            Ok(i) => {
                let about = |b| match b {
                    true => "about ",
                    false => "",
                };
                let choices: Vec<_> = i
                    .choices
                    .iter()
                    .map(|c| {
                        let size = c.size.map(format::size);
                        json!({ "label": c.label, "name": c.file_name,
                        "size": size.map(|s| about(c.size_is_estimate).to_owned() + &s) })
                    })
                    .collect();
                let v = json!({ "t": "looked", "token": token, "ok": true, "title": i.title,
                    "length": i.duration_secs.map(format::duration), "choices": choices,
                    "choice": i.default_choice, "dir": i.suggested_dir, "live": i.live });
                *info = Some(i);
                v
            }
            Err(e) => json!({ "t": "looked", "token": token, "ok": false, "note": say(&e),
                "update": update_may_help(&e) }),
        })
    }
    fn listed(&mut self, token: u64, r: Result<VideoList, EngineError>) -> Option<Value> {
        let o = self.offers.get_mut(&token).filter(|o| !o.sent)?;
        o.probe = None;
        let What::List { info, .. } = &mut o.what else {
            return None;
        };
        let mut v = match r {
            Ok(l) => {
                let v = show_list(&l);
                *info = Some(l);
                v
            }
            Err(e) => json!({ "t": "listed", "ok": false, "note": say(&e),
                "update": update_may_help(&e) }),
        };
        v["token"] = token.into();
        Some(v)
    }
    fn opened(&mut self, token: u64, r: Result<TorrentInfo, EngineError>) -> Option<Value> {
        let o = self.offers.get_mut(&token).filter(|o| !o.sent)?;
        o.probe = None;
        let What::Torrent { info, .. } = &mut o.what else {
            return None;
        };
        Some(match r {
            Ok(i) => {
                let files = i.files.iter().map(|f| {
                    json!({ "path": plain(&f.path), "bytes": f.size, "size": format::size(f.size) })
                });
                let files: Vec<_> = files.collect();
                let v = json!({ "t": "opened", "token": token, "ok": true, "name": i.name,
                    "dir": i.suggested_dir, "parts": files });
                *info = Some(i);
                v
            }
            Err(e) => json!({ "t": "opened", "token": token, "ok": false, "note": say(&e) }),
        })
    }
    fn read(&mut self, token: u64, r: Result<PageLinks, EngineError>) -> Option<Value> {
        let o = self.offers.get_mut(&token).filter(|o| !o.sent)?;
        o.probe = None;
        let What::Page { info, .. } = &mut o.what else {
            return None;
        };
        Some(match r {
            Ok(p) => {
                let links = p.links.iter().map(|l| {
                    json!({ "name": plain(&l.file_name), "text": plain(&l.text), "url": l.url,
                        "category": format::category(l.category), "elsewhere": l.elsewhere })
                });
                let links: Vec<_> = links.collect();
                let v = json!({ "t": "read", "token": token, "ok": true, "title": plain(&p.title),
                    "cut": p.cut, "links": links });
                *info = Some(p);
                v
            }
            Err(e) => json!({ "t": "read", "token": token, "ok": false, "note": say(&e),
                "auth": e == EngineError::AuthRequired }),
        })
    }
    fn prompt(&self, p: PromptId, id: DownloadId, kind: &PromptKind) -> Value {
        let name = self.downloads.get(&id).map(|i| i.file_name.as_str());
        let (title, text, login) = match kind {
            PromptKind::RemoteChanged {
                old_size, new_size, ..
            } => (
                "The file on the server has changed",
                format!(
                    "Size: {} before, {} now.\n\nThe part already received no longer fits. \
                     Download the new version from the beginning, or keep the received part and stop?",
                    format::size_opt(*old_size),
                    format::size_opt(*new_size)
                ),
                false,
            ),
            PromptKind::CannotResume => (
                "This download cannot be continued",
                "The server no longer lets downloads continue from the middle.\n\nDownload the \
                 file again from the beginning, or keep the received part and stop? The server may \
                 allow it again later."
                    .into(),
                false,
            ),
            PromptKind::AuthRequired { host, realm, proxy } => (
                "Login needed",
                format!(
                    "{} {host} asks for a user name and password.{}",
                    match proxy {
                        true => "The proxy",
                        false => "The site",
                    },
                    realm
                        .as_ref()
                        .map_or(String::new(), |r| format!("\nArea: {r}"))
                ),
                true,
            ),
        };
        json!({ "t": "prompt", "prompt": p.0, "name": name, "title": title, "text": text, "login": login })
    }
}

fn say(e: &EngineError) -> String {
    format::sentence(&format::error(e))
}
fn update_may_help(e: &EngineError) -> bool {
    use VideoError::*;
    matches!(e, EngineError::Video(Outdated | Failed(_)))
}
/// Stopping it now ends it and keeps what there is. Before the first piece it is an ordinary stop.
fn is_recording(i: &DownloadInfo) -> bool {
    i.live && model::can_stop(&i.status) && (i.status == Status::Downloading || i.downloaded > 0)
}
/// Words of a page, without the signs that turn the direction of writing around.
fn plain(s: &str) -> String {
    let turns = |c: &char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{61c}');
    s.chars().filter(|c| !turns(c)).collect()
}
/// Without its token.
fn show_list(l: &VideoList) -> Value {
    let one = |e: &VideoListEntry| json!({ "title": plain(&e.title), "length": e.duration_secs.map(format::duration) });
    json!({ "t": "listed", "ok": true, "title": plain(&l.title), "cut": l.cut,
        "dir": l.suggested_dir, "entries": l.entries.iter().map(one).collect::<Vec<_>>() })
}
/// What the user typed: one address, or a text with some.
fn addresses(text: &str) -> Vec<String> {
    match urls::parse_typed(text) {
        Some(u) => vec![u],
        None => urls::extract(text),
    }
}

pub struct Core {
    engine: Arc<dyn EngineApi>,
    wake: Waker,
    data_dir: PathBuf,
    inner: Mutex<Inner>,
    /// What went wrong with the way to the browser, if anything.
    link: Mutex<Option<String>>,
}
/// Where each piece begins and ends, how far it has come, and if it is being received now (1 or 0).
/// In parts of the whole, so without a known size there are none.
fn chunks(d: &Details) -> Vec<[f64; 4]> {
    let Some(size) = d.progress.size.filter(|n| *n > 0) else {
        return vec![];
    };
    let part = |n: u64| (n as f64 / size as f64).min(1.0);
    let one = |s: &SegmentView| {
        let end = s.end.unwrap_or(size);
        let active = f64::from(u8::from(s.active));
        [part(s.start), part(end), part(s.start + s.done), active]
    };
    d.segments.iter().map(one).collect()
}

impl Core {
    pub fn start(data_dir: PathBuf, wake: Waker) -> Result<Arc<Core>, String> {
        Core::start_with(data_dir, Default::default(), None, wake)
    }
    fn start_with(
        data_dir: PathBuf,
        video: dm_engine::VideoTools,
        aria2c: Option<PathBuf>,
        wake: Waker,
    ) -> Result<Arc<Core>, String> {
        let cfg = dm_engine::EngineConfig {
            data_dir: data_dir.clone(),
            video,
            aria2c,
        };
        let engine = dm_engine::start(cfg, wake.clone()).map_err(|e| say(&e))?;
        let mut s = engine.initial_state();
        if s.queues.iter().all(|q| q.id != SCHEDULED) {
            let q = QueueInfo {
                id: SCHEDULED,
                // Shown as "In the schedule".
                name: "the schedule".into(),
                max_active: 4,
                running: false,
                schedule: Schedule {
                    enabled: false,
                    start_min: Some(23 * 60),
                    stop_min: None,
                    days: 0x7f,
                    once_date: None,
                },
            };
            s.queues.push(q.clone());
            let _ = engine.send(Command::PutQueue(q));
        }
        let proxy_user = ui_file(&data_dir)["proxy_user"]
            .as_str()
            .unwrap_or("")
            .into();
        let c = Arc::new(Core {
            engine: engine.clone(),
            wake,
            data_dir,
            link: Mutex::default(),
            inner: Mutex::new(Inner {
                engine,
                offers: BTreeMap::new(),
                next: 0,
                asked: HashMap::new(),
                out: vec![],
                closing: false,
                downloads: s.downloads.into_iter().map(|i| (i.id, i)).collect(),
                settings: s.settings,
                unsettled: 0,
                queues: s.queues,
                renew: None,
                plan: Default::default(),
                proxy_user,
                proxy_prompts: HashSet::new(),
            }),
        });
        let me = Arc::downgrade(&c);
        let take = move |b: &[u8]| me.upgrade().map_or(CLOSING, |c| c.take(b));
        // Without the add-on the app is still of use.
        if let Err(e) = listen::start(&c.data_dir, take) {
            *c.link.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
        }
        Ok(c)
    }
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn state(&self) -> Value {
        let n = self.lock();
        let rows: Vec<_> = n.downloads.values().map(|i| n.row(i)).collect();
        let link = self.link.lock().unwrap_or_else(|e| e.into_inner()).clone();
        json!({ "rows": rows, "options": n.options(), "link": link })
    }
    /// The answer to one message of the browser. The app asks the user later, so that the
    /// browser is not kept waiting.
    fn take(&self, bytes: &[u8]) -> isize {
        let Some(m) = parse(bytes) else {
            return REFUSED;
        };
        let mut n = self.lock();
        if n.closing {
            return CLOSING;
        }
        let more = match &m {
            Message::Ping | Message::Open => 0,
            Message::Video(_) => 1,
            Message::Add(v) => v.len(),
        };
        if more > 0 && n.offers.len() + more > MAX_WAITING {
            return REFUSED;
        }
        match m {
            Message::Add(v) if left_to_it(&v) => return REFUSED,
            Message::Ping => return TAKEN,
            Message::Open => n.out.push(json!({ "t": "open" })),
            Message::Add(v) => n.offer_files(v, true),
            Message::Video(mut p) => {
                p.url = urls::video_page(&p.url).unwrap_or_else(|| urls::split_login(&p.url).0);
                n.offer_video(p, true)
            }
        }
        drop(n);
        (self.wake)();
        TAKEN
    }
    pub fn drain(&self) -> Option<Value> {
        let mut n = self.lock();
        // Under the lock, so that two callers cannot mix up the order.
        for e in self.engine.drain_events() {
            n.event(e);
        }
        let busy = n.busy();
        if n.plan.due(busy) {
            n.out.push(json!({ "t": "finished" }));
        }
        let v = std::mem::take(&mut n.out);
        (!v.is_empty()).then_some(Value::Array(v))
    }
    pub fn progress(&self) -> Value {
        let p: model::Rates = self.engine.active_progress().into_iter().collect();
        let n = self.lock();
        let running = p.keys().filter_map(|id| n.downloads.get(id));
        let look = |i: &DownloadInfo| {
            let mut v = n.look(i, &p);
            let Some(d) = self.engine.details(i.id) else {
                return v;
            };
            v["chunks"] = chunks(&d).into();
            if let (2.., Some(text)) = (d.progress.connections, v["detail"].as_str()) {
                v["detail"] = format!("{text}  ·  {} connections", d.progress.connections).into();
            }
            v
        };
        running.map(look).collect()
    }
    fn send(&self, c: Command) {
        // Fails only while closing.
        let _ = self.engine.send(c);
    }
    pub fn command(&self, text: &str) -> bool {
        let Ok(c) = serde_json::from_str::<Do>(text) else {
            return false;
        };
        let ids = |v: Vec<u64>| v.into_iter().map(DownloadId).collect::<Vec<_>>();
        let c = match c {
            Do::Offer { text, kind } => return self.typed(&text, kind),
            Do::Probe { token, login } => return self.probe(token, login),
            Do::Dismiss { tokens } => {
                let mut n = self.lock();
                for t in tokens {
                    if let Some(r) = n.offers.remove(&t).and_then(|o| o.probe) {
                        self.send(Command::CancelProbe(r));
                    }
                }
                return true;
            }
            Do::Add {
                token,
                name,
                dir,
                start,
                existing,
                choice,
            } => return self.add(token, name, dir, start, existing, choice),
            Do::AddList {
                token,
                picked,
                quality,
                dir,
                start,
            } => return self.add_list(token, &picked, quality, dir, start),
            Do::OpenTorrent { path } => return self.open_torrent(&path),
            Do::AddTorrent {
                token,
                picked,
                name,
                dir,
                start,
            } => return self.add_torrent(token, &picked, name, dir, start),
            Do::TakeLinks { token, picked } => return self.take_links(token, &picked),
            Do::Resume { ids: v } => Command::Resume(ids(v)),
            Do::Stop { ids: v } => Command::Stop(ids(v)),
            Do::Restart { ids: v } => Command::Redownload(ids(v)),
            Do::Delete { ids: v, files } => Command::Delete {
                ids: ids(v),
                files: match files {
                    true => DeleteFiles::TempAndFinished,
                    false => DeleteFiles::TempOnly,
                },
            },
            Do::ClearFinished => Command::DeleteCompleted,
            Do::Answer {
                prompt,
                restart,
                login,
            } => {
                let prompt = PromptId(prompt);
                let proxy = self.lock().proxy_prompts.remove(&prompt);
                let answer = match login {
                    Some(l) => {
                        let (value, remember) = l.split();
                        if proxy && remember {
                            self.set_proxy_user(&value.user);
                        }
                        Answer::Credentials { value, remember }
                    }
                    None if restart => Answer::Restart,
                    None => Answer::Cancel,
                };
                Command::Answer { prompt, answer }
            }
            Do::Options {
                connections,
                limit,
                dir,
                at_once,
            } => {
                self.options(connections, limit, &dir, at_once);
                return true;
            }
            Do::Sites { sites } => return self.sites(sites),
            Do::Proxy {
                host,
                port,
                user,
                password,
            } => return self.proxy(host, port, user.trim(), password),
            Do::Types {
                category,
                extensions,
                dir,
            } => return self.types(category, urls::extensions(&extensions), dir),
            Do::Schedule { schedule, at_once } => {
                self.lock().change_queue(SCHEDULED, |q| {
                    (q.schedule, q.max_active) = (schedule, at_once);
                });
                return true;
            }
            Do::RunSchedule { on: true } => Command::StartQueue(SCHEDULED),
            Do::RunSchedule { on: false } => Command::StopQueue(SCHEDULED),
            Do::Enqueue { ids: v, on } => Command::SetQueue {
                ids: ids(v),
                queue: on.then_some(SCHEDULED),
            },
            Do::Renew { id } => {
                self.lock().renew = id.map(DownloadId);
                return true;
            }
            Do::Refresh { id, url } => {
                let Some(u) = urls::parse_typed(&url) else {
                    return false;
                };
                let (url, credentials) = urls::split_login(&u);
                let request = RequestSpec {
                    url,
                    credentials,
                    ..Default::default()
                };
                self.lock().test(DownloadId(id), request, None);
                return true;
            }
            Do::WhenDone { on } => {
                self.lock().plan = model::Plan { on, ended: false };
                return true;
            }
            Do::UpdateTool => {
                let r = self.lock().ask(Asked::Tool);
                Command::UpdateVideoTool(r)
            }
        };
        self.send(c);
        true
    }
    /// False: there is no address in it, or not the one of a page if that is wanted.
    fn typed(&self, text: &str, kind: Kind) -> bool {
        let mut magnets = urls::magnets(text);
        magnets.truncate(MAX_WAITING);
        // Without them, or the parts of one would be taken for addresses.
        let rest = magnets
            .iter()
            .fold(text.to_string(), |t, m| t.replace(m.as_str(), " "));
        let found = addresses(&rest);
        if matches!(kind, Kind::Files) && !magnets.is_empty() {
            for m in magnets {
                self.lock().offer_torrent(TorrentSource::Magnet(m));
            }
            (self.wake)();
            if found.is_empty() {
                return true;
            }
        }
        if found.is_empty() {
            return false;
        }
        if !matches!(kind, Kind::Files) {
            let web = |u: &&String| !u.starts_with("ftp:");
            let Some(u) = found.first().filter(web).filter(|_| found.len() == 1) else {
                return false;
            };
            let (url, credentials) = urls::split_login(u);
            let mut n = self.lock();
            if matches!(kind, Kind::List) {
                let page = VideoPage {
                    url,
                    ..Default::default()
                };
                n.offer_list(page, None, false);
            } else {
                let request = RequestSpec {
                    url: url.clone(),
                    credentials,
                    ..Default::default()
                };
                let token = n.offer(
                    What::Page {
                        request,
                        info: None,
                    },
                    false,
                );
                n.out
                    .push(json!({ "t": "page", "token": token, "url": url }));
            }
            drop(n);
            (self.wake)();
            return true;
        }
        let item = |url| Item {
            request: RequestSpec {
                url,
                ..Default::default()
            },
            file_name: None,
            mime: None,
            size: None,
        };
        let items = found.into_iter().take(MAX_WAITING).map(item).collect();
        self.lock().offer_files(items, false);
        (self.wake)();
        true
    }
    fn probe(&self, token: u64, login: Option<Login>) -> bool {
        let mut n = self.lock();
        let r = RequestId(n.number());
        let Some(o) = n.offers.get_mut(&token).filter(|o| !o.sent) else {
            return false;
        };
        let old = o.probe.replace(r);
        let c = match &mut o.what {
            What::File { request, .. } => {
                if let Some(l) = login {
                    request.credentials = Some(l.split().0);
                }
                let request = request.clone();
                Command::Probe { req: r, request }
            }
            What::Video { page, .. } => Command::ProbeVideo {
                req: r,
                page: page.clone(),
            },
            What::List { page, .. } => Command::ProbeVideoList {
                req: r,
                page: page.clone(),
            },
            What::Page { request, .. } => {
                if let Some(l) = login {
                    request.credentials = Some(l.split().0);
                }
                let request = request.clone();
                Command::ReadPage { req: r, request }
            }
            What::Torrent { source, .. } => Command::ProbeTorrent {
                req: r,
                source: source.clone(),
            },
        };
        n.asked.insert(r, Asked::Probe(token));
        if let Some(old) = old {
            n.asked.remove(&old);
            self.send(Command::CancelProbe(old));
        }
        self.send(c);
        true
    }
    fn add(
        &self,
        token: u64,
        name: String,
        dir: PathBuf,
        start: Start,
        existing: Existing,
        choice: Option<usize>,
    ) -> bool {
        let mut n = self.lock();
        let category = n.category(&name);
        let req = RequestId(n.number());
        let Some(o) = n.offers.get(&token).filter(|o| !o.sent) else {
            return false;
        };
        let on_existing = match existing {
            Existing::Ask => OnExisting::Fail,
            Existing::Keep => OnExisting::AutoRename,
            Existing::Replace => OnExisting::Overwrite,
        };
        let c = match &o.what {
            What::File { request, .. } => Command::Add {
                req,
                item: AddDownload {
                    request: request.clone(),
                    dir,
                    file_name: name,
                    category,
                    description: String::new(),
                    start: start.mode(),
                    on_existing,
                    max_connections: None,
                    speed_limit: None,
                },
            },
            What::Video { page, info } => {
                let choice = choice
                    .zip(info.as_ref())
                    .and_then(|(c, i)| i.choices.get(c));
                let Some(choice) = choice.cloned() else {
                    return false;
                };
                Command::AddVideo {
                    req,
                    item: AddVideo {
                        page: page.clone(),
                        choice,
                        dir,
                        file_name: name,
                        category,
                        description: String::new(),
                        start: start.mode(),
                        on_existing,
                    },
                }
            }
            What::List { .. } | What::Page { .. } | What::Torrent { .. } => return false,
        };
        self.hand_in(&mut n, token, req, c);
        if matches!(start, Start::Queue) {
            self.send(Command::StartQueue(MAIN_QUEUE));
        }
        true
    }
    /// What the user has decided about an offer goes to the engine.
    fn hand_in(&self, n: &mut Inner, token: u64, req: RequestId, c: Command) {
        let old = n.offers.get_mut(&token).and_then(|o| {
            o.sent = true;
            o.probe.take()
        });
        n.asked.insert(req, Asked::Add(token));
        if let Some(old) = old {
            n.asked.remove(&old);
            self.send(Command::CancelProbe(old));
        }
        self.send(c);
    }
    fn add_list(
        &self,
        token: u64,
        picked: &[usize],
        quality: VideoQuality,
        dir: PathBuf,
        start: Start,
    ) -> bool {
        let mut n = self.lock();
        let what = n.offers.get(&token).filter(|o| !o.sent).map(|o| &o.what);
        let Some(What::List { info: Some(l), .. }) = what else {
            return false;
        };
        let entries = picked.iter().map(|i| l.entries.get(*i).cloned());
        let Some(entries) = entries.collect::<Option<Vec<_>>>() else {
            return false;
        };
        let list = AddVideoList {
            entries,
            quality,
            dir,
            category: match quality {
                VideoQuality::SoundOnly => Category::Music,
                _ => Category::Video,
            },
            start: start.mode(),
        };
        let req = RequestId(n.number());
        self.hand_in(&mut n, token, req, Command::AddVideoList { req, list });
        true
    }
    /// False: it could not be read, or is too large for one.
    fn open_torrent(&self, path: &Path) -> bool {
        const MAX: u64 = 16 << 20;
        let read = || {
            use std::io::Read;
            let mut b = vec![];
            let f = std::fs::File::open(path)?;
            f.take(MAX + 1).read_to_end(&mut b).map(|_| b)
        };
        let Some(data) = read().ok().filter(|b| b.len() as u64 <= MAX) else {
            return false;
        };
        self.lock().offer_torrent(TorrentSource::File(data));
        (self.wake)();
        true
    }
    fn add_torrent(
        &self,
        token: u64,
        picked: &[usize],
        name: String,
        dir: PathBuf,
        start: Start,
    ) -> bool {
        let mut n = self.lock();
        let what = n.offers.get(&token).filter(|o| !o.sent).map(|o| &o.what);
        let Some(What::Torrent { info: Some(i), .. }) = what else {
            return false;
        };
        let files = picked.iter().map(|p| i.files.get(*p).map(|f| f.number));
        let Some(files) = files.collect::<Option<Vec<_>>>() else {
            return false;
        };
        let item = AddTorrent {
            data: i.data.clone(),
            files,
            dir,
            file_name: name,
            category: i.category,
            description: String::new(),
            start: start.mode(),
        };
        let req = RequestId(n.number());
        self.hand_in(&mut n, token, req, Command::AddTorrent { req, item });
        if matches!(start, Start::Queue) {
            self.send(Command::StartQueue(MAIN_QUEUE));
        }
        true
    }
    /// False: they are too many.
    fn take_links(&self, token: u64, picked: &[usize]) -> bool {
        let mut n = self.lock();
        let Some(What::Page {
            request,
            info: Some(page),
        }) = n.offers.get(&token).map(|o| &o.what)
        else {
            return false;
        };
        let links: Vec<&PageLink> = picked.iter().filter_map(|i| page.links.get(*i)).collect();
        // The page itself makes room for one.
        if links.is_empty() || n.offers.len() - 1 + links.len() > MAX_WAITING {
            return false;
        }
        // Asking about each by itself would start yt-dlp as many times, so they are one list.
        let mut seen = HashSet::new();
        let videos: Vec<_> = links
            .iter()
            .filter_map(|l| {
                let url = urls::video_page(&l.url).filter(|u| seen.insert(u.clone()))?;
                let title = match l.text.is_empty() {
                    true => url.clone(),
                    false => l.text.clone(),
                };
                Some(VideoListEntry {
                    url,
                    title,
                    duration_secs: None,
                })
            })
            .collect();
        let many = videos.len() > 1;
        let home = urls::origin(&request.url);
        let item = |l: &&PageLink| Item {
            request: RequestSpec {
                url: l.url.clone(),
                referer: Some(request.url.clone()),
                // Never to another site.
                credentials: request
                    .credentials
                    .clone()
                    .filter(|_| urls::origin(&l.url) == home),
                ..Default::default()
            },
            file_name: None,
            mime: None,
            size: None,
        };
        let files = links
            .iter()
            .filter(|l| !many || urls::video_page(&l.url).is_none());
        let files = files.map(item).collect();
        let (url, title) = (request.url.clone(), page.title.clone());
        n.offers.remove(&token);
        n.offer_files(files, false);
        if many {
            for part in videos.chunks(MAX_VIDEOS) {
                let list = VideoList {
                    title: title.clone(),
                    entries: part.into(),
                    cut: false,
                    suggested_dir: n.dir_for(Category::Video),
                };
                let page = VideoPage {
                    url: url.clone(),
                    ..Default::default()
                };
                n.offer_list(page, Some(list), false);
            }
        }
        n.out.push(json!({ "t": "added", "token": token }));
        drop(n);
        (self.wake)();
        true
    }
    fn options(&self, connections: u8, limit: Option<u64>, dir: &Path, at_once: u8) {
        let mut n = self.lock();
        let old = n.dir_for(Category::General);
        n.change(|s| {
            s.max_connections = connections;
            s.speed_limit = limit;
            // The folders of the categories move along with the one they are in.
            for r in &mut s.categories {
                if let Ok(rest) = r.dir.strip_prefix(&old) {
                    r.dir = match rest.as_os_str().is_empty() {
                        true => dir.into(),
                        false => dir.join(rest),
                    };
                }
            }
        });
        if n.queue(MAIN_QUEUE).is_some_and(|q| q.max_active != at_once) {
            n.change_queue(MAIN_QUEUE, |q| q.max_active = at_once);
        }
    }
    /// False: one of them is no site, and nothing was changed.
    fn sites(&self, v: Vec<SiteLimit>) -> bool {
        let mut out: Vec<SiteLimit> = vec![];
        for l in v {
            let Some(pattern) = urls::site(&l.pattern) else {
                return false;
            };
            out.retain(|o| o.pattern != pattern);
            out.push(SiteLimit { pattern, ..l });
        }
        self.lock().change(|s| s.site_limits = out);
        true
    }
    /// False: something in it cannot be used, and nothing was changed.
    fn proxy(&self, host: Option<String>, port: u16, user: &str, password: String) -> bool {
        let Some(host) = host else {
            // The login stays, for when it is used again.
            self.lock().change(|s| s.proxy = ProxyMode::None);
            return true;
        };
        let Some(host) = urls::site(&host).filter(|_| port > 0) else {
            return false;
        };
        let old = self.lock().proxy_user.clone();
        let missing = user != old && password.is_empty();
        if !user.is_empty() && (missing || urls::login_problem(user, &password).is_some()) {
            return false;
        }
        let slot = SecretSlot::Proxy;
        if user.is_empty() && !old.is_empty() {
            self.send(Command::SetSecret { slot, value: None });
        } else if !password.is_empty() && !user.is_empty() {
            let value = Some(Credentials {
                user: user.into(),
                password: Secret(password),
            });
            self.send(Command::SetSecret { slot, value });
        }
        self.set_proxy_user(user);
        let proxy = ProxyMode::Http { host, port };
        self.lock().change(|s| s.proxy = proxy);
        true
    }
    /// Only the name, to show it.
    fn set_proxy_user(&self, user: &str) {
        self.lock().proxy_user = user.into();
        let mut v = ui_file(&self.data_dir);
        v["proxy_user"] = user.into();
        // Without it only the name is missing in the settings the next time.
        let _ = std::fs::write(self.data_dir.join(UI_FILE), v.to_string());
    }
    fn types(&self, category: Category, extensions: Vec<String>, dir: PathBuf) -> bool {
        if category == Category::General || !dir.is_absolute() {
            return false;
        }
        self.lock().change(|s| {
            for r in &mut s.categories {
                if r.category == category {
                    (r.extensions, r.dir) = (extensions.clone(), dir.clone());
                } else {
                    // The first category that knows a type gets the file.
                    r.extensions.retain(|e| !extensions.contains(e));
                }
            }
        });
        true
    }

    /// What the browser has handed over and the user has not decided about goes into the list,
    /// stopped. Videos cannot: they need a choice.
    fn save_offers(&self) {
        let end = Instant::now() + SAVE_LIMIT;
        loop {
            let mut n = self.lock();
            for e in self.engine.drain_events() {
                n.event(e);
            }
            let mut seen: HashSet<String> = n
                .downloads
                .values()
                .filter(|i| !matches!(i.status, Status::Complete | Status::Failed(_)))
                .map(|i| i.url.clone())
                .collect();
            // Those on their way into the list are not in it yet.
            seen.extend(
                n.offers
                    .values()
                    .filter(|o| o.sent)
                    .filter_map(|o| match &o.what {
                        What::File { request, .. } => Some(request.url.clone()),
                        _ => None,
                    }),
            );
            let mut waiting = false;
            let tokens: Vec<u64> = n.offers.keys().copied().collect();
            for t in tokens {
                let req = RequestId(n.number());
                let Some(o) = n.offers.get(&t).filter(|o| o.browser) else {
                    continue;
                };
                let What::File { request, name, .. } = &o.what else {
                    waiting |= o.sent;
                    continue;
                };
                if o.sent {
                    waiting = true;
                    continue;
                }
                if o.tries == 2 || !seen.insert(request.url.clone()) {
                    continue;
                }
                let category = n.category(name);
                let item = AddDownload {
                    request: request.clone(),
                    // The second time it may have been the folder.
                    dir: n.dir_for(match o.tries {
                        0 => category,
                        _ => Category::General,
                    }),
                    file_name: name.clone(),
                    category,
                    description: String::new(),
                    start: StartMode::Later,
                    on_existing: OnExisting::AutoRename,
                    max_connections: None,
                    speed_limit: None,
                };
                if let Some(o) = n.offers.get_mut(&t) {
                    (o.sent, o.tries) = (true, o.tries + 1);
                }
                n.asked.insert(req, Asked::Add(t));
                self.send(Command::Add { req, item });
                waiting = true;
            }
            drop(n);
            if !waiting || Instant::now() > end {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    pub fn shutdown(&self) {
        // From here on the browser is told so, and keeps what it has.
        if std::mem::replace(&mut self.lock().closing, true) {
            return;
        }
        self.save_offers();
        self.engine.shutdown();
        // Not the socket: until the program is gone, the browser is to hear that it is closing.
    }
}

#[cfg(test)]
mod tests;
