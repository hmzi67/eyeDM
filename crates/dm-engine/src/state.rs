//! State shared between the manager, one download's coordinator and its connections.
use crate::digest::Logins;
use crate::formats::{wish_label, Choice, Direct};
use crate::http::{Browser, ProxyConf};
use crate::limiter::Limiter;
use crate::splitter::{Seg, Table};
use crate::store::{self, IoLock, Record};
use crate::util::lock;
use crate::VideoTools;
use dm_api::*;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use url::Url;

/// Engine-wide things a connection needs.
pub struct Env {
    settings: Mutex<Arc<Settings>>,
    /// Key "proxy" or a `site_key`.
    pub secrets: Mutex<HashMap<String, Credentials>>,
    pub logins: Logins,
    pub global: Limiter,
    /// Downloads running now, of any kind.
    pub running: AtomicUsize,
    pub video: VideoTools,
    pub aria2c: Option<PathBuf>,
    /// Who takes part in torrents, as aria2c remembers them.
    pub dht: PathBuf,
    /// Where the formats of the videos asked about lately are. Only ever in memory.
    direct: Mutex<HashMap<(String, String), BTreeMap<String, Direct>>>,
}

/// The page and, if the video is not the page's own, the stream.
fn direct_key(p: &VideoPage, source: usize) -> (String, String) {
    let stream = source.checked_sub(1).and_then(|n| p.streams.get(n));
    (p.url.clone(), stream.cloned().unwrap_or_default())
}

impl Env {
    pub fn new(
        settings: Settings,
        secrets: HashMap<String, Credentials>,
        video: VideoTools,
        aria2c: Option<PathBuf>,
        dht: PathBuf,
    ) -> Self {
        Env {
            global: Limiter::new(settings.speed_limit),
            settings: Mutex::new(Arc::new(settings)),
            secrets: Mutex::new(secrets),
            logins: Logins::default(),
            running: AtomicUsize::new(0),
            video,
            aria2c,
            dht,
            direct: Mutex::default(),
        }
    }
    pub fn learn_direct(&self, p: &VideoPage, source: usize, d: BTreeMap<String, Direct>) {
        let mut all = lock(&self.direct);
        if all.len() >= 64 {
            // shortcut: forgets all at once, when asking again for one of them is ever noticed
            all.clear();
        }
        all.insert(direct_key(p, source), d);
    }
    pub fn forget_direct(&self, p: &VideoPage, source: usize) {
        lock(&self.direct).remove(&direct_key(p, source));
    }
    /// `None` if one of the formats is not known to be a plain file.
    pub fn direct(&self, p: &VideoPage, c: &Choice) -> Option<Vec<Direct>> {
        let all = lock(&self.direct);
        let here = all.get(&direct_key(p, c.source))?;
        c.formats.iter().map(|f| here.get(f).cloned()).collect()
    }
    pub fn settings(&self) -> Arc<Settings> {
        lock(&self.settings).clone()
    }
    pub fn set_settings(&self, s: Settings) {
        self.global.set(s.speed_limit);
        *lock(&self.settings) = Arc::new(s);
    }
    pub fn read_timeout(&self) -> Duration {
        Duration::from_secs(self.settings().read_timeout_secs.max(1) as u64)
    }
    pub fn proxy(&self) -> Option<ProxyConf> {
        match &self.settings().proxy {
            ProxyMode::None => None,
            ProxyMode::Http { host, port } => Some(ProxyConf {
                host: host.clone(),
                port: *port,
                credentials: lock(&self.secrets).get("proxy").cloned(),
            }),
        }
    }
    pub fn saved(&self, u: &Url) -> Option<Credentials> {
        lock(&self.secrets).get(&site_key(u)).cloned()
    }
}

/// A login belongs to one scheme, host and port, never to a host as a whole.
pub fn site_key(u: &Url) -> String {
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    let port = u.port_or_known_default().unwrap_or(0);
    format!("site:{}://{host}:{port}", u.scheme())
}

/// So that a login typed in for one proxy never goes to the next one.
pub fn proxy_key(p: &ProxyConf) -> String {
    format!("proxy:{}:{}", p.host, p.port)
}

/// For the user: the port only if it is unusual. `settings::site_keys` accepts it.
pub fn site_name(u: &Url) -> String {
    let host = u.host_str().unwrap_or("");
    match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_string(),
    }
}

/// The page's address can hold as much as a cookie, so it is sealed like one.
pub fn seal_page(p: &VideoPage) -> Result<String, EngineError> {
    crate::dpapi::seal_json(&(&p.url, &p.streams, &p.title, &p.user_agent))
}

