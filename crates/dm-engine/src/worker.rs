//! One connection working on one segment.
use crate::headers::{is_strong_etag, same_etag, ContentRange};
use crate::http::{self, Head, HttpError};
use crate::limiter::acquire;
use crate::splitter::Table;
use crate::state::{proxy_key, site_key, site_name, Core, Env, Shared};
use crate::store::{prune_segments, seg_path};
use crate::util::{disk_err, lock};
use dm_api::{ConnState, Credentials, EngineError, PromptKind};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

pub const OVERLAP: u64 = 64;
/// Compared at once where only the data itself tells whether the file has changed: the server
/// gives no ETag or Last-Modified, or not the one we know.
const WIDE: u64 = 4096;
/// Requests for that when a download goes on, each on a connection of its own.
const PLACES: u64 = 12;
/// A slow server is not asked for more of them after this. The response with the data waits.
const CHECK_TIME: Duration = Duration::from_secs(5);
/// Time from one flush to the next, which is what a power cut costs. On a slow disk it is
/// `SYNC_SHARE` times as long as the last flush took, so that flushing stays at 2 % of the
/// time, but never more than `SYNC_MOST`.
const SYNC_EVERY: Duration = Duration::from_secs(1);
const SYNC_MOST: Duration = Duration::from_secs(5);
const SYNC_SHARE: u32 = 50;

#[derive(Debug)]
pub struct Failure {
    pub error: EngineError,
    /// Trying again would not help.
    pub fatal: bool,
    /// Our own disk or system, not the server.
    pub local: bool,
    /// New data arrived on this connection first.
    pub progressed: bool,
    pub retry_after: Option<Duration>,
}

/// How a connection ended.
#[derive(Debug)]
pub enum End {
    Done,
    Cancelled,
    /// Bytes of ours differ from the server's. `vouched`: by its validators it is still
    /// the same file, so only this segment is suspect.
    Mismatch {
        seg: u32,
        vouched: bool,
    },
    /// The extra request that compares bytes did not get through.
    CheckFailed(Failure),
    /// Try again at once: the server objected to the Range header.
    WithoutRange,
    Failed(Failure),
    /// The stretch asked for has arrived; the segment goes on.
    More,
    /// With the site that wants the login, see `state::site_key`.
    Ask(PromptKind, Option<String>),
}

/// Something on this PC is in the way.
fn fatal(error: EngineError) -> End {
    End::Failed(Failure {
        error,
        fatal: true,
        local: true,
        progressed: false,
        retry_after: None,
    })
}

/// The server gave an answer that will not get better.
fn hopeless(error: EngineError) -> End {
    End::Failed(Failure {
        error,
        fatal: true,
        local: false,
        progressed: false,
        retry_after: None,
    })
}

fn transient(error: EngineError, progressed: bool) -> End {
    End::Failed(Failure {
        error,
        fatal: false,
        local: false,
        progressed,
        retry_after: None,
    })
}

