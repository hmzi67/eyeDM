//! Turns yt-dlp's description of a video into the few choices the user sees.
//! Everything in here comes from the site, so nothing is taken over unchecked.
use dm_api::{VideoError, VideoListEntry, VideoQuality};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MAX_FORMATS: usize = 5000;
const MAX_ID: usize = 80;
/// Videos of one playlist. More would only make the window and the list of downloads unusable.
pub const MAX_LIST: usize = 500;
/// See docs/VIDEO.md.
pub const MAX_STREAMS: usize = 5;
const VIDEO_EXT: [&str; 9] = [
    "mp4", "webm", "mkv", "mov", "m4v", "flv", "3gp", "avi", "ts",
];
const SOUND_EXT: [&str; 8] = ["m4a", "mp3", "webm", "opus", "ogg", "aac", "flac", "wav"];
/// What people call "1080p" and so on.
const NAMES: [u32; 11] = [144, 240, 270, 360, 480, 540, 576, 720, 1080, 1440, 2160];

pub fn known_ext(e: &str) -> bool {
    VIDEO_EXT.contains(&e) || SOUND_EXT.contains(&e)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Height, and frames per second if more than usual (else 0).
    Quality(u32, u32),
    /// The site does not say.
    Plain,
    Sound,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    /// 0 = the page, else the number of the stream.
    pub source: usize,
    pub kind: Kind,
    pub ext: String,
    /// One, or picture and sound.
    pub formats: Vec<String>,
}

/// yt-dlp replaces `,/+[]()` and spaces in these itself.
fn good_id(s: &str) -> bool {
    let ok = |b: u8| b.is_ascii_alphanumeric() || b"._-=:~".contains(&b);
    !s.is_empty() && s.len() <= MAX_ID && s.bytes().all(ok)
}

impl Choice {
    pub fn key(&self) -> String {
        let kind = match self.kind {
            Kind::Quality(h, fps) => format!("{h}@{fps}"),
            Kind::Plain => "video".into(),
            Kind::Sound => "sound".into(),
        };
        let ids = self.formats.join("+");
        format!("1|{}|{kind}|{}|{ids}", self.source, self.ext)
    }

    /// Reads a key that went through the interface or a file.
    pub fn parse(key: &str) -> Option<Choice> {
        let p: Vec<&str> = key.split('|').collect();
        let [version, source, kind, ext, ids] = p[..] else {
            return None;
        };
        let kind = match kind {
            "video" => Kind::Plain,
            "sound" => Kind::Sound,
            k => {
                let (h, fps) = k.split_once('@')?;
                Kind::Quality(h.parse().ok()?, fps.parse().ok()?)
            }
        };
        let formats: Vec<String> = ids.split('+').map(Into::into).collect();
        let c = Choice {
            source: source.parse().ok()?,
            kind,
            ext: ext.into(),
            formats,
        };
        let most = if kind == Kind::Sound { 1 } else { 2 };
        let ok = version == "1"
            && c.source <= MAX_STREAMS
            && known_ext(ext)
            && c.formats.len() <= most
            && c.formats.iter().all(|f| good_id(f));
        // Only the one spelling, so that nothing slips through in another.
        (ok && c.key() == key).then_some(c)
    }

    pub fn label(&self) -> String {
        let ext = self.ext.to_uppercase();
        match self.kind {
            Kind::Quality(h, 0) => format!("{h}p {ext}"),
            Kind::Quality(h, fps) => format!("{h}p{fps} {ext}"),
            Kind::Plain => format!("Video {ext}"),
            Kind::Sound => format!("Sound only {ext}"),
        }
    }

    pub fn joins(&self) -> bool {
        self.formats.len() > 1
    }

    /// For `--format`. A bare id could have a meaning of its own there ("mp4", "best").
    pub fn selector(&self) -> String {
        let one = |id: &String| format!("b*[format_id=\"{id}\"]");
        let v: Vec<String> = self.formats.iter().map(one).collect();
        // Not "+": that would mean joining to yt-dlp. It leaves out what it does not find.
        v.join(",")
    }

    fn height(&self) -> u32 {
        match self.kind {
            Kind::Quality(h, _) => h,
            _ => 0,
        }
    }

    /// The choice to go on with when the old formats are gone.
    pub fn same_quality<'a>(&self, all: &'a [Found]) -> Option<&'a Found> {
        all.iter().find(|f| match (self.kind, f.choice.kind) {
            (Kind::Quality(a, _), Kind::Quality(b, _)) => a == b,
            (a, b) => a == b,
        })
    }
}