fn open_page(sealed: &str) -> Option<VideoPage> {
    let (url, streams, title, user_agent) = crate::dpapi::open_json(sealed)?;
    Some(VideoPage {
        url,
        streams,
        title,
        user_agent,
    })
}

pub struct Conn {
    pub token: u64,
    pub number: u8,
    pub state: ConnState,
    pub cancel: Arc<AtomicBool>,
    /// A segment file is open; it must be closed before the files may change.
    pub file_open: bool,
}

/// A login the user just typed in. Only this download uses it, until the server has
/// accepted it: then it is stored, or kept for the session.
pub struct Trial {
    /// A `site_key` or `proxy_key`.
    pub key: String,
    pub value: Credentials,
    pub remember: bool,
    /// The manager still has to take it over.
    pub accepted: bool,
}

pub struct Core {
    pub rec: Record,
    pub table: Table,
    pub browser: Arc<Browser>,
    /// Of a video, unsealed.
    pub page: Option<VideoPage>,
    pub credentials: Option<Credentials>,
    pub trials: Vec<Trial>,
    pub conns: Vec<Conn>,
    /// Bytes received in this run per connection number.
    pub by_number: BTreeMap<u8, u64>,
    /// Numbers whose connection broke and has not been replaced yet.
    pub retrying: Vec<u8>,
    pub received: u64,
    pub rate: u64,
    /// Those a torrent is connected with.
    pub others: u8,
    /// Data was flushed that the state file does not know of yet.
    pub unsaved: bool,
    /// What there was when this run began has not been compared with the server's file yet,
    /// and the server has not said either that it is still the same.
    pub unproven: bool,
    /// Used instead of the one on record, which must not hold it.
    pub address: Option<String>,
    /// Longest stretch to ask for at once.
    pub piece: Option<u64>,
    /// The files of a video that are being fetched. Lock theirs after this one, never before.
    pub children: Vec<Arc<Shared>>,
}

impl Core {
    pub fn trial(&self, key: &str) -> Option<Credentials> {
        let t = self.trials.iter().find(|t| t.key == key);
        t.map(|t| t.value.clone())
    }

    /// The server took this login. One that was withdrawn meanwhile no longer counts.
    pub fn accept(&mut self, key: &str, used: &Credentials) {
        if let Some(t) = self.trials.iter_mut().find(|t| t.key == key) {
            if t.value == *used {
                t.accepted = true;
                self.adopt(key, used);
            }
        }
    }

    /// Keeps a login that works for the rest of this download, if it is for its own site.
    pub fn adopt(&mut self, key: &str, used: &Credentials) {
        let own = crate::http::parse_url(&self.rec.url).is_ok_and(|(u, _)| site_key(&u) == key);
        if own && self.trial(key).as_ref() == Some(used) {
            self.credentials = Some(used.clone());
        }
    }

    pub fn conn(&mut self, token: u64) -> Option<&mut Conn> {
        self.conns.iter_mut().find(|c| c.token == token)
    }

    /// Bytes on disk, and all of them.
    pub fn amount(&self) -> (u64, Option<u64>) {
        match (&self.rec.video, &self.rec.torrent) {
            (Some(v), _) => (v.bytes, v.size),
            (_, Some(t)) => (t.bytes, t.size),
            _ => (self.table.downloaded(), self.table.size()),
        }
    }

    pub fn progress(&self) -> Progress {
        let (downloaded, size) = self.amount();
        let video = self.rec.status == Status::Downloading && self.rec.video.is_some();
        Progress {
            downloaded,
            size,
            rate: self.rate,
            eta_secs: size
                .filter(|_| self.rate > 0)
                .map(|s| s.saturating_sub(downloaded).div_ceil(self.rate)),
            connections: match self.children.is_empty() {
                true => self.conns.len() as u8 + video as u8 + self.others,
                false => self
                    .children
                    .iter()
                    .map(|s| lock(&s.core).conns.len() as u8)
                    .sum(),
            },
        }
    }

    fn segments(&self, from: u64) -> impl Iterator<Item = SegmentView> + '_ {
        self.table.segs().iter().map(move |s: &Seg| SegmentView {
            start: from + s.start,
            end: s.end.map(|e| from + e),
            done: s.done(),
            active: s.owner.is_some(),
        })
    }

    fn connections(&self) -> Vec<ConnView> {
        let bytes = |n: u8| self.by_number.get(&n).copied().unwrap_or(0);
        let mut v: Vec<ConnView> = self
            .conns
            .iter()
            .map(|x| (x.number, x.state))
            .chain(self.retrying.iter().map(|n| (*n, ConnState::Retrying)))
            .map(|(number, state)| ConnView {
                number,
                downloaded: bytes(number),
                state,
            })
            .collect();
        v.sort_by_key(|v| v.number);
        v
    }
}