/// What we asked for and what we already know about the file.
#[derive(Clone, Debug, Default)]
pub struct Asked {
    /// Nothing downloaded yet: the response defines the file.
    pub fresh: bool,
    pub range: Option<(u64, Option<u64>)>,
    pub size: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

#[derive(Debug, PartialEq)]
pub enum Verdict {
    /// Fresh download of this size.
    Begin {
        size: Option<u64>,
        resumable: bool,
    },
    /// The requested bytes of the same file.
    Continue,
    Changed {
        new_size: Option<u64>,
        etag: bool,
        modified: bool,
    },
    /// Whole file sent although a range was requested; nothing suggests it changed.
    RangeIgnored,
    /// Ask again without a Range header.
    WithoutRange,
    Auth(Option<String>),
    Status,
    /// Compressed for the transfer, although we asked for it not to be.
    Encoded,
    Bad(&'static str),
}

/// Interprets a response. Pure, so every odd server can be a unit test.
pub fn judge(a: &Asked, h: &Head) -> Verdict {
    if h.status == 206 && h.multipart {
        return Verdict::Bad("multipart range");
    }
    match h.status {
        401 if h.challenge.is_some() => return Verdict::Auth(h.challenge.clone().flatten()),
        200 | 203 | 206 | 416 => {}
        _ => return Verdict::Status,
    }
    if h.encoded && h.status != 416 {
        return Verdict::Encoded;
    }
    if a.fresh {
        return match (h.status, h.range) {
            (206, _) if a.range.is_none() => Verdict::Bad("unexpected partial response"),
            (
                206,
                Some(ContentRange::Range {
                    first: 0, total, ..
                }),
            ) => match total {
                Some(t) => Verdict::Begin {
                    size: Some(t),
                    resumable: true,
                },
                None => Verdict::WithoutRange,
            },
            (206, _) => Verdict::Bad("wrong Content-Range"),
            (416, Some(ContentRange::Unsatisfied { total: 0 })) => Verdict::Begin {
                size: Some(0),
                resumable: true,
            },
            (416, _) if a.range.is_some() => Verdict::WithoutRange,
            (416, _) => Verdict::Status,
            _ => Verdict::Begin {
                size: h.length,
                resumable: false,
            },
        };
    }
    let new_size = match (h.status, h.range) {
        (206, Some(ContentRange::Range { total, .. })) => total,
        (416, Some(ContentRange::Unsatisfied { total })) => Some(total),
        (200 | 203, _) => h.length,
        _ => None,
    };
    let both = |x: &Option<String>, y: &Option<String>, same: fn(&str, &str) -> bool| {
        x.as_deref().zip(y.as_deref()).map(|(x, y)| same(x, y))
    };
    let etag = both(&a.etag, &h.etag, same_etag);
    let modified = both(&a.last_modified, &h.last_modified, |x, y| {
        httpdate::parse_http_date(x).ok() == httpdate::parse_http_date(y).ok()
    });
    let resized = a.size.zip(new_size).is_some_and(|(x, y)| x != y);
    // An equal ETag outweighs a differing date (mirrors often disagree on dates).
    let modified_changed = modified == Some(false) && etag != Some(true);
    if resized || etag == Some(false) || modified_changed {
        return Verdict::Changed {
            new_size,
            etag: etag == Some(false),
            modified: modified_changed,
        };
    }
    match (h.status, h.range) {
        (206, Some(ContentRange::Range { first, last, total })) => {
            let (from, to) = a.range.unwrap_or((0, None));
            if first != from || to.is_some_and(|t| last > t) || total.is_none() {
                Verdict::Bad("wrong Content-Range")
            } else {
                Verdict::Continue
            }
        }
        (206, _) => Verdict::Bad("missing Content-Range"),
        (416, _) => Verdict::Bad("range refused"),
        _ => Verdict::RangeIgnored,
    }
}

/// Does the response carry the validator we know, unchanged? One that is missing now does
/// not count, and a weak ETag never promises equal bytes.
pub fn vouched(a: &Asked, h: &Head) -> bool {
    match &a.etag {
        Some(e) if is_strong_etag(e) => h.etag.as_ref() == Some(e),
        _ => a
            .last_modified
            .as_deref()
            .zip(h.last_modified.as_deref())
            .is_some_and(|(x, y)| {
                let (x, y) = (httpdate::parse_http_date(x), httpdate::parse_http_date(y));
                x.is_ok() && x.ok() == y.ok()
            }),
    }
}

/// What a response means that gives us no data.
fn unusable(v: Verdict, asked: &Asked, r: &http::Response) -> End {
    match v {
        Verdict::Changed {
            new_size,
            etag,
            modified,
        } => End::Ask(
            PromptKind::RemoteChanged {
                old_size: asked.size,
                new_size,
                etag_changed: etag,
                modified_changed: modified,
            },
            None,
        ),
        // Over a connection that lost its encryption on the way nothing would be sent.
        Verdict::Auth(_) if r.downgraded => hopeless(EngineError::AuthRequired),
        Verdict::Auth(realm) => End::Ask(
            PromptKind::AuthRequired {
                host: site_name(&r.url),
                realm,
                proxy: false,
            },
            Some(site_key(&r.url)),
        ),
        Verdict::Status => {
            let s = r.head.status;
            End::Failed(Failure {
                error: if s == 401 {
                    EngineError::AuthRequired
                } else {
                    EngineError::Http { status: s }
                },
                fatal: !http::retryable_status(s),
                local: false,
                progressed: false,
                retry_after: r.head.retry_after,
            })
        }
        Verdict::Encoded => hopeless(EngineError::Protocol("unexpected Content-Encoding".into())),
        Verdict::Bad(m) => transient(EngineError::Protocol(m.into()), false),
        _ => transient(EngineError::Protocol("unexpected response".into()), false),
    }
}

/// Data on disk that belongs together.
struct Stretch {
    /// Its place in the finished file.
    start: u64,
    len: u64,
    path: PathBuf,
    /// Where it begins in `path`.
    base: u64,
}

impl Stretch {
    fn read(&self, off: u64, len: u64) -> Option<(u64, Vec<u8>)> {
        let mut f = File::open(&self.path).ok()?;
        f.seek(SeekFrom::Start(self.base + off)).ok()?;
        let mut b = vec![0; len as usize];
        f.read_exact(&mut b).ok()?;
        Some((self.start + off, b))
    }
}

/// Spreads `PLACES` evenly over stretches of these lengths, the first and the last bytes among
/// them. Each is (stretch, position in it, length). The order is such that the first few alone
/// are spread as well. The last bytes come first, as changed files often begin the same.
fn spread(lens: &[u64]) -> Vec<(usize, u64, u64)> {
    let total: u64 = lens.iter().sum();
    let place = |n: u64| {
        let mut at = (total.checked_sub(1)? as u128 * n as u128 / (PLACES - 1) as u128) as u64;
        let i = lens.iter().position(|len| {
            let here = at < *len;
            at -= if here { 0 } else { *len };
            here
        })?;
        let len = lens[i].min(WIDE);
        Some((i, at.min(lens[i] - len), len))
    };
    let mut all: Vec<_> = (0..PLACES).rev().filter_map(place).collect();
    all.dedup();
    (0..3)
        .flat_map(|k| all.iter().skip(k).step_by(3))
        .copied()
        .collect()
}

/// Everything about a request that stays the same for one connection.
struct Link<'a> {
    agent: &'a ureq::Agent,
    url: &'a Url,
    browser: &'a http::Browser,
    referer: Option<&'a str>,
    own: Option<&'a Credentials>,
    saved: &'a dyn Fn(&Url) -> Option<Credentials>,
    proxy: Option<&'a http::ProxyConf>,
}

pub struct Job {
    pub shared: Arc<Shared>,
    pub env: Arc<Env>,
    pub token: u64,
    pub number: u8,
    pub seg: u32,
    pub fresh: bool,
    /// Compare before asking for data, not while the response waits.
    pub check_first: bool,
    pub cancel: Arc<AtomicBool>,
}

/// What tells later whether the file on the server is still the same.
fn remember(core: &mut Core, h: &Head) {
    // The mirrors of a video site each have an ETag of their own for the same file.
    core.rec.etag = h.etag.clone().filter(|_| core.address.is_none());
    core.rec.last_modified = h.last_modified.clone();
}

impl Job {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn set_state(&self, s: ConnState) {
        if let Some(c) = lock(&self.shared.core).conn(self.token) {
            c.state = s;
        }
    }