/// Stands for a wish until the formats are known. An EyeDM from before there were wishes takes it
/// for a format that is gone, and looks for this height itself.
pub fn placeholder(q: VideoQuality) -> Choice {
    let (kind, ext) = match q {
        VideoQuality::UpTo(h) => (Kind::Quality(h, 0), "mp4"),
        VideoQuality::Best => (Kind::Quality(1080, 0), "mp4"),
        VideoQuality::SoundOnly => (Kind::Sound, "m4a"),
    };
    Choice {
        source: 0,
        kind,
        ext: ext.into(),
        formats: vec!["wish".into()],
    }
}

pub fn wish_label(q: VideoQuality) -> String {
    match q {
        VideoQuality::UpTo(h) => format!("Up to {h}p"),
        VideoQuality::Best => "Best quality".into(),
        VideoQuality::SoundOnly => "Sound only".into(),
    }
}

/// What comes closest to a wish. A page with nothing but sound has no better quality than that.
pub fn wished(q: VideoQuality, all: &[Found]) -> Option<&Found> {
    let mut pictures = all.iter().filter(|f| f.choice.kind != Kind::Sound);
    match q {
        VideoQuality::SoundOnly => return all.iter().find(|f| f.choice.kind == Kind::Sound),
        VideoQuality::Best => pictures.next(),
        VideoQuality::UpTo(h) => pictures
            .clone()
            .find(|f| f.choice.height() <= h)
            .or(pictures.next_back()),
    }
    .or(all.last())
}

#[derive(Clone, Debug)]
pub struct Found {
    pub choice: Choice,
    pub size: Option<u64>,
    pub estimate: bool,
}

#[derive(Debug)]
pub struct Video {
    pub title: Option<String>,
    pub duration: Option<u64>,
    /// Best first, sound last; never empty.
    pub found: Vec<Found>,
    /// Hash of the site's id.
    pub id: Option<u64>,
    /// By format: those that any download manager could fetch.
    pub direct: BTreeMap<String, Direct>,
    /// Being broadcast now. Then `direct` has the playlists.
    pub live: bool,
}

/// A plain file on a server. The address is as good as a login, so it is never written down.
#[derive(Clone, PartialEq)]
pub struct Direct {
    pub url: String,
    pub ext: String,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    /// The site slows down requests for more than this.
    pub piece: Option<u64>,
    /// `Video::id`
    pub id: Option<u64>,
}

impl std::fmt::Debug for Direct {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Direct({}, {:?})", self.ext, self.piece)
    }
}

/// What we read of the output of `-J`. Values of any type, so that an odd one does not
/// spoil the rest.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Info {
    id: Value,
    title: Value,
    duration: Value,
    is_live: Value,
    live_status: Value,
    formats: Option<Vec<Format>>,
    entries: Option<Vec<Option<Info>>>,
    #[serde(rename = "_type")]
    kind: Value,
    url: Value,
    webpage_url: Value,
    ie_key: Value,
    availability: Value,
}

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct Format {
    format_id: Value,
    ext: Value,
    vcodec: Value,
    acodec: Value,
    width: Value,
    height: Value,
    fps: Value,
    tbr: Value,
    abr: Value,
    filesize: Value,
    filesize_approx: Value,
    protocol: Value,
    has_drm: Value,
    language_preference: Value,
    audio_channels: Value,
    dynamic_range: Value,
    format_note: Value,
    url: Value,
    http_headers: Value,
    cookies: Value,
    downloader_options: Value,
}

