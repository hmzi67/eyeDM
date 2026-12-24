//! "Download a playlist": the videos of a playlist, a channel or another page with several, of
//! which the user picks some. Each becomes a download of its own. See docs/VIDEO.md.
use super::browser::Token;
use super::{file_info, small, tool, video, IDCANCEL, IDOK};
use crate::app::{app, Key, Reply};
use crate::win32::dialog::{self, Dialog, Show};
use crate::win32::template::Template;
use crate::win32::theme::{tone, Tone};
use crate::win32::{listview as lv, *};
use crate::{format, urls};
use dm_api::*;
use std::cell::{Cell, RefCell};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TITLE: &str = "Download a playlist";
const URL: i32 = 10;
const READ: i32 = 11;
const NAME: i32 = 12;
const LIST: i32 = 13;
/// In the place of the list while there is none.
const MESSAGE: i32 = 14;
const UPDATE: i32 = 15;
const ALL: i32 = 16;
const NONE: i32 = 17;
const COUNT: i32 = 18;
const CUT: i32 = 19;
const QUALITY: i32 = 20;
const FOLDER: i32 = 21;
const BROWSE: i32 = 22;
const STATUS: i32 = 23;
const LATER: i32 = 24;
const LEGAL: i32 = 25;
/// Posted to itself: the list has its new size now.
const WM_COLUMNS: u32 = WM_APP + 50;

const QUALITIES: [(&str, VideoQuality); 6] = [
    ("Best", VideoQuality::Best),
    ("1080p", VideoQuality::UpTo(1080)),
    ("720p", VideoQuality::UpTo(720)),
    ("480p", VideoQuality::UpTo(480)),
    ("360p", VideoQuality::UpTo(360)),
    ("Sound only", VideoQuality::SoundOnly),
];
const IDLE: &str = "\"Download now\" puts the videos in the main queue and starts it.";

pub fn template() -> Template {
    Template::new(TITLE, 420, 304)
        .label(-1, "Address of the &playlist or channel", (14, 8, 300, 9))
        .edit(URL, 0, (14, 18, 312, 14))
        .button(READ, "&Read list", (334, 18, 72, 14))
        .value(NAME, (14, 40, 392, 11))
        .list(LIST, LVS_SINGLESEL | LVS_NOSORTHEADER, (14, 55, 392, 126))
        .hidden()
        .para(MESSAGE, (14, 57, 392, 40))
        .button(UPDATE, "Update the &video tool", (14, 102, 96, 14))
        .hidden()
        .button(ALL, "Tick &all", (14, 187, 60, 14))
        .button(NONE, "Tick &none", (80, 187, 60, 14))
        .value(COUNT, (148, 190, 258, 9))
        .value(CUT, (14, 206, 392, 9))
        .label(-1, "&Quality", (14, 221, 100, 9))
        .combo(QUALITY, (14, 231, 102, 14))
        .label(-1, "&Save to", (124, 221, 100, 9))
        .edit(FOLDER, 0, (124, 231, 220, 14))
        .button(BROWSE, "&Browse...", (352, 231, 54, 14))
        .value(STATUS, (14, 251, 392, 9))
        .label(
            LEGAL,
            "Only download videos that you may save.",
            (14, 263, 392, 9),
        )
        .button(LATER, "Download &later", (14, 280, 78, 16))
        .default(IDOK, "D&ownload now", (270, 280, 78, 16))
        .button(IDCANCEL, "Cancel", (352, 280, 54, 16))
        .standalone()
}
/// The first column, and a narrow one.
pub fn columns(l: Wnd) {
    let r = l.rect();
    let cw = r.right - r.left - scale(20, l.dpi());
    let time = scale(80, l.dpi());
    l.send(LVM_SETCOLUMNWIDTH, 0, (cw - time) as isize);
    l.send(LVM_SETCOLUMNWIDTH, 1, time as isize);
}