    pub fn run(mut self) -> End {
        let mut end = self.connect();
        while matches!(end, End::More) {
            if self.fresh {
                // `begin` has made a new table with this one segment.
                (self.fresh, self.seg) = (false, 0);
            }
            end = self.connect();
        }
        let mut core = lock(&self.shared.core);
        if let Some(c) = core.conn(self.token) {
            c.file_open = false;
        }
        if self.cancelled() {
            End::Cancelled
        } else {
            end
        }
    }

    fn connect(&self) -> End {
        let mut proxy = self.env.proxy();
        if let Some(p) = &mut proxy {
            let typed = lock(&self.shared.core).trial(&proxy_key(p));
            p.credentials = typed.or(p.credentials.take());
        }
        let agent =
            match http::make_agent(proxy.as_ref(), self.env.read_timeout(), self.cancel.clone()) {
                Ok(a) => a,
                Err(e) => return fatal(e),
            };
        let (url, referer, browser, own, asked, overlap, prove) = {
            let mut core = lock(&self.shared.core);
            let Some(seg) = core.table.get(self.seg).cloned() else {
                return End::Cancelled;
            };
            let have = seg.done();
            if have < OVERLAP {
                core.table.reset(self.seg);
            }
            let r = &core.rec;
            // As in `vouched`.
            let marked = r.etag.as_deref().is_some_and(is_strong_etag);
            let overlap = match marked || r.last_modified.is_some() {
                _ if have < OVERLAP => 0,
                true => OVERLAP,
                false => have.min(WIDE),
            };
            let from = if overlap > 0 {
                seg.pos - overlap
            } else {
                seg.start
            };
            let last = core.piece.map(|n| from + n - 1);
            let range = if self.fresh {
                (!r.no_range).then_some((0, last))
            } else {
                let end = seg.end.map(|e| e.saturating_sub(1));
                Some((from, end.into_iter().chain(last).min()))
            };
            let asked = Asked {
                fresh: self.fresh,
                range,
                size: core.table.size(),
                etag: r.etag.clone(),
                last_modified: r.last_modified.clone(),
            };
            let url = match &core.address {
                // Of a video.
                Some(a) => http::web_url(a),
                None => http::parse_url(&r.url),
            };
            let url = match url {
                Ok((u, _)) => u,
                Err(e) => return fatal(e),
            };
            (
                url,
                r.referer.clone(),
                core.browser.clone(),
                core.credentials.clone(),
                asked,
                overlap,
                !self.fresh && core.unproven,
            )
        };
        if self.cancelled() {
            return End::Cancelled;
        }
        let saved = |u: &Url| {
            let typed = lock(&self.shared.core).trial(&site_key(u));
            typed.or_else(|| self.env.saved(u))
        };
        let link = Link {
            agent: &agent,
            url: &url,
            referer: referer.as_deref(),
            browser: &browser,
            own: own.as_ref(),
            saved: &saved,
            proxy: proxy.as_ref(),
        };
        // New territory next to data we already have: is it still the same file?
        let new_ground = !self.fresh && overlap == 0;
        let mut to_check = new_ground || prove;
        if to_check && self.check_first {
            match self.check(&link, &asked, prove) {
                // The response with the data begins with bytes to compare. That must do.
                Err(End::CheckFailed(_)) if !new_ground => {}
                Err(e) => return e,
                // Not once more if the data request after it is refused.
                Ok(()) => lock(&self.shared.core).unproven = false,
            }
            to_check = false;
            if !new_ground {
                if let Err(e) = self.pause() {
                    return e;
                }
            }
        }
        let mut if_range = if self.fresh {
            None
        } else {
            asked
                .etag
                .clone()
                .filter(|e| is_strong_etag(e))
                .or_else(|| asked.last_modified.clone())
        };
        let resp = loop {
            let r = match self.send(&link, asked.range, if_range.as_deref()) {
                Ok(r) => r,
                Err(e) => return e,
            };
            match judge(&asked, &r.head) {
                Verdict::Begin { size, resumable } => match self.begin(&r.head, size, resumable) {
                    Ok(true) => break r,
                    Ok(false) => return End::Done,
                    Err(e) => return e,
                },
                Verdict::Continue => break r,
                Verdict::RangeIgnored if if_range.is_some() => {
                    if !vouched(&asked, &r.head) {
                        // The answer to If-Range is: not the file you know.
                        let etag = asked.etag.as_deref().is_some_and(is_strong_etag);
                        return End::Ask(
                            PromptKind::RemoteChanged {
                                old_size: asked.size,
                                new_size: r.head.length,
                                etag_changed: etag,
                                modified_changed: !etag,
                            },
                            None,
                        );
                    }
                    // The same file by its own account: only our If-Range confused it.
                    if_range = None;
                }
                Verdict::RangeIgnored => return End::Ask(PromptKind::CannotResume, None),
                Verdict::WithoutRange => {
                    lock(&self.shared.core).rec.no_range = true;
                    return End::WithoutRange;
                }
                v => return unusable(v, &asked, &r),
            }
        };
        let vouched = vouched(&asked, &resp.head);
        if to_check && !vouched {
            // With the response already open, a change before it was sent is noticed too.
            if let Err(e) = self.check(&link, &asked, prove) {
                return e;
            }
        }
        lock(&self.shared.core).unproven = false;
        if new_ground {
            self.settle(&resp.head);
        }
        self.receive(resp.body, &resp.head, overlap, vouched)
    }

