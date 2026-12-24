//! Records a broadcast (HLS) from now on. yt-dlp leaves that to ffmpeg, which it does not get
//! from us, so it only tells the address of the playlist, and the pieces are fetched here.
//!
//! They are appended to one file, whole ones only, so that it can be played wherever it ends.
//! One rule keeps it safe: once that file exists, a new run never records again; it finishes
//! what is there. So neither a crash nor a second start can write over a recording.
use super::{sync, End, Run, SAVE_EVERY, TICK};
use crate::filename::split_ext;
use crate::formats::Direct;
use crate::http::{self, Browser, HttpError, Request};
use crate::join::{container, Container};
use crate::limiter::acquire;
use crate::store::{self, Identity, Ready};
use crate::util::{disk_err, lock};
use crate::ytdlp::{self, Fault, Tools, Work};
use dm_api::*;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ureq::Agent;
use url::Url;

const MAX_LIST: u64 = 4 << 20;
/// Of one piece, which is some seconds long and kept in memory until it is whole.
const MAX_PIECE: u64 = 128 << 20;
/// Players begin that many pieces before the end too.
const BACK: usize = 3;
/// How often one piece is asked for before it is left out.
const TRIES: u32 = 3;
/// Kept free, so that the state can still be saved and the recording be finished.
const RESERVE: u64 = 100 << 20;

#[derive(Clone, Debug, PartialEq)]
struct Piece {
    no: u64,
    url: Url,
    /// The film header that goes before it, for pieces of MP4.
    head: Option<Url>,
}

#[derive(Debug, PartialEq)]
struct Playlist {
    pieces: Vec<Piece>,
    /// Longest piece.
    target: Duration,
    ended: bool,
}

/// `NAME=value,NAME="value"`
fn attribute<'a>(mut s: &'a str, name: &str) -> Option<&'a str> {
    loop {
        let (k, rest) = s.split_once('=')?;
        let (v, rest) = match rest.strip_prefix('"') {
            Some(r) => r.split_once('"')?,
            None => rest.split_at(rest.find(',').unwrap_or(rest.len())),
        };
        if k.trim() == name {
            return Some(v.trim());
        }
        s = rest.trim_start_matches([',', ' ']);
    }
}

fn read(text: &str, base: &Url) -> Result<Playlist, VideoError> {
    let odd = || VideoError::Failed("this kind of broadcast cannot be recorded".into());
    let address = |s: &str| {
        let u = base.join(s).map_err(|_| odd())?;
        Ok(http::web_url(u.as_str()).map_err(|_| odd())?.0)
    };
    if !text.trim_start_matches('\u{feff}').starts_with("#EXTM3U") {
        return Err(odd());
    }
    let mut p = Playlist {
        pieces: vec![],
        target: Duration::from_secs(5),
        ended: false,
    };
    let (mut no, mut head, mut missing) = (0u64, None, false);
    for l in text.lines().map(str::trim) {
        let (tag, value) = l.split_once(':').unwrap_or((l, ""));
        match tag {
            "#EXT-X-MEDIA-SEQUENCE" => no = value.trim().parse().map_err(|_| odd())?,
            "#EXT-X-TARGETDURATION" => {
                let secs: f64 = value.trim().parse().map_err(|_| odd())?;
                p.target = Duration::from_secs_f64(secs.clamp(0.5, 60.0));
            }
            "#EXT-X-ENDLIST" => p.ended = true,
            "#EXT-X-GAP" => missing = true,
            // Encrypted. What belongs to a DRM is never touched; plain AES we do not know.
            "#EXT-X-KEY" => match attribute(value, "METHOD") {
                Some("NONE") => {}
                Some("AES-128")
                    if attribute(value, "KEYFORMAT").is_none_or(|k| k == "identity") =>
                {
                    return Err(odd());
                }
                _ => return Err(VideoError::Protected),
            },
            "#EXT-X-MAP" if attribute(value, "BYTERANGE").is_none() => {
                head = Some(address(attribute(value, "URI").ok_or_else(odd)?)?);
            }
            "#EXT-X-MAP" | "#EXT-X-BYTERANGE" | "#EXT-X-STREAM-INF" | "#EXT-X-I-FRAMES-ONLY" => {
                return Err(odd());
            }
            _ if l.is_empty() || l.starts_with('#') => {}
            _ => {
                if !std::mem::take(&mut missing) {
                    p.pieces.push(Piece {
                        no,
                        url: address(l)?,
                        head: head.clone(),
                    });
                }
                no = no.checked_add(1).ok_or_else(odd)?;
            }
        }
    }
    Ok(p)
}