#[derive(Default)]
struct List {
    /// Asked for at once if it is not empty.
    url: String,
    _count: Option<Token>,
    probe: Cell<Option<RequestId>>,
    list: RefCell<Option<VideoList>>,
    /// The user has pressed Download: what they saw then is what gets added.
    adding: Cell<bool>,
    /// Off while the program itself changes the ticks.
    ready: Cell<bool>,
    me: RefCell<Weak<List>>,
}
impl List {
    fn enable(&self, w: Wnd, on: bool) {
        for id in [
            URL, READ, LIST, ALL, NONE, QUALITY, FOLDER, BROWSE, LATER, IDOK,
        ] {
            w.item(id).enable(on);
        }
    }
    fn focus(&self, w: Wnd, id: i32) {
        w.post(WM_NEXTDLGCTL, w.item(id).0 as usize, 1);
    }
    /// Shows a text in the place of the list. Only Cancel can be used then, and with `again` the
    /// address.
    fn say(&self, w: Wnd, text: &str, update: bool, again: bool) {
        self.list.take();
        self.enable(w, false);
        w.set(READ, "&Read list");
        for id in [NAME, COUNT, CUT, STATUS] {
            w.set(id, "");
        }
        w.item(LIST).show(false);
        w.item(MESSAGE).show(true);
        w.set(MESSAGE, text);
        w.item(UPDATE).show(update);
        w.item(UPDATE).enable(update);
        w.item(URL).enable(again);
        w.item(READ).enable(again);
    }
    fn read(&self, w: Wnd) {
        let Some(u) = urls::parse_typed(&w.get(URL)).filter(|u| !u.starts_with("ftp:")) else {
            let t = "This is not an http or https address. Check it and try again.";
            message_box(w, TITLE, t, BoxKind::Error);
            w.item(URL).focus();
            return w.select_all(URL);
        };
        if let Some(p) = self.probe.take() {
            app().cancel_probe(p);
        }
        self.say(
            w,
            "Reading the list. This can take a minute...",
            false,
            false,
        );
        self.focus(w, IDCANCEL);
        let page = VideoPage {
            url: urls::split_login(&u).0,
            ..Default::default()
        };
        let me = self.me.borrow().clone();
        let id = app().request(
            |req| Command::ProbeVideoList { req, page },
            Box::new(move |r| {
                if let (Some(d), Reply::VideoList(r)) = (me.upgrade(), r) {
                    d.probe.set(None);
                    if w.exists() {
                        d.probed(w, r);
                    }
                }
            }),
        );
        self.probe.set(Some(id));
    }
    fn probed(&self, w: Wnd, r: Result<VideoList, EngineError>) {
        let list = match r {
            Ok(l) => l,
            Err(e) => return self.failed(w, &e),
        };
        w.set(NAME, &list.title);
        if list.cut {
            let n = list.entries.len();
            w.set(
                CUT,
                &format!("Only the first {n} videos are listed here. The playlist has more."),
            );
        }
        if !self.typed_folder(w) {
            match self.quality(w) {
                VideoQuality::SoundOnly => self.usual_folder(w),
                _ => self.suggest(w, &list.suggested_dir),
            }
        }
        let l = w.item(LIST);
        self.ready.set(false);
        set_redraw(l, false);
        l.send(LVM_DELETEALLITEMS, 0, 0);
        for (n, e) in list.entries.iter().enumerate() {
            let time = e.duration_secs.map(video::clock).unwrap_or_default();
            lv::insert(l, n as i32, &[&e.title, &time]);
        }
        set_redraw(l, true);
        self.list.replace(Some(list));
        w.item(MESSAGE).show(false);
        w.item(UPDATE).show(false);
        w.item(UPDATE).enable(false);
        l.show(true);
        self.enable(w, true);
        w.set(STATUS, IDLE);
        self.tick(w, true);
        self.focus(w, LIST);
    }
    fn failed(&self, w: Wnd, e: &EngineError) {
        let update = tool::may_help(e);
        let mut t = format::sentence(&format::error(e));
        if update {
            t += "\nThe update is fetched from GitHub.";
        }
        self.say(w, &t, update, true);
        w.set(READ, "Tr&y again");
        self.focus(w, if update { UPDATE } else { READ });
    }
    fn update_tool(&self, w: Wnd) {
        let t = "Updating the video tool from GitHub. This can take a minute...";
        self.say(w, t, false, false);
        self.focus(w, IDCANCEL);
        let me = self.me.borrow().clone();
        tool::update(move |r| {
            let Some(d) = me.upgrade().filter(|_| w.exists()) else {
                return;
            };
            match r {
                Ok(_) => d.read(w),
                Err(e) => {
                    let e = format::sentence(&format::error(e));
                    let t = format!("The video tool was not updated. {e}");
                    d.say(w, &t, true, true);
                    d.focus(w, UPDATE);
                }
            }
        });
    }