    fn send(
        &self,
        link: &Link,
        range: Option<(u64, Option<u64>)>,
        if_range: Option<&str>,
    ) -> Result<http::Response, End> {
        let r = http::send(
            link.agent,
            &http::Request {
                url: link.url,
                referer: link.referer,
                browser: link.browser,
                range,
                if_range,
                own: link.own,
                saved: link.saved,
                logins: &self.env.logins,
                cancel: &self.cancel,
            },
        );
        if self.cancelled() {
            return Err(End::Cancelled);
        }
        if let Ok(r) = &r {
            let mut core = lock(&self.shared.core);
            // For https the proxy has opened a tunnel. Otherwise the answer may be the proxy's own,
            // and only some of them mean that it has let us through.
            let s = r.head.status;
            let through = r.url.scheme() == "https" || s < 400 || matches!(s, 401 | 404);
            let used = link.proxy.filter(|_| through);
            if let Some((p, c)) = used.and_then(|p| Some((p, p.credentials.as_ref()?))) {
                core.accept(&proxy_key(p), c);
            }
            if (200..300).contains(&r.head.status) {
                if let Some(c) = &r.login {
                    core.accept(&site_key(&r.url), c);
                }
                // A redirect may as well lead to a login page, so it does not count as
                // accepted. This download goes on with the login all the same.
                for (u, c) in &r.passed {
                    core.adopt(&site_key(u), c);
                }
            }
        }
        r.map_err(|e| match e {
            HttpError::Transient(e) => transient(e, false),
            HttpError::Fatal(e) => hopeless(e),
            HttpError::ProxyAuth => End::Ask(
                PromptKind::AuthRequired {
                    host: link.proxy.map(|p| p.host.clone()).unwrap_or_default(),
                    realm: None,
                    proxy: true,
                },
                link.proxy.map(proxy_key),
            ),
        })
    }