pub struct Shared {
    pub id: DownloadId,
    /// `downloads\<id>` in the data folder.
    pub folder: PathBuf,
    pub core: Mutex<Core>,
    pub limiter: Arc<Limiter>,
    pub running: AtomicBool,
    io: IoLock,
}

impl Shared {
    pub fn new(folder: PathBuf, rec: Record, table: Table) -> Self {
        Shared {
            id: DownloadId(rec.id),
            folder,
            limiter: Arc::new(Limiter::new(rec.speed_limit)),
            running: AtomicBool::new(false),
            io: IoLock::default(),
            core: Mutex::new(Core {
                browser: Arc::new(rec.browser()),
                page: rec.video.as_ref().and_then(|v| open_page(&v.page)),
                credentials: rec.credentials.as_deref().and_then(crate::dpapi::open),
                rec,
                table,
                trials: Vec::new(),
                conns: Vec::new(),
                by_number: BTreeMap::new(),
                retrying: Vec::new(),
                received: 0,
                rate: 0,
                others: 0,
                unsaved: false,
                unproven: false,
                address: None,
                piece: None,
                children: Vec::new(),
            }),
        }
    }

    /// One file of a video, downloaded like any other but under the video's own speed limit.
    pub fn child(&self, folder: PathBuf, rec: Record, table: Table, d: &Direct) -> Self {
        let mut s = Shared::new(folder, rec, table);
        s.limiter = self.limiter.clone();
        {
            let mut c = lock(&s.core);
            c.address = Some(d.url.clone());
            c.piece = d.piece;
        }
        s
    }

    /// Writes the current state. Never call while holding `core`.
    pub fn save(&self) -> Result<(), EngineError> {
        self.io.hold(|| {
            let rec = {
                let mut c = lock(&self.core);
                let c = &mut *c;
                c.unsaved = false;
                c.rec.take_table(&c.table);
                c.rec.clone()
            };
            store::write_json(&self.folder, "state", &rec)
        })
    }

    pub fn info(&self) -> DownloadInfo {
        let c = lock(&self.core);
        let r = &c.rec;
        let (downloaded, size) = c.amount();
        let choice = r.video.as_ref().and_then(|v| Choice::parse(&v.choice));
        DownloadInfo {
            video: r
                .video
                .as_ref()
                .and_then(|v| v.wish)
                .map(wish_label)
                .or(choice.map(|c| c.label())),
            torrent: r.torrent.is_some(),
            live: r.video.as_ref().is_some_and(|v| v.live),
            id: self.id,
            url: c.page.as_ref().map_or(&r.url, |p| &p.url).clone(),
            referer: r.referer.clone(),
            file_name: r.file_name.clone(),
            dir: r.dir.clone(),
            category: r.category,
            description: r.description.clone(),
            size,
            status: r.status.clone(),
            resumable: r.resumable,
            queue: r.queue.map(QueueId),
            queue_pos: r.queue_pos,
            added: r.added,
            last_try: r.last_try,
            downloaded,
            speed_limit: r.speed_limit,
        }
    }

    pub fn progress(&self) -> Option<Progress> {
        self.running
            .load(Ordering::Acquire)
            .then(|| lock(&self.core).progress())
    }

    pub fn details(&self) -> Details {
        let c = lock(&self.core);
        if !c.children.is_empty() {
            let (mut segments, mut connections, mut from) = (vec![], vec![], 0);
            for s in &c.children {
                let f = lock(&s.core);
                connections.extend(f.connections());
                // Until its length is known nobody can say where the next one begins.
                let Some(size) = f.table.size() else { break };
                segments.extend(f.segments(from));
                from += size;
            }
            for (n, v) in (1..).zip(&mut connections) {
                v.number = n;
            }
            return Details {
                progress: c.progress(),
                segments,
                connections,
            };
        }
        if c.rec.video.is_some() {
            let progress = c.progress();
            let one = (progress.connections > 0).then_some(ConnView {
                number: 1,
                downloaded: c.received,
                state: ConnState::Receiving,
            });
            return Details {
                progress,
                segments: vec![],
                connections: one.into_iter().collect(),
            };
        }
        Details {
            progress: c.progress(),
            segments: c.segments(0).collect(),
            connections: c.connections(),
        }
    }
}