/// Why nothing more comes at the moment.
enum Cut {
    /// By the user, or EyeDM ends.
    Stopped,
    /// The address is not good any more.
    Refused(EngineError),
    /// Worth another try.
    Fault(EngineError),
    /// No use trying again.
    Final(EngineError),
}

struct Tape {
    agent: Agent,
    cancel: Arc<AtomicBool>,
    from: Direct,
    browser: Browser,
    list: Url,
    file: Option<File>,
    len: u64,
    received: u64,
    /// The number of the next piece.
    next: Option<u64>,
    /// The header that the pieces need, and where it was.
    head: Option<Url>,
    header: Vec<u8>,
    /// Vain tries for the next piece.
    tries: u32,
    target: Duration,
}

impl Tape {
    fn turn_to(&mut self, d: Direct) -> Result<(), EngineError> {
        self.list = http::web_url(&d.url)?.0;
        self.browser = Browser::new(&[], d.user_agent.as_deref());
        self.from = d;
        Ok(())
    }

    /// Whole or not at all.
    fn append(&mut self, dir: &Path, piece: &[u8]) -> Result<(), EngineError> {
        let io = |e: std::io::Error| disk_err(&e);
        let head = match self.file {
            Some(_) => 0,
            None => self.header.len(),
        };
        let more = (head + piece.len()) as u64;
        if crate::winfs::free_space(dir).is_some_and(|f| f < RESERVE + more) {
            return Err(EngineError::DiskFull);
        }
        if let Some(f) = &mut self.file {
            if let Err(e) = f.write_all(piece) {
                let _ = f.set_len(self.len);
                return Err(io(e));
            }
        } else {
            // It gets its name when it is known to be a film and safe on the disk.
            let first = dir.join("first.tmp");
            let mut f = File::create(&first).map_err(io)?;
            f.write_all(&self.header)
                .and_then(|_| f.write_all(piece))
                .map_err(io)?;
            drop(f);
            sync(&first).map_err(io)?;
            let name = match container(&first).map_err(io)? {
                Some(Container::Ts) => NAMES[0],
                Some(Container::Mp4) => NAMES[1],
                _ => {
                    let text = "the site sent something that is not a video";
                    return Err(EngineError::Video(VideoError::Failed(text.into())));
                }
            };
            crate::winfs::move_no_replace(&first, &dir.join(name)).map_err(io)?;
            // Not for appending: Windows would then not let us cut off a torn piece.
            let f = OpenOptions::new().write(true).open(dir.join(name));
            let mut f = f.map_err(io)?;
            f.seek(SeekFrom::End(0)).map_err(io)?;
            self.file = Some(f);
        }
        self.len += more;
        Ok(())
    }
}

/// Such a file is there only if something has been recorded.
const NAMES: [&str; 2] = ["v.flive.ts", "v.flive.mp4"];

pub fn recorded(dir: &Path) -> Option<Ready> {
    NAMES.iter().find_map(|n| {
        // Through a handle, because the folder's own entry lags behind.
        let m = File::open(dir.join(n)).and_then(|f| f.metadata()).ok()?;
        (m.len() > 0).then(|| Ready {
            name: n.to_string(),
            len: m.len(),
        })
    })
}