    /// Compares data we have with the server's: the end of the longest stretch, or `all`, which
    /// is `PLACES` places spread over everything there is. That happens once each time a
    /// download goes on. For servers without validators this and the bytes before the point
    /// where each segment goes on are the only signs of a changed file. So a change that leaves
    /// all of these alone goes unnoticed; there are fewer if the server is slow or refuses so
    /// many requests. So does a change that happens between a check sent *before* the data
    /// request (`check_first`, for servers that allow a single connection) and that request.
    fn check(&self, link: &Link, known: &Asked, all: bool) -> Result<(), End> {
        self.set_state(ConnState::Verifying);
        let have = self.stretches();
        let places = if all {
            let lens: Vec<u64> = have.iter().map(|s| s.len).collect();
            spread(&lens)
        } else {
            let most = (0..have.len()).max_by_key(|i| have[*i].len);
            let end = |i: usize| {
                let len = have[i].len.min(WIDE);
                (i, have[i].len - len, len)
            };
            most.map(end).into_iter().collect()
        };
        let ours: Vec<_> = places
            .into_iter()
            .filter_map(|(i, off, len)| have[i].read(off, len))
            .collect();
        if ours.is_empty() {
            return Err(transient(
                EngineError::Protocol("nothing to compare yet".into()),
                false,
            ));
        }
        let started = Instant::now();
        for (n, (at, ours)) in ours.iter().enumerate() {
            let mut tries = 0;
            while let Err(e) = self.compare(link, known, *at, ours) {
                let End::Failed(f) = e else { return Err(e) };
                // Nobody else is at work while `all` is compared, so asking again can help.
                if n == 0 && !(all && self.check_first) {
                    return Err(End::CheckFailed(f));
                }
                tries += 1;
                if tries > 3 || started.elapsed() > CHECK_TIME {
                    return match n {
                        0 => Err(End::CheckFailed(f)),
                        _ => Ok(()),
                    };
                }
                self.pause()?;
            }
            if started.elapsed() > CHECK_TIME {
                break;
            }
        }
        Ok(())
    }