    fn typed_folder(&self, w: Wnd) -> bool {
        w.item(FOLDER).send(EM_GETMODIFY, 0, 0) != 0
    }
    /// Unlike what the user types, this can be replaced later: it leaves the box unmodified.
    fn suggest(&self, w: Wnd, dir: &std::path::Path) {
        w.set(FOLDER, &dir.display().to_string());
    }
    fn usual_folder(&self, w: Wnd) {
        self.suggest(w, &file_info::dir_for(&app().settings(), self.category(w)));
    }
    fn quality(&self, w: Wnd) -> VideoQuality {
        QUALITIES[w.combo_sel(QUALITY).unwrap_or(1).min(5)].1
    }
    fn category(&self, w: Wnd) -> Category {
        match self.quality(w) {
            VideoQuality::SoundOnly => Category::Music,
            _ => Category::Video,
        }
    }
    fn count(&self, w: Wnd) {
        let l = w.item(LIST);
        let all = lv::count(l);
        let n = (0..all).filter(|i| lv::is_checked(l, *i)).count();
        w.set(COUNT, &format!("{n} of {all} ticked"));
        w.item(IDOK).enable(n > 0);
        w.item(LATER).enable(n > 0);
    }
    fn tick(&self, w: Wnd, on: bool) {
        self.ready.set(false);
        lv::set_checked(w.item(LIST), -1, on);
        self.ready.set(true);
        self.count(w);
    }