impl Run<'_> {
    /// The whole recording, unless there is one already. `Ok` when it is over, for whatever
    /// reason, and what there is of it is on record.
    pub(super) fn record(&mut self, page: &VideoPage) -> Result<(), End> {
        if recorded(&self.work).is_none() {
            self.tape(page)?;
        }
        let r = recorded(&self.work).ok_or(EngineError::DataMismatch)?;
        self.status(Status::Assembling);
        sync(&self.work.join(&r.name)).map_err(|e| disk_err(&e))?;
        self.count(r.len);
        if let Some(v) = lock(&self.s.core).rec.video.as_mut() {
            v.parts = Some(vec![r]);
        }
        self.s.save()?;
        Ok(())
    }

    fn count(&self, len: u64) {
        let mut c = lock(&self.s.core);
        c.rec.resumable = Some(false);
        if let Some(v) = c.rec.video.as_mut() {
            v.bytes = len;
        }
    }

    /// Where the playlist is.
    fn playlist(&mut self, page: &VideoPage) -> Result<Direct, End> {
        let failed = |t: &str| Fault::from(VideoError::Failed(t.into()));
        if self.env.direct(page, &self.choice).is_none() {
            let t = Tools::find(&self.env.video)?;
            // A folder of its own: the recording may be open, and yt-dlp wants to be alone.
            let dir = self.work.join("ask");
            let source = self.choice.source;
            let v = ytdlp::describe(self.env, &t, page, source, &Work(&dir), self.cancel());
            let _ = store::remove_dir(&dir);
            if self.halted() {
                return Err(End::Stopped);
            }
            if !v?.live {
                return Err(failed("the broadcast is over").into());
            }
        }
        let d = self.env.direct(page, &self.choice);
        let d = d.and_then(|v| v.into_iter().next()).ok_or(Fault {
            gone: true,
            ..failed("this quality is no longer offered")
        })?;
        if let Some(id) = d.id {
            let new = Identity { id, secs: None };
            let mut c = lock(&self.s.core);
            let old = c.rec.video.as_mut().map(|v| *v.identity.get_or_insert(new));
            if old.is_some_and(|old| old.id != id) {
                return Err(failed("the page shows another broadcast now").into());
            }
        }
        Ok(d)
    }

    /// `Ok` once it is over and something has been recorded.
    fn tape(&mut self, page: &VideoPage) -> Result<(), End> {
        let Some(over) = self.over.clone() else {
            return Err(EngineError::InvalidState.into());
        };
        fs::create_dir_all(&self.work).map_err(|e| disk_err(&e))?;
        let from = self.playlist(page)?;
        let timeout = self.env.read_timeout();
        let mut t = Tape {
            agent: http::make_agent(self.env.proxy().as_ref(), timeout, over.clone())?,
            cancel: over,
            list: http::web_url(&from.url)?.0,
            browser: Browser::new(&[], from.user_agent.as_deref()),
            from,
            file: None,
            len: 0,
            received: 0,
            next: None,
            head: None,
            header: vec![],
            tries: 0,
            target: Duration::ZERO,
        };
        let mut failures = 0;
        // How much there was when yt-dlp was last asked again, and when the last piece came.
        let (mut asked, mut news) = (None, Instant::now());
        loop {
            let before = t.len;
            let r = self.turn(&mut t);
            if t.len > before {
                (failures, news) = (0, Instant::now());
            }
            let mut cut = match r {
                Ok(true) if t.len > 0 => return Ok(()),
                Ok(true) => {
                    let text = "the broadcast is over".into();
                    return Err(VideoError::Failed(text).into());
                }
                Ok(false) if news.elapsed() > (timeout + t.target) * 3 => {
                    Cut::Refused(EngineError::Timeout)
                }
                Ok(false) => {
                    // Often enough to miss nothing, and not more often than players do.
                    let wait = t.target / 2;
                    self.nap(wait.clamp(TICK * 10, Duration::from_secs(5)), t.received);
                    continue;
                }
                Err(c) => c,
            };
            if let Cut::Refused(e) = cut {
                // The address has expired, or it is over: yt-dlp knows. Again only if that helped.
                if asked == Some(t.len) {
                    cut = Cut::Final(e);
                } else {
                    asked = Some(t.len);
                    self.env.forget_direct(page, self.choice.source);
                    cut = match self.playlist(page) {
                        Ok(d) => {
                            t.turn_to(d)?;
                            news = Instant::now();
                            continue;
                        }
                        Err(End::Fault(f)) if f.again && t.len > 0 => {
                            asked = None;
                            Cut::Fault(f.error)
                        }
                        Err(End::Fault(f)) if t.len > 0 => Cut::Final(f.error),
                        Err(e) if t.len == 0 => return Err(e),
                        Err(_) => Cut::Stopped,
                    };
                }
            }
            match cut {
                // Also if EyeDM ends: the next start finishes it.
                Cut::Stopped if t.len == 0 || self.stopped() => return Err(End::Stopped),
                Cut::Stopped => return Ok(()),
                Cut::Final(e) | Cut::Fault(e) if t.len == 0 => {
                    return Err(match e {
                        EngineError::Video(_) | EngineError::DiskFull => e.into(),
                        // As for any other download: again after a while.
                        error => End::Fault(Fault {
                            error,
                            again: true,
                            gone: false,
                        }),
                    });
                }
                Cut::Final(_) => return Ok(()),
                Cut::Fault(_) | Cut::Refused(_) => {
                    failures += 1;
                    let settings = self.env.settings();
                    if failures > settings.max_retries {
                        return Ok(());
                    }
                    self.pause(Duration::from_secs(settings.retry_delay_secs as u64));
                }
            }
        }
    }

    fn nap(&mut self, wait: Duration, received: u64) {
        let t0 = Instant::now();
        while t0.elapsed() < wait && !self.halted() {
            std::thread::sleep(TICK);
            self.meter(Instant::now(), received);
        }
    }

    /// Reads the playlist once and fetches what is new. `true` at the end of the broadcast.
    fn turn(&mut self, t: &mut Tape) -> Result<bool, Cut> {
        let (text, base) = self.load(t, &t.list.clone(), MAX_LIST)?;
        let bad = |e: VideoError| Cut::Final(EngineError::Video(e));
        let list = read(&String::from_utf8_lossy(&text), &base).map_err(bad)?;
        t.target = list.target;
        let first = list.pieces.len().saturating_sub(BACK);
        if let (Some(p), Some(last)) = (list.pieces.get(first), list.pieces.last()) {
            let next = t.next.get_or_insert(p.no);
            // Counted anew, as after a restart on their side. A little behind is only an old copy.
            if last.no.saturating_add(list.pieces.len() as u64) < *next {
                *next = p.no;
            }
        }
        for p in list.pieces {
            if t.next.is_some_and(|n| p.no < n) {
                continue;
            }
            let mut got = Ok(vec![]);
            if let Some(u) = p.head.as_ref().filter(|u| t.head.as_ref() != Some(*u)) {
                got = self.load(t, u, MAX_PIECE).map(|(b, _)| b);
            }
            // At a new address it is usually the same header.
            let other = match &got {
                Ok(_) if p.head == t.head => None,
                Ok(b) => Some(b.clone()),
                Err(_) => None,
            };
            if let Some(b) = other {
                if t.len > 0 && b != t.header {
                    // It would not fit behind what is there.
                    return Err(bad(VideoError::Failed("the broadcast has changed".into())));
                }
                (t.header, t.head) = (b, p.head.clone());
            }
            if got.is_ok() {
                got = self.load(t, &p.url, MAX_PIECE).map(|(b, _)| b);
            }
            let piece = match got {
                Ok(b) => b,
                Err(Cut::Refused(e) | Cut::Fault(e)) => {
                    t.tries += 1;
                    if t.tries < TRIES {
                        return Ok(false);
                    }
                    // Better a gap than to miss all that follows.
                    (t.tries, t.next) = (0, Some(p.no + 1));
                    if t.len == 0 {
                        return Err(Cut::Fault(e));
                    }
                    continue;
                }
                Err(e) => return Err(e),
            };
            (t.tries, t.next) = (0, Some(p.no + 1));
            if piece.is_empty() {
                continue;
            }
            t.append(&self.work, &piece).map_err(Cut::Final)?;
            self.count(t.len);
            self.status(Status::Downloading);
            if self.saved_at.elapsed() >= SAVE_EVERY {
                self.saved_at = Instant::now();
                // If it cannot be written now, the end will tell.
                let _ = t.file.as_ref().map(crate::winfs::sync);
                let _ = self.s.save();
            }
        }
        Ok(list.ended)
    }

    fn load(&mut self, t: &mut Tape, url: &Url, max: u64) -> Result<(Vec<u8>, Url), Cut> {
        let stopped = |r: &Self, c: Cut| if r.halted() { Cut::Stopped } else { c };
        let r = http::send(
            &t.agent,
            &Request {
                url,
                referer: t.from.referer.as_deref(),
                browser: &t.browser,
                range: None,
                if_range: None,
                own: None,
                saved: &|_| None,
                logins: &self.env.logins,
                cancel: &t.cancel,
            },
        );
        let r = r.map_err(|e| {
            let e = match e {
                HttpError::Transient(e) | HttpError::Fatal(e) => e,
                HttpError::ProxyAuth => EngineError::AuthRequired,
            };
            stopped(self, Cut::Fault(e))
        })?;
        match r.head.status {
            200 if !r.head.encoded => {}
            200 => return Err(Cut::Fault(EngineError::Protocol("compressed".into()))),
            status @ (403 | 404 | 410) => return Err(Cut::Refused(EngineError::Http { status })),
            status => return Err(Cut::Fault(EngineError::Http { status })),
        }
        let (env, own) = (self.env.clone(), self.s.limiter.clone());
        let limiters = [&env.global, &*own];
        let (mut body, mut out, mut buf) = (r.body, vec![], vec![0u8; 64 * 1024]);
        loop {
            let Some(want) = acquire(&limiters, buf.len() as u64, &|| self.halted()) else {
                return Err(Cut::Stopped);
            };
            let n = body.read(&mut buf[..want as usize]);
            let got = n.as_ref().map_or(0, |n| *n);
            limiters.iter().for_each(|l| l.refund(want - got as u64));
            if let Err(e) = n {
                return Err(stopped(self, Cut::Fault(http::body_error(e))));
            }
            if got == 0 {
                break;
            }
            out.extend_from_slice(&buf[..got]);
            t.received += got as u64;
            self.meter(Instant::now(), t.received);
            if out.len() as u64 > max {
                return Err(Cut::Fault(EngineError::Protocol("too long".into())));
            }
        }
        if r.head.length.is_some_and(|l| l != out.len() as u64) {
            return Err(Cut::Fault(EngineError::Disconnected));
        }
        Ok((out, r.url))
    }

    /// The user has ended it, or everything stops.
    pub(super) fn halted(&self) -> bool {
        self.stopped()
            || self
                .over
                .as_ref()
                .is_some_and(|o| o.load(Ordering::Acquire))
    }

    /// The name goes with what it has become: a TV stream if ffmpeg could not repack it.
    pub(super) fn named_after(&self, r: &Ready) {
        self.new_ext(
            &self.choice.ext,
            split_ext(&r.name).1.trim_start_matches('.'),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(text: &str) -> Result<Playlist, VideoError> {
        let base = http::web_url("https://a.example/live/x.m3u8?t=1")
            .unwrap()
            .0;
        read(text, &base)
    }

    #[test]
    fn playlists() {
        let p = list(
            "#EXTM3U\r\n#EXT-X-TARGETDURATION:4\r\n#EXT-X-MEDIA-SEQUENCE:7\r\n#EXTINF:4,\r\na.ts\r\n\
             #EXT-X-GAP\n#EXTINF:4,\nb.ts\n#EXT-X-KEY:METHOD=NONE\n\
             #EXT-X-MAP:X=\"a,URI=b\",URI=\"/h.mp4\"\nhttp://b.example/c?d:e\n",
        )
        .unwrap();
        let all: Vec<_> = p.pieces.iter().map(|p| (p.no, p.url.as_str())).collect();
        assert_eq!(
            all,
            [
                (7, "https://a.example/live/a.ts"),
                (9, "http://b.example/c?d:e")
            ]
        );
        assert_eq!(p.pieces[0].head, None);
        let head = p.pieces[1].head.as_ref().map(Url::as_str);
        assert_eq!(head, Some("https://a.example/h.mp4"));
        assert_eq!((p.target, p.ended), (Duration::from_secs(4), false));
        assert!(list("#EXTM3U\na.ts\n#EXT-X-ENDLIST").unwrap().ended);
    }

    #[test]
    fn refused_playlists() {
        for no in [
            "",
            "<html>",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\na.m3u8",
            "#EXTM3U\n#EXT-X-BYTERANGE:5@0\na.ts",
            "#EXTM3U\n#EXT-X-MAP:URI=\"a\",BYTERANGE=\"5@0\"\na.m4s",
            "#EXTM3U\nfile:///etc/passwd",
            "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:18446744073709551615\na.ts",
            "#EXTM3U\n#EXT-X-TARGETDURATION:x\na.ts",
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\na.ts",
        ] {
            assert!(matches!(list(no), Err(VideoError::Failed(_))), "{no}");
        }
        for drm in [
            "METHOD=SAMPLE-AES,URI=\"skd://x\"",
            "METHOD=AES-128,URI=\"k\",KEYFORMAT=\"com.apple.streamingkeydelivery\"",
            "URI=\"k\"",
        ] {
            let r = list(&format!("#EXTM3U\n#EXT-X-KEY:{drm}\na.ts"));
            assert_eq!(r, Err(VideoError::Protected), "{drm}");
        }
    }
}