fn number(v: &Value) -> Option<u64> {
    let n = v.as_f64()?;
    (n > 0.0 && n < 1e15).then_some(n.round() as u64)
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// A format that passed the checks.
struct Good {
    id: String,
    ext: String,
    video: bool,
    sound: bool,
    vcodec: String,
    acodec: String,
    kind: Kind,
    /// Frames per second as sent.
    fps: u64,
    sdr: bool,
    https: bool,
    /// Bits per second / 1000.
    rate: u64,
    size: Option<u64>,
    estimate: bool,
    language: i64,
    calm: bool,
    stereo: bool,
}

/// By the longer side, because films are cut at the top and bottom: 1920x804 is "1080p".
fn quality(w: Option<u64>, h: Option<u64>) -> Option<u32> {
    let h = h?;
    let w = w.unwrap_or(0);
    let (long, short) = (w.max(h), w.min(h));
    let v = match w {
        0 => h,
        _ => short.max((long * 9 + 8) / 16),
    };
    let v = u32::try_from(v).ok().filter(|v| *v <= 20_000)?;
    let near = NAMES.iter().find(|n| n.abs_diff(v) * 50 <= **n);
    Some(near.copied().unwrap_or(v))
}

fn check(f: &Format, duration: Option<u64>) -> Option<Good> {
    let id = f.format_id.as_str().filter(|s| good_id(s))?;
    let ext = f.ext.as_str().filter(|e| known_ext(e))?;
    let https = match text(&f.protocol) {
        "http" | "https" => true,
        "m3u8" | "m3u8_native" | "http_dash_segments" => false,
        _ => return None,
    };
    let (vcodec, acodec) = (text(&f.vcodec), text(&f.acodec));
    // Without any word on the picture, the kind of file must tell.
    let video = vcodec != "none" && (!vcodec.is_empty() || VIDEO_EXT.contains(&ext));
    let sound = acodec != "none";
    if !video && (!sound || vcodec.is_empty() && acodec.is_empty()) {
        return None;
    }
    let fps = number(&f.fps).unwrap_or(0);
    let kind = match quality(number(&f.width), number(&f.height)) {
        _ if !video => Kind::Sound,
        Some(q) => Kind::Quality(q, if fps > 40 { fps.min(999) as u32 } else { 0 }),
        None => Kind::Plain,
    };
    let rate = number(&f.tbr).or_else(|| number(&f.abr)).unwrap_or(0);
    let exact = number(&f.filesize);
    let guess = || match (number(&f.filesize_approx), duration) {
        (Some(n), _) => Some(n),
        (None, Some(d)) if rate > 0 => rate.checked_mul(125)?.checked_mul(d),
        _ => None,
    };
    let range = text(&f.dynamic_range);
    Some(Good {
        id: id.into(),
        ext: ext.into(),
        video,
        sound,
        vcodec: vcodec.to_lowercase(),
        acodec: acodec.to_lowercase(),
        kind,
        fps,
        sdr: range.is_empty() || range == "SDR",
        https,
        rate,
        size: exact.or_else(guess),
        estimate: exact.is_none(),
        language: f.language_preference.as_i64().unwrap_or(-1),
        calm: !text(&f.format_note).contains("DRC") && !id.ends_with("-drc"),
        stereo: number(&f.audio_channels).is_none_or(|n| n <= 2),
    })
}

impl Good {
    fn h264(&self) -> bool {
        self.vcodec.starts_with("avc") || self.vcodec.starts_with("h264")
    }
    fn aac(&self) -> bool {
        let mp4 = self.ext == "m4a" || self.ext == "mp4";
        mp4 && (self.acodec.is_empty() || self.acodec.starts_with("mp4a"))
    }
    /// The newer, the better the picture for its size. H.265 needs an extra on Windows.
    fn codec(&self) -> u8 {
        let is = |s: &str| self.vcodec.starts_with(s);
        match () {
            _ if is("av01") => 4,
            _ if is("vp9") || is("vp09") => 3,
            _ if self.h264() => 2,
            _ => 1,
        }
    }
}

/// The sound to go with a picture, or on its own.
fn best_sound(all: &[Good]) -> Option<&Good> {
    all.iter()
        .filter(|f| !f.video && f.sound)
        .max_by_key(|f| (f.aac(), f.language, f.calm, f.https, f.stereo, f.rate))
}

fn best_picture(all: &[Good], height: u32, sound: Option<&Good>) -> Option<Found> {
    let level = |k: Kind| match k {
        Kind::Quality(h, _) => h,
        _ => 0,
    };
    let of_this = all.iter().filter(|f| f.video && level(f.kind) == height);
    let made: Vec<(&Good, Option<&Good>, &str)> = of_this
        .filter_map(|f| {
            if f.sound {
                return Some((f, None, &*f.ext));
            }
            let s = sound?;
            let mp4 = s.aac() && f.ext == "mp4" && f.codec() != 3;
            Some((f, Some(s), if mp4 { "mp4" } else { "mkv" }))
        })
        .collect();
    let (f, s, ext) = made.into_iter().max_by_key(|(f, _, ext)| {
        let mp4 = *ext == "mp4";
        let small = height <= 1080;
        (
            small && f.h264() && mp4,
            f.https,
            small && mp4,
            f.sdr,
            f.fps,
            if small { 0 } else { f.codec() },
            f.rate,
        )
    })?;
    let mut formats = vec![f.id.clone()];
    formats.extend(s.map(|s| s.id.clone()));
    let size = match s {
        Some(s) => f.size.zip(s.size).map(|(a, b)| a.saturating_add(b)),
        None => f.size,
    };
    Some(Found {
        choice: Choice {
            source: 0,
            kind: f.kind,
            ext: ext.into(),
            formats,
        },
        size,
        estimate: size.is_some() && (f.estimate || s.is_some_and(|s| s.estimate)),
    })
}

/// `None` for anything that needs more than an address, a referer and a browser's name.
/// Of a broadcast that is the playlist.
fn direct(f: &Format, live: bool) -> Option<Direct> {
    let plain = match text(&f.protocol) {
        "http" | "https" => !live,
        "m3u8" | "m3u8_native" => live,
        _ => false,
    };
    let plain = plain
        && matches!(f.has_drm, Value::Null | Value::Bool(false))
        && (f.cookies.is_null() || f.cookies.as_str() == Some(""));
    let (url, login) = crate::http::parse_url(f.url.as_str().filter(|_| plain)?).ok()?;
    let mut d = Direct {
        url: url.into(),
        ext: f.ext.as_str().filter(|e| known_ext(e))?.into(),
        referer: None,
        user_agent: None,
        piece: number(&f.downloader_options["http_chunk_size"]).map(|n| n.max(1 << 20)),
        id: None,
    };
    for (k, v) in f.http_headers.as_object().into_iter().flatten() {
        let v = v.as_str()?;
        match &*k.to_ascii_lowercase() {
            "user-agent" => d.user_agent = Some(v.into()),
            "referer" => d.referer = Some(v.into()),
            "accept" | "accept-language" | "accept-encoding" | "sec-fetch-mode" => {}
            _ => return None,
        }
    }
    login.is_none().then_some(d)
}

fn choices(formats: &[Format], duration: Option<u64>, ffmpeg: bool) -> Vec<Found> {
    let all: Vec<Good> = formats
        .iter()
        .take(MAX_FORMATS)
        .filter(|f| matches!(f.has_drm, Value::Null | Value::Bool(false)))
        .filter_map(|f| check(f, duration))
        .collect();
    let sound = best_sound(&all);
    let mut heights: Vec<u32> = all
        .iter()
        .filter_map(|f| match f.kind {
            Kind::Quality(h, _) => Some(h),
            Kind::Plain => Some(0),
            Kind::Sound => None,
        })
        .collect();
    heights.sort_unstable_by(|a, b| b.cmp(a));
    heights.dedup();
    if heights.len() > 1 {
        // Of unknown height is of interest only if there is nothing else.
        heights.retain(|h| *h > 0);
    }
    let join = sound.filter(|_| ffmpeg);
    let mut out: Vec<Found> = heights
        .into_iter()
        .filter_map(|h| best_picture(&all, h, join))
        .collect();
    out.extend(sound.map(|s| Found {
        choice: Choice {
            source: 0,
            kind: Kind::Sound,
            ext: s.ext.clone(),
            formats: vec![s.id.clone()],
        },
        size: s.size,
        estimate: s.size.is_some() && s.estimate,
    }));
    out
}

/// What `video/live.rs` can record: one playlist with picture and sound. That is joined to
/// nothing, but without ffmpeg it stays the TV stream it is.
fn live_choices(formats: &[Format], ffmpeg: bool) -> Vec<Found> {
    let both = |f: &&Format| {
        text(&f.vcodec) != "none" && text(&f.acodec) != "none" && direct(f, true).is_some()
    };
    let formats: Vec<Format> = formats.iter().filter(both).cloned().collect();
    let mut all = choices(&formats, None, false);
    all.retain(|f| f.choice.kind != Kind::Sound);
    for f in &mut all {
        f.choice.ext = if ffmpeg { "mp4" } else { "ts" }.into();
        (f.size, f.estimate) = (None, false);
    }
    all
}

/// Reads the output of `-J`.
pub fn read(json: &[u8], ffmpeg: bool) -> Result<Video, VideoError> {
    let info: Option<Info> = serde_json::from_slice(json)
        .map_err(|_| VideoError::Failed("yt-dlp gave an unreadable answer".into()))?;
    let mut info = info.ok_or(VideoError::Unsupported)?;
    if let Some(e) = info.entries.take() {
        // One video in a wrapping is fine. Of several, nobody knows which one was meant.
        // One that could not be read counts too: it may be the one that would be downloaded.
        let mut e = e;
        info = match (e.pop(), e.is_empty()) {
            (Some(Some(one)), true) if one.entries.is_none() => one,
            _ => return Err(VideoError::Unsupported),
        };
    } else if text(&info.kind) == "playlist" {
        return Err(VideoError::Unsupported);
    }
    let live = info.on_air();
    if info.live() && !live {
        // Not yet, or over but not yet worked up by the site.
        return Err(VideoError::Live);
    }
    let formats = info.formats.unwrap_or_default();
    let duration = number(&info.duration);
    let found = match live {
        true => live_choices(&formats, ffmpeg),
        false => choices(&formats, duration, ffmpeg),
    };
    let pictures = |v: &[Found]| v.iter().any(|f| f.choice.kind != Kind::Sound);
    if !live && !ffmpeg && !pictures(&found) && pictures(&choices(&formats, duration, true)) {
        return Err(VideoError::FfmpegMissing);
    }
    if found.is_empty() {
        let drm = |f: &Format| !matches!(f.has_drm, Value::Null | Value::Bool(false));
        return Err(match formats.iter().any(drm) {
            true => VideoError::Protected,
            false if live => VideoError::Live,
            false => VideoError::Unsupported,
        });
    }
    let video_id = info.id.as_str().map(|i| crate::util::hash(i.as_bytes()));
    Ok(Video {
        title: info.title.as_str().map(Into::into),
        duration,
        found,
        id: video_id,
        live,
        direct: formats
            .iter()
            .take(MAX_FORMATS)
            .filter_map(|f| {
                let id = f.format_id.as_str().filter(|s| good_id(s))?;
                let d = Direct {
                    id: video_id,
                    ..direct(f, live)?
                };
                Some((id.to_string(), d))
            })
            .collect(),
    })
}

#[derive(Debug)]
pub struct List {
    pub title: Option<String>,
    /// Never empty. Titles as the site sent them.
    pub entries: Vec<VideoListEntry>,
    pub cut: bool,
}

impl Info {
    fn on_air(&self) -> bool {
        match text(&self.live_status) {
            "" => self.is_live.as_bool() == Some(true),
            s => s == "is_live",
        }
    }

    /// Now, soon, or until a moment ago.
    fn live(&self) -> bool {
        self.is_live.as_bool() == Some(true)
            || matches!(
                text(&self.live_status),
                "is_live" | "is_upcoming" | "post_live"
            )
    }

    /// One of a list, if it has a page of its own that could be asked for it.
    fn entry(&self, page: &str) -> Option<VideoListEntry> {
        let link = matches!(text(&self.kind), "url" | "url_transparent");
        let lists = ["Tab", "Playlist", "Channel", "User", "Album"];
        let title = text(&self.title);
        let no_use = self.live()
            || self.entries.is_some()
            || !(link || matches!(text(&self.kind), "" | "video"))
            || link && lists.iter().any(|l| text(&self.ie_key).ends_with(l))
            || matches!(
                text(&self.availability),
                "private" | "premium_only" | "subscriber_only" | "needs_auth"
            )
            || matches!(title, "[Private video]" | "[Deleted video]");
        let url = if link { &self.url } else { &self.webpage_url };
        let url = crate::http::parse_url(text(url)).ok()?.0.to_string();
        (!no_use && url != page).then(|| VideoListEntry {
            url,
            title: title.into(),
            duration_secs: number(&self.duration),
        })
    }
}

/// Reads the output of `-J --flat-playlist` for this page.
pub fn read_list(json: &[u8], page: &str) -> Result<List, VideoError> {
    let info: Option<Info> = serde_json::from_slice(json)
        .map_err(|_| VideoError::Failed("yt-dlp gave an unreadable answer".into()))?;
    let mut info = info.ok_or(VideoError::Unsupported)?;
    let title = info.title.as_str().map(String::from);
    if let Some([Some(one)]) = info.entries.as_deref_mut() {
        if one.formats.is_some() {
            // One video in a wrapping, known by the page's address.
            info = std::mem::take(one);
        }
    }
    let Some(top) = info.entries.take() else {
        if info.live() {
            return Err(VideoError::Live);
        }
        if text(&info.kind) == "playlist" {
            return Err(VideoError::Unsupported);
        }
        let entry = VideoListEntry {
            url: page.into(),
            title: text(&info.title).into(),
            duration_secs: number(&info.duration),
        };
        return Ok(List {
            title,
            entries: vec![entry],
            cut: false,
        });
    };
    // A channel's tabs are lists in a list. Deeper ones are left out.
    let mut cut = top.len() > MAX_LIST;
    let mut all = vec![];
    for mut e in top.into_iter().flatten() {
        match e.entries.take() {
            Some(inner) => {
                cut |= inner.len() > MAX_LIST;
                all.extend(inner.into_iter().flatten());
            }
            None => all.push(e),
        }
    }
    let mut seen = BTreeSet::new();
    let mut entries: Vec<VideoListEntry> = all
        .iter()
        .filter_map(|e| e.entry(page))
        .filter(|e| seen.insert(e.url.clone()))
        .collect();
    cut |= entries.len() > MAX_LIST;
    entries.truncate(MAX_LIST);
    match entries.is_empty() {
        true => Err(VideoError::Unsupported),
        false => Ok(List {
            title,
            entries,
            cut,
        }),
    }
}

/// The best up to 1080p.
pub fn default_choice(v: &[Found]) -> usize {
    let picture = |f: &&Found| f.choice.kind != Kind::Sound;
    v.iter()
        .filter(picture)
        .position(|f| f.choice.height() <= 1080)
        .unwrap_or(v.iter().filter(picture).count().saturating_sub(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The formats of a real YouTube video, reduced to the fields we read.
    const YOUTUBE: &str = include_str!("../tests/data/youtube.json");

    fn show(v: &[Found]) -> Vec<String> {
        v.iter()
            .map(|f| format!("{} {}", f.choice.label(), f.choice.formats.join("+")))
            .collect()
    }
    fn get(formats: Value, ffmpeg: bool) -> Result<Vec<String>, VideoError> {
        let j = json!({"title": "t", "duration": 10, "formats": formats}).to_string();
        read(j.as_bytes(), ffmpeg).map(|v| show(&v.found))
    }

    #[test]
    fn youtube() {
        let v = read(YOUTUBE.as_bytes(), true).unwrap();
        assert_eq!(v.duration, Some(635));
        assert_eq!(
            show(&v.found),
            [
                "2160p60 MP4 401+140",
                "1440p60 MP4 400+140",
                "1080p60 MP4 299+140",
                "720p60 MP4 298+140",
                "480p MP4 135+140",
                "360p MP4 18",
                "240p MP4 133+140",
                "144p MP4 160+140",
                "Sound only M4A 140",
            ]
        );
        assert_eq!(default_choice(&v.found), 2);
        assert_eq!(v.found[2].size, Some(282_209_171 + 10_271_496));
        assert!(!v.found[2].estimate);
        assert!(v.found[5].estimate);
        for f in &v.found {
            assert_eq!(Choice::parse(&f.choice.key()), Some(f.choice.clone()));
        }
        let v = read(YOUTUBE.as_bytes(), false).unwrap();
        assert_eq!(show(&v.found), ["360p MP4 18", "Sound only M4A 140"]);
    }

    #[test]
    fn other_sites() {
        // A plain file, as yt-dlp's generic extractor describes it.
        let plain = json!([{"format_id": "mp4", "ext": "mp4", "vcodec": null, "protocol": "http"}]);
        assert_eq!(get(plain, false).unwrap(), ["Video MP4 mp4"]);
        // A playlist with sound of its own.
        let hls = |h: u32, w: u32, a: &str| {
            json!({"format_id": format!("hls-{h}"), "ext": "mp4", "vcodec": "avc1.64001f",
                "acodec": a, "width": w, "height": h, "tbr": h, "protocol": "m3u8_native"})
        };
        let sound = json!({"format_id": "audio", "ext": "mp4", "vcodec": "none",
            "protocol": "m3u8_native"});
        let v = get(json!([sound, hls(804, 1920, "none")]), true).unwrap();
        assert_eq!(v, ["1080p MP4 hls-804+audio", "Sound only MP4 audio"]);
        let v = get(json!([sound, hls(804, 1920, "none")]), false);
        assert_eq!(v, Err(VideoError::FfmpegMissing));
        // Upright, and an unusual height.
        let v = get(
            json!([hls(1920, 1080, "mp4a"), hls(400, 400, "mp4a")]),
            true,
        )
        .unwrap();
        assert_eq!(v, ["1080p MP4 hls-1920", "400p MP4 hls-400"]);
        // Nothing that fits into MP4.
        let v = json!([
            {"format_id": "v", "ext": "webm", "vcodec": "vp9", "acodec": "none", "height": 720,
                "protocol": "https"},
            {"format_id": "a", "ext": "webm", "vcodec": "none", "acodec": "opus",
                "protocol": "https"}
        ]);
        assert_eq!(get(v, true).unwrap(), ["720p MKV v+a", "Sound only WEBM a"]);
        // Plain https before playlists, but H.264 before either.
        let v = json!([
            {"format_id": "p", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "height": 720,
                "tbr": 9000, "protocol": "m3u8_native"},
            {"format_id": "s", "ext": "mp4", "vcodec": "avc1", "acodec": "mp4a", "height": 720,
                "tbr": 100, "protocol": "https"},
            {"format_id": "n", "ext": "mp4", "vcodec": "av01", "acodec": "mp4a", "height": 720,
                "tbr": 9000, "protocol": "https"}
        ]);
        assert_eq!(get(v, true).unwrap(), ["720p MP4 s"]);
    }

    #[test]
    fn refused() {
        let f = |more: Value| {
            let mut f = json!({"format_id": "1", "ext": "mp4", "protocol": "https", "height": 360});
            let o = f.as_object_mut().unwrap();
            o.extend(more.as_object().unwrap().clone());
            json!([f])
        };
        assert!(get(f(json!({})), true).is_ok());
        for drm in [json!(true), json!("maybe")] {
            let r = get(f(json!({"has_drm": drm})), true);
            assert_eq!(r, Err(VideoError::Protected));
        }
        for odd in [
            json!({"format_id": "1 --exec=calc"}),
            json!({"format_id": "1\"]+b"}),
            json!({"format_id": "1\n--exec"}),
            json!({"format_id": "1|2"}),
            json!({"format_id": ""}),
            json!({"format_id": 7}),
            json!({"format_id": "a".repeat(500)}),
            json!({"ext": "exe"}),
            json!({"ext": "../mp4"}),
            json!({"protocol": "file"}),
            json!({"protocol": "rtmp"}),
            json!({"ext": "mhtml", "protocol": "mhtml"}),
        ] {
            let r = get(f(odd.clone()), true);
            assert_eq!(r, Err(VideoError::Unsupported), "{odd}");
        }
        // Odd values elsewhere do no harm.
        let r = get(f(json!({"height": "x", "tbr": [], "fps": -1e300})), true);
        assert_eq!(r.unwrap(), ["Video MP4 1"]);
        let all = |s: &str| read(s.as_bytes(), true).map(|v| v.found.len());
        assert!(matches!(all("<html>"), Err(VideoError::Failed(_))));
        assert!(matches!(
            all(&"[".repeat(100_000)),
            Err(VideoError::Failed(_))
        ));
        assert_eq!(all("null"), Err(VideoError::Unsupported));
        assert_eq!(all("{}"), Err(VideoError::Unsupported));
        for live in [r#""is_live":true"#, r#""live_status":"is_upcoming""#] {
            assert_eq!(all(&format!("{{{live}}}")), Err(VideoError::Live));
        }
    }

    #[test]
    fn one_video_never_a_playlist() {
        let one = json!({"title": "t", "formats":
            [{"format_id": "1", "ext": "mp4", "protocol": "https"}]});
        let list = |v: Value| {
            let j = json!({"_type": "playlist", "entries": v}).to_string();
            read(j.as_bytes(), true).map(|v| v.found.len())
        };
        assert_eq!(list(json!([one])), Ok(1));
        // The dead one counts: only the first of a list would be downloaded.
        for v in [json!([null, one]), json!([one, null]), json!([null])] {
            assert_eq!(list(v), Err(VideoError::Unsupported));
        }
        assert_eq!(list(json!([one, one])), Err(VideoError::Unsupported));
        assert_eq!(list(json!([])), Err(VideoError::Unsupported));
    }

    #[test]
    fn only_plain_files_are_direct() {
        let get = |more: Value| {
            let mut f = json!({"format_id": "1", "ext": "mp4", "protocol": "https",
                "url": "https://cdn.example/v?sig=1", "http_headers": {"User-Agent": "B/1",
                "Accept": "*/*", "Referer": "https://a.example/"}});
            let o = f.as_object_mut().unwrap();
            o.extend(more.as_object().unwrap().clone());
            // One that is always there, because a video without formats is refused.
            let other = json!({"format_id": "2", "ext": "mp4", "protocol": "https"});
            let j = json!({"id": "x", "formats": [f, other]}).to_string();
            let mut v = read(j.as_bytes(), true).unwrap();
            assert!(!v.direct.contains_key("2"));
            v.direct.remove("1")
        };
        let d = get(json!({"downloader_options": {"http_chunk_size": 10485760}})).unwrap();
        assert_eq!(d.url, "https://cdn.example/v?sig=1");
        assert_eq!(d.user_agent.as_deref(), Some("B/1"));
        assert_eq!(d.referer.as_deref(), Some("https://a.example/"));
        assert_eq!(d.piece, Some(10_485_760));
        assert_eq!(get(json!({"cookies": ""})).unwrap().piece, None);
        for no in [
            json!({"protocol": "m3u8_native"}),
            json!({"protocol": "m3u8_native", "cookies": ""}),
            json!({"has_drm": true}),
            json!({"cookies": "a=b; Domain=x"}),
            json!({"http_headers": {"Origin": "https://a.example"}}),
            json!({"http_headers": {"User-Agent": 5}}),
            json!({"url": "ftp://cdn.example/v"}),
            json!({"url": "https://u:p@cdn.example/v"}),
            json!({"url": null}),
        ] {
            assert!(get(no.clone()).is_none(), "{no}");
        }
    }

    #[test]
    fn keys_from_outside() {
        let ok = "1|0|1080@60|mp4|137+140";
        assert_eq!(Choice::parse(ok).unwrap().label(), "1080p60 MP4");
        let c = Choice::parse("1|5|video|mp4|best").unwrap();
        assert_eq!(c.selector(), r#"b*[format_id="best"]"#);
        for bad in [
            "",
            "1|0|1080@60|mp4|",
            "1|0|1080@60|mp4|a+b+c",
            "1|0|sound|m4a|a+b",
            "1|6|video|mp4|1",
            "2|0|video|mp4|1",
            "1|0|video|exe|1",
            "1|0|video|mp4/..|1",
            "1|0|video|mp4|1\n--exec=calc",
            "1|0|video|mp4|1\"]/b[x=\"",
            "1|0|+1@0|mp4|1",
            "1|00|video|mp4|1",
            "1|0|video|mp4|1|",
        ] {
            assert_eq!(Choice::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn lists() {
        const PAGE: &str = "https://a.example/list";
        let get = |v: Value| read_list(v.to_string().as_bytes(), PAGE);
        let one = |n: usize| {
            json!({"_type": "url", "ie_key": "Youtube", "title": format!("T{n}"),
                "url": format!("https://a.example/{n}"), "duration": n})
        };
        let with = |k: &str, v: Value| {
            let mut e = one(1);
            e[k] = v;
            e
        };
        let l = get(json!({"_type": "playlist", "title": "L", "entries": [
            one(1), null, one(1), one(2),
            {"_type": "playlist", "entries": [one(3), {"_type": "playlist", "entries": [one(9)]}]},
        ]}))
        .unwrap();
        let urls: Vec<&str> = l.entries.iter().map(|e| &*e.url).collect();
        assert_eq!(urls, [1, 2, 3].map(|n| format!("https://a.example/{n}")));
        assert_eq!((l.title.as_deref(), l.cut), (Some("L"), false));
        assert_eq!(l.entries[1].duration_secs, Some(2));

        for no in [
            with("url", json!("file:///etc/passwd")),
            with("url", json!("--exec=calc")),
            with("url", json!("abc")),
            with("url", json!(7)),
            with("url", json!(PAGE)),
            with("ie_key", json!("YoutubeTab")),
            with("_type", json!("playlist")),
            with("live_status", json!("is_live")),
            with("live_status", json!("is_upcoming")),
            with("availability", json!("private")),
            with("title", json!("[Deleted video]")),
        ] {
            let r = get(json!({"_type": "playlist", "entries": [no.clone()]}));
            assert_eq!(r.unwrap_err(), VideoError::Unsupported, "{no}");
        }

        let many =
            |n: usize| json!({"_type": "playlist", "entries": (0..n).map(one).collect::<Vec<_>>()});
        let l = get(many(MAX_LIST)).unwrap();
        assert_eq!((l.entries.len(), l.cut), (MAX_LIST, false));
        let l = get(many(MAX_LIST + 1)).unwrap();
        assert_eq!((l.entries.len(), l.cut), (MAX_LIST, true));

        // The page is a video itself, bare or in a wrapping.
        let video = json!({"title": "V", "formats": [], "webpage_url": PAGE});
        for v in [
            video.clone(),
            json!({"_type": "playlist", "entries": [video]}),
        ] {
            let l = get(v).unwrap();
            assert_eq!((&*l.entries[0].url, &*l.entries[0].title), (PAGE, "V"));
        }
        assert_eq!(get(json!({"is_live": true})).unwrap_err(), VideoError::Live);
        assert_eq!(get(json!(null)).unwrap_err(), VideoError::Unsupported);
    }

    #[test]
    fn wishes() {
        let all = read(YOUTUBE.as_bytes(), true).unwrap().found;
        let label = |q, all: &[Found]| wished(q, all).map(|f| f.choice.label());
        for (q, want) in [
            (VideoQuality::Best, "2160p60 MP4"),
            (VideoQuality::UpTo(1080), "1080p60 MP4"),
            (VideoQuality::UpTo(1000), "720p60 MP4"),
            (VideoQuality::UpTo(100), "144p MP4"),
            (VideoQuality::SoundOnly, "Sound only M4A"),
        ] {
            assert_eq!(label(q, &all).as_deref(), Some(want), "{q:?}");
            assert!(Choice::parse(&placeholder(q).key()).is_some());
        }
        let (sound, pictures) = all.split_last().unwrap();
        assert_eq!(label(VideoQuality::SoundOnly, pictures), None);
        let only = std::slice::from_ref(sound);
        assert_eq!(
            label(VideoQuality::Best, only).as_deref(),
            Some("Sound only M4A")
        );
    }

    #[test]
    fn same_height_again() {
        let all = read(YOUTUBE.as_bytes(), true).unwrap().found;
        let c = |k: &str| Choice::parse(k).unwrap();
        let again = |k: &str| {
            let f = c(k).same_quality(&all).map(|f| f.choice.label());
            f.unwrap_or_default()
        };
        assert_eq!(again("1|0|720@0|mp4|old"), "720p60 MP4");
        assert_eq!(again("1|0|sound|webm|old"), "Sound only M4A");
        assert_eq!(again("1|0|4320@0|mp4|old"), "");
    }
}