    fn picked(&self, w: Wnd) -> Vec<VideoListEntry> {
        // Copied first: asking the list sends messages.
        let all = self.list.borrow().as_ref().map(|l| l.entries.clone());
        let l = w.item(LIST);
        let on = all.unwrap_or_default().into_iter().enumerate();
        on.filter(|(n, _)| lv::is_checked(l, *n as i32))
            .map(|x| x.1)
            .collect()
    }
    fn release(&self, w: Wnd) {
        if w.exists() {
            self.adding.set(false);
            self.enable(w, true);
            w.set(STATUS, IDLE);
            self.count(w);
            self.focus(w, LIST);
        }
    }
    fn submit(&self, w: Wnd, list: AddVideoList, then: Option<QueueId>) {
        w.set(STATUS, "Adding the videos...");
        let me = self.me.borrow().clone();
        app().request(
            |req| Command::AddVideoList { req, list },
            Box::new(move |r| {
                let Reply::VideoListAdded(r) = r else { return };
                // The window may be closed by now, and the wish still stands.
                if let (Ok(_), Some(q)) = (&r, then) {
                    app().send(Command::StartQueue(q));
                }
                let d = me.upgrade().filter(|_| w.exists());
                match (r, d) {
                    (Ok(_), Some(_)) => dialog::end(w, 1),
                    (Ok(_), None) => {}
                    (Err(e), d) => {
                        let e = format::sentence(&format::error(&e));
                        let t = format!("The videos were not added.\n\n{e}");
                        match d {
                            Some(d) => {
                                message_box(w, TITLE, &t, BoxKind::Error);
                                d.release(w);
                            }
                            None => small::news(TITLE, &t),
                        }
                    }
                }
            }),
        );
    }
    fn download(&self, w: Wnd, later: bool) {
        let dir = PathBuf::from(w.get(FOLDER).trim());
        if !dir.is_absolute() {
            let t = "Enter a full folder path, such as C:\\Downloads.";
            message_box(w, TITLE, t, BoxKind::Error);
            return w.item(FOLDER).focus();
        }
        let mut list = AddVideoList {
            entries: self.picked(w),
            quality: self.quality(w),
            dir,
            category: self.category(w),
            start: StartMode::Now,
        };
        if list.entries.is_empty() {
            return;
        }
        self.adding.set(true);
        self.enable(w, false);
        let how = if later {
            small::later(w)
        } else {
            Some((StartMode::Now, None))
        };
        match how {
            Some((mode, then)) => {
                list.start = mode;
                self.submit(w, list, then);
            }
            None => self.release(w),
        }
    }
}
impl Dialog for List {
    fn template(&self) -> Template {
        template()
    }
    fn init(&self, w: Wnd) {
        tone(w, NAME, Tone::Title);
        for id in [CUT, LEGAL] {
            tone(w, id, Tone::Muted);
        }
        w.cue(URL, "https://");
        w.combo_fill(QUALITY, &QUALITIES.map(|q| q.0), 1);
        let l = w.item(LIST);
        lv::style(
            l,
            LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER,
        );
        lv::column(l, 0, "Title", 100, false);
        lv::column(l, 1, "Length", 100, true);
        columns(l);
        if self.url.is_empty() {
            let t =
                "Enter the address of a playlist, a channel or another page with several videos.";
            self.say(w, t, false, true);
            w.item(READ).enable(false);
        } else {
            w.set(URL, &self.url);
            self.read(w);
        }
    }
    fn message(&self, w: Wnd, msg: u32, _: usize, _: isize) -> Option<isize> {
        match msg {
            WM_DPICHANGED => w.post(WM_COLUMNS, 0, 0),
            WM_COLUMNS => columns(w.item(LIST)),
            _ => {}
        }
        None
    }
    fn notify(&self, w: Wnd, h: &NMHDR, _: isize) -> isize {
        if h.idFrom == LIST as usize && h.code == LVN_ITEMCHANGED && self.ready.get() {
            self.count(w);
        }
        0
    }
    fn command(&self, w: Wnd, id: i32, code: u32) {
        // Enter in the address reads it.
        if id == URL && matches!(code, EN_SETFOCUS | EN_KILLFOCUS) {
            let to = if code == EN_SETFOCUS { READ } else { IDOK };
            w.send(DM_SETDEFID, to as usize, 0);
            return;
        }
        // Enter reaches the default button also while it is disabled.
        if self.adding.get() || !w.item(id).enabled() {
            return;
        }
        match id {
            URL if code == EN_CHANGE => {
                w.set(READ, "&Read list");
                w.item(READ).enable(!w.get(URL).trim().is_empty());
            }
            READ => self.read(w),
            UPDATE => self.update_tool(w),
            ALL => self.tick(w, true),
            NONE => self.tick(w, false),
            QUALITY if code == CBN_SELCHANGE && !self.typed_folder(w) => {
                self.usual_folder(w);
            }
            BROWSE => {
                if let Some(p) = shell::pick_folder(w, "Save to", &PathBuf::from(w.get(FOLDER))) {
                    self.suggest(w, &p);
                    w.item(FOLDER).send(EM_SETMODIFY, 1, 0);
                }
            }
            IDOK | LATER => self.download(w, id == LATER),
            _ => {}
        }
    }
    fn destroyed(&self) {
        if let Some(p) = self.probe.take() {
            app().cancel_probe(p);
        }
    }
}

/// Entry point for the address of a playlist. There is one window per address, and one more that
/// asks for the address when `url` is empty.
pub fn open(url: &str, how: Show) {
    let (url, _) = urls::split_login(url);
    let mut h = DefaultHasher::new();
    url.hash(&mut h);
    app().show_window(Key::VideoList(h.finish()), how, || {
        let d = Rc::new(List {
            url,
            _count: (how != Show::Front).then(Token::new),
            ..Default::default()
        });
        d.me.replace(Rc::downgrade(&d));
        d
    });
}