    /// A server that allows a single connection may count the last one a little longer.
    fn pause(&self) -> Result<(), End> {
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(50));
            if self.cancelled() {
                return Err(End::Cancelled);
            }
        }
        Ok(())
    }

    fn compare(&self, link: &Link, known: &Asked, at: u64, ours: &[u8]) -> Result<(), End> {
        let asked = Asked {
            range: Some((at, Some(at + ours.len() as u64 - 1))),
            ..known.clone()
        };
        let mut r = self.send(link, asked.range, None)?;
        match judge(&asked, &r.head) {
            Verdict::Continue => {}
            v => return Err(unusable(v, &asked, &r)),
        }
        let mut theirs = vec![0; ours.len()];
        r.body
            .read_exact(&mut theirs)
            .map_err(|e| transient(http::body_error(e), false))?;
        if ours != theirs {
            return Err(End::Mismatch {
                seg: self.seg,
                vouched: false,
            });
        }
        Ok(())
    }

    /// What there is on disk, but for pieces too short to compare.
    fn stretches(&self) -> Vec<Stretch> {
        let all: Vec<Stretch> = {
            let core = lock(&self.shared.core);
            let joined = core.rec.assembly.as_ref();
            let segs = core.table.segs().iter().enumerate();
            segs.map(|(i, s)| {
                let (path, base) = match joined {
                    Some(a) if i < a.done_segs => (a.part.clone(), s.start),
                    _ => (seg_path(&self.shared.folder, s.id), 0),
                };
                Stretch {
                    start: s.start,
                    len: s.done(),
                    path,
                    base,
                }
            })
            .collect()
        };
        all.into_iter()
            .filter_map(|mut s| {
                // Bytes are counted just before they are written.
                let there = std::fs::metadata(&s.path).ok()?.len();
                s.len = s.len.min(there.checked_sub(s.base)?);
                (s.len >= OVERLAP).then_some(s)
            })
            .collect()
    }

    /// First response of a new file: note what it is. `Ok(false)` if it is empty.
    fn begin(&self, h: &Head, size: Option<u64>, resumable: bool) -> Result<bool, End> {
        if let Some(size) = size {
            let (dir, own) = {
                let c = lock(&self.shared.core);
                (c.rec.dir.clone(), c.rec.max_connections)
            };
            let most = own.unwrap_or(self.env.settings().max_connections).max(1);
            // While the pieces are joined, one of them is there twice; the first is moved.
            let twice = match resumable && most > 1 {
                true => size / u64::from(most),
                false => 0,
            };
            if !crate::store::room_for(&self.shared.folder, size, &dir, size, twice) {
                return Err(fatal(EngineError::DiskFull));
            }
        }
        prune_segments(&self.shared.folder, &|_| false).map_err(|e| fatal(disk_err(&e)))?;
        {
            let mut core = lock(&self.shared.core);
            if !core.table.owns(self.seg, self.token) || self.cancelled() {
                return Err(End::Cancelled);
            }
            let mut t = Table::new(size);
            t.assign(self.token);
            core.table = t;
            core.rec.resumable = Some(resumable);
            core.rec.refreshed = false;
            core.unproven = false;
            remember(&mut core, h);
        }
        self.shared.save().map_err(fatal)?;
        Ok(size != Some(0))
    }

    /// Data from a replaced address has proved to be the same file: from now on this
    /// server's own marks tell whether it changes.
    fn settle(&self, h: &Head) {
        let mut core = lock(&self.shared.core);
        if core.rec.refreshed && !self.cancelled() {
            core.rec.refreshed = false;
            remember(&mut core, h);
            core.unsaved = true;
        }
    }

    fn receive(
        &self,
        mut body: Box<dyn Read + Send>,
        head: &Head,
        overlap: u64,
        vouched: bool,
    ) -> End {
        let seg = if self.fresh { 0 } else { self.seg };
        let path = seg_path(&self.shared.folder, seg);
        let mismatch = End::Mismatch { seg, vouched };
        let have = {
            let mut core = lock(&self.shared.core);
            if !core.table.owns(seg, self.token) || self.cancelled() {
                return End::Cancelled;
            }
            if !self.fresh {
                core.rec.resumable = Some(true);
            }
            let have = core.table.get(seg).map_or(0, |s| s.done());
            if let Some(c) = core.conn(self.token) {
                c.file_open = true;
                c.state = if overlap > 0 {
                    ConnState::Verifying
                } else {
                    ConnState::Receiving
                };
            }
            have
        };
        let opened = OpenOptions::new()
            .read(true)
            .write(true)
            .create(have == 0)
            .truncate(have == 0)
            .open(&path);
        let mut file = match opened {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return mismatch,
            Err(e) => return fatal(disk_err(&e)),
        };
        if overlap > 0 {
            let mut theirs = vec![0u8; overlap as usize];
            if let Err(e) = body.read_exact(&mut theirs) {
                return transient(http::body_error(e), false);
            }
            let mut ours = vec![0u8; overlap as usize];
            let same = file
                .seek(SeekFrom::Start(have - overlap))
                .and_then(|_| file.read_exact(&mut ours));
            // A file shorter than recorded was tampered with: same cure as a mismatch.
            if same.is_err() || ours != theirs {
                return mismatch;
            }
            self.settle(head);
            self.set_state(ConnState::Receiving);
        }
        if let Err(e) = file
            .set_len(have)
            .and_then(|_| file.seek(SeekFrom::Start(have)))
        {
            return fatal(disk_err(&e));
        }
        let mut written = have;
        let end = self.copy(&mut *body, &mut file, seg, &mut written);
        if written > have {
            self.sync(&file, seg, written);
        }
        end
    }

    fn sync(&self, file: &File, seg: u32, len: u64) {
        if crate::winfs::sync(file).is_ok() {
            let mut core = lock(&self.shared.core);
            core.table.set_synced(seg, self.token, len);
            core.unsaved = true;
        }
    }

    fn copy(&self, body: &mut dyn Read, file: &mut File, seg: u32, written: &mut u64) -> End {
        let first = *written;
        let limiters = [&self.env.global, &self.shared.limiter];
        let mut buf = vec![0u8; 64 * 1024];
        let mut synced_at = Instant::now();
        let mut pause = SYNC_EVERY;
        loop {
            let Some(want) = acquire(&limiters, buf.len() as u64, &|| self.cancelled()) else {
                return End::Cancelled;
            };
            let got = loop {
                match body.read(&mut buf[..want as usize]) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    r => break r,
                }
            };
            let n = *got.as_ref().unwrap_or(&0) as u64;
            limiters.iter().for_each(|l| l.refund(want - n));
            if self.cancelled() {
                return End::Cancelled;
            }
            let progressed = *written > first;
            match got {
                Err(e) => return transient(http::body_error(e), progressed),
                Ok(0) => {
                    // A clean end is only believable when the length was unknown.
                    let mut core = lock(&self.shared.core);
                    return match core.table.finish_open(seg, self.token) {
                        Some(_) => End::Done,
                        None if progressed && core.piece.is_some() => End::More,
                        None => transient(EngineError::Disconnected, progressed),
                    };
                }
                Ok(_) => {}
            }
            let claimed = {
                let mut core = lock(&self.shared.core);
                let Some(k) = core.table.claim(seg, self.token, n) else {
                    return End::Cancelled;
                };
                core.received += k;
                *core.by_number.entry(self.number).or_insert(0) += k;
                k
            };
            if let Err(e) = file.write_all(&buf[..claimed as usize]) {
                lock(&self.shared.core)
                    .table
                    .unclaim(seg, self.token, claimed);
                let _ = file.set_len(*written);
                return fatal(disk_err(&e));
            }
            *written += claimed;
            let finished = lock(&self.shared.core)
                .table
                .get(seg)
                .is_none_or(|s| s.finished());
            if finished {
                return End::Done;
            }
            if synced_at.elapsed() >= pause {
                let begun = Instant::now();
                self.sync(file, seg, *written);
                synced_at = Instant::now();
                pause = ((synced_at - begun) * SYNC_SHARE).clamp(SYNC_EVERY, SYNC_MOST);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked() -> Asked {
        Asked {
            fresh: false,
            range: Some((100, Some(999))),
            size: Some(1000),
            etag: Some("\"a\"".into()),
            last_modified: Some("Tue, 22 Dec 2026 10:00:00 GMT".into()),
        }
    }
    fn head(status: u16, range: &str) -> Head {
        Head {
            status,
            range: crate::headers::parse_content_range(range),
            ..Head::default()
        }
    }

    #[test]
    fn partial_responses() {
        let j = |r: &str| judge(&asked(), &head(206, r));
        assert_eq!(j("bytes 100-999/1000"), Verdict::Continue);
        assert_eq!(j("bytes 100-500/1000"), Verdict::Continue);
        for bad in [
            "bytes 99-999/1000",
            "bytes 101-999/1000",
            "bytes 100-999/*",
            "junk",
        ] {
            assert!(matches!(j(bad), Verdict::Bad(_)), "{bad}");
        }
        assert!(matches!(
            j("bytes 100-999/2000"),
            Verdict::Changed {
                new_size: Some(2000),
                ..
            }
        ));
        let mut h = head(206, "bytes 100-999/1000");
        h.multipart = true;
        assert!(matches!(judge(&asked(), &h), Verdict::Bad(_)));
        let mut a = asked();
        a.range = Some((100, Some(500)));
        assert!(matches!(
            judge(&a, &head(206, "bytes 100-999/1000")),
            Verdict::Bad(_)
        ));
    }

    #[test]
    fn changed_or_ignored() {
        let mut h = Head {
            status: 200,
            length: Some(1000),
            etag: Some("W/\"a\"".into()),
            last_modified: Some("Tue, 22 Dec 2026 11:00:00 GMT".into()),
            ..Head::default()
        };
        assert_eq!(judge(&asked(), &h), Verdict::RangeIgnored);
        h.etag = None;
        assert_eq!(
            judge(&asked(), &h),
            Verdict::Changed {
                new_size: Some(1000),
                etag: false,
                modified: true
            }
        );
        h.last_modified = None;
        assert_eq!(judge(&asked(), &h), Verdict::RangeIgnored);
        h.etag = Some("\"b\"".into());
        assert!(matches!(
            judge(&asked(), &h),
            Verdict::Changed { etag: true, .. }
        ));
        // A 206 that ignored If-Range is caught as well.
        let mut h = head(206, "bytes 100-999/1000");
        h.etag = Some("\"b\"".into());
        assert!(matches!(
            judge(&asked(), &h),
            Verdict::Changed { etag: true, .. }
        ));
        assert!(matches!(
            judge(&asked(), &head(416, "bytes */50")),
            Verdict::Changed {
                new_size: Some(50),
                ..
            }
        ));
        assert!(matches!(judge(&asked(), &head(416, "")), Verdict::Bad(_)));
    }

    #[test]
    fn places_to_compare() {
        assert!(spread(&[]).is_empty());
        assert_eq!(spread(&[100]), [(0, 0, 100)]);
        // Everywhere, whatever the segments look like, and never more than that.
        let many: Vec<u64> = (0..200).map(|n| 64 + n * 977 % 90_000).collect();
        for lens in [vec![50 << 30], vec![70, 9 << 20, 5000, 64], many] {
            let places = spread(&lens);
            assert_eq!(places.len() as u64, PLACES);
            let from = |i: usize| lens[..i].iter().sum::<u64>();
            let mut at: Vec<_> = places
                .iter()
                .map(|(i, off, len)| {
                    assert!(*len <= WIDE && off + len <= lens[*i]);
                    (from(*i) + off, from(*i) + off + len)
                })
                .collect();
            let total = from(lens.len());
            assert_eq!(at[0].1, total, "the end comes first");
            at.sort();
            assert_eq!(at[0].0, 0);
            let widest = at.windows(2).map(|w| w[1].0.saturating_sub(w[0].1)).max();
            assert!(widest.unwrap() <= total / (PLACES - 1) + 1);
        }
    }

    #[test]
    fn who_vouches_for_the_file() {
        let h = |etag: &str, date: &str| Head {
            etag: Some(etag.to_string()).filter(|s| !s.is_empty()),
            last_modified: Some(date.to_string()).filter(|s| !s.is_empty()),
            ..Head::default()
        };
        let same = "Tue, 22 Dec 2026 10:00:00 GMT";
        let mut a = asked();
        assert!(vouched(&a, &h("\"a\"", "")));
        // Gone, weak or different.
        for x in [h("", same), h("W/\"a\"", same), h("\"b\"", same), h("", "")] {
            assert!(!vouched(&a, &x), "{x:?}");
        }
        a.etag = Some("W/\"a\"".into());
        assert!(vouched(&a, &h("W/\"a\"", same)));
        assert!(!vouched(&a, &h("W/\"a\"", "")));
        a.etag = None;
        a.last_modified = None;
        assert!(!vouched(&a, &h("\"a\"", same)));
        let mut x = head(200, "");
        x.encoded = true;
        assert_eq!(judge(&a, &x), Verdict::Encoded);
    }

    #[test]
    fn fresh_responses() {
        let a = Asked {
            fresh: true,
            range: Some((0, None)),
            ..Asked::default()
        };
        let begin = |size, resumable| Verdict::Begin { size, resumable };
        assert_eq!(judge(&a, &head(206, "bytes 0-9/10")), begin(Some(10), true));
        assert_eq!(judge(&a, &head(206, "bytes 0-9/*")), Verdict::WithoutRange);
        assert!(matches!(
            judge(&a, &head(206, "bytes 5-9/10")),
            Verdict::Bad(_)
        ));
        assert_eq!(judge(&a, &head(200, "")), begin(None, false));
        assert_eq!(judge(&a, &head(416, "bytes */0")), begin(Some(0), true));
        assert_eq!(judge(&a, &head(416, "")), Verdict::WithoutRange);
        for s in [204, 304, 404, 500] {
            assert_eq!(judge(&a, &head(s, "")), Verdict::Status);
        }
        let mut h = head(401, "");
        assert_eq!(judge(&a, &h), Verdict::Status);
        h.challenge = Some(Some("r".into()));
        assert_eq!(judge(&a, &h), Verdict::Auth(Some("r".into())));
    }
}
