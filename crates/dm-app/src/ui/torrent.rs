//! "Download a torrent": the files of a torrent, of which the user picks some. Together they
//! become one download. See docs/TORRENTS.md.
use super::{file_info, small, video_list, IDCANCEL, IDOK};
use crate::app::{app, Key, Reply};
use crate::win32::dialog::{self, Dialog, Show};
use crate::win32::template::Template;
use crate::win32::theme::{tone, Tone};
use crate::win32::{listview as lv, *};
use crate::{format, urls};
use dm_api::*;
use std::cell::{Cell, RefCell};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TITLE: &str = "Download a torrent";
const NAME: i32 = 10;
const LIST: i32 = 11;
/// In the place of the list while there is none.
const MESSAGE: i32 = 12;
const RETRY: i32 = 13;
const ALL: i32 = 14;
const NONE: i32 = 15;
const COUNT: i32 = 16;
const FOLDER: i32 = 17;
const BROWSE: i32 = 18;
const SHARING: i32 = 19;
const LATER: i32 = 20;
/// Posted to itself: the list has its new size now.
const WM_COLUMNS: u32 = WM_APP + 50;

pub fn template() -> Template {
    Template::new(TITLE, 420, 262)
        .value(NAME, (14, 10, 392, 11))
        .list(LIST, LVS_SINGLESEL | LVS_NOSORTHEADER, (14, 26, 392, 118))
        .hidden()
        .para(MESSAGE, (14, 28, 392, 40))
        .button(RETRY, "Tr&y again", (14, 72, 72, 14))
        .hidden()
        .button(ALL, "Tick &all", (14, 150, 60, 14))
        .button(NONE, "Tick &none", (80, 150, 60, 14))
        .value(COUNT, (148, 153, 258, 9))
        .label(-1, "&Save to", (14, 172, 100, 9))
        .edit(FOLDER, 0, (14, 182, 330, 14))
        .button(BROWSE, "&Browse...", (352, 182, 54, 14))
        .para(SHARING, (14, 204, 392, 28))
        .button(LATER, "Download &later", (14, 238, 78, 16))
        .default(IDOK, "D&ownload now", (270, 238, 78, 16))
        .button(IDCANCEL, "Cancel", (352, 238, 54, 16))
        .standalone()
}

struct Torrent {
    source: TorrentSource,
    probe: Cell<Option<RequestId>>,
    info: RefCell<Option<TorrentInfo>>,
    /// The user has pressed Download: what they saw then is what gets added.
    adding: Cell<bool>,
    /// Off while the program itself changes the ticks.
    ready: Cell<bool>,
    me: RefCell<Weak<Torrent>>,
}
impl Torrent {
    fn enable(&self, w: Wnd, on: bool) {
        for id in [LIST, ALL, NONE, FOLDER, BROWSE, LATER, IDOK] {
            w.item(id).enable(on);
        }
    }
    fn focus(&self, w: Wnd, id: i32) {
        w.post(WM_NEXTDLGCTL, w.item(id).0 as usize, 1);
    }
    fn say(&self, w: Wnd, text: &str, again: bool) {
        self.enable(w, false);
        w.set(MESSAGE, text);
        w.item(RETRY).show(again);
        w.item(RETRY).enable(again);
        self.focus(w, if again { RETRY } else { IDCANCEL });
    }
    fn read(&self, w: Wnd) {
        let t = "Looking for others who have this torrent. This can take a while...";
        self.say(w, t, false);
        let (me, source) = (self.me.borrow().clone(), self.source.clone());
        let id = app().request(
            |req| Command::ProbeTorrent { req, source },
            Box::new(move |r| {
                if let (Some(d), Reply::Torrent(r)) = (me.upgrade(), r) {
                    d.probe.set(None);
                    if w.exists() {
                        match r {
                            Ok(i) => d.opened(w, i),
                            Err(e) => d.say(w, &format::sentence(&format::error(&e)), true),
                        }
                    }
                }
            }),
        );
        self.probe.set(Some(id));
    }
    fn opened(&self, w: Wnd, info: TorrentInfo) {
        w.set(NAME, &info.name);
        w.set(FOLDER, &info.suggested_dir.display().to_string());
        let l = w.item(LIST);
        set_redraw(l, false);
        for (n, f) in info.files.iter().enumerate() {
            lv::insert(l, n as i32, &[&f.path, &format::size(f.size)]);
        }
        set_redraw(l, true);
        self.info.replace(Some(info));
        w.item(MESSAGE).show(false);
        w.item(RETRY).show(false);
        w.item(RETRY).enable(false);
        l.show(true);
        self.enable(w, true);
        self.tick(w, true);
        self.focus(w, LIST);
    }
    fn picked(&self, w: Wnd) -> Vec<TorrentFile> {
        // Copied first: asking the list sends messages.
        let all = self.info.borrow().as_ref().map(|i| i.files.clone());
        let l = w.item(LIST);
        let on = all.unwrap_or_default().into_iter().enumerate();
        on.filter(|(n, _)| lv::is_checked(l, *n as i32))
            .map(|x| x.1)
            .collect()
    }
    fn count(&self, w: Wnd) {
        let p = self.picked(w);
        let (n, all) = (p.len(), lv::count(w.item(LIST)));
        let size = p.iter().fold(0u64, |s, f| s.saturating_add(f.size));
        w.set(
            COUNT,
            &format!("{n} of {all} ticked, {}", format::size(size)),
        );
        w.item(IDOK).enable(n > 0);
        w.item(LATER).enable(n > 0);
    }
    fn tick(&self, w: Wnd, on: bool) {
        self.ready.set(false);
        lv::set_checked(w.item(LIST), -1, on);
        self.ready.set(true);
        self.count(w);
    }
    fn release(&self, w: Wnd) {
        if w.exists() {
            self.adding.set(false);
            self.enable(w, true);
            self.count(w);
            self.focus(w, LIST);
        }
    }
    fn submit(&self, w: Wnd, item: AddTorrent, then: Option<QueueId>) {
        let me = self.me.borrow().clone();
        let start = item.start;
        app().request(
            |req| Command::AddTorrent { req, item },
            Box::new(move |r| {
                let Reply::Add(r) = r else { return };
                let d = me.upgrade().filter(|_| w.exists());
                match (r, d) {
                    (Ok(id), d) => {
                        file_info::added(id, start, then);
                        if d.is_some() {
                            dialog::end(w, 1);
                        }
                    }
                    (Err(e), d) => {
                        let e = format::sentence(&format::error(&e));
                        let t = format!("The torrent was not added.\n\n{e}");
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
        let files: Vec<u32> = self.picked(w).iter().map(|f| f.number).collect();
        let item = self.info.borrow().as_ref().map(|i| AddTorrent {
            data: i.data.clone(),
            files,
            dir,
            file_name: i.name.clone(),
            category: i.category,
            description: String::new(),
            start: StartMode::Now,
        });
        let Some(mut item) = item.filter(|i| !i.files.is_empty()) else {
            return;
        };
        self.adding.set(true);
        self.enable(w, false);
        let how = if later {
            small::later(w)
        } else {
            Some((StartMode::Now, None))
        };
        match how {
            Some((mode, then)) => {
                item.start = mode;
                self.submit(w, item, then);
            }
            None => self.release(w),
        }
    }
}
impl Dialog for Torrent {
    fn template(&self) -> Template {
        template()
    }
    fn init(&self, w: Wnd) {
        tone(w, NAME, Tone::Title);
        tone(w, SHARING, Tone::Muted);
        w.set(
            SHARING,
            "While a torrent downloads, parts of it are also sent to others, and they can see your \
             IP address. A proxy does not hide it. Only download what you may share. \
             Windows may ask whether aria2c may use the network.",
        );
        let l = w.item(LIST);
        lv::style(
            l,
            LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER,
        );
        lv::column(l, 0, "File", 100, false);
        lv::column(l, 1, "Size", 100, true);
        video_list::columns(l);
        self.read(w);
    }
    fn message(&self, w: Wnd, msg: u32, _: usize, _: isize) -> Option<isize> {
        match msg {
            WM_DPICHANGED => w.post(WM_COLUMNS, 0, 0),
            WM_COLUMNS => video_list::columns(w.item(LIST)),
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
    fn command(&self, w: Wnd, id: i32, _: u32) {
        // Enter reaches the default button also while it is disabled.
        if self.adding.get() || !w.item(id).enabled() {
            return;
        }
        match id {
            RETRY => self.read(w),
            ALL => self.tick(w, true),
            NONE => self.tick(w, false),
            BROWSE => {
                if let Some(p) = shell::pick_folder(w, "Save to", &PathBuf::from(w.get(FOLDER))) {
                    w.set(FOLDER, &p.display().to_string());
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

/// There is one window per torrent.
pub fn open(source: TorrentSource, how: Show) {
    let mut h = DefaultHasher::new();
    match &source {
        TorrentSource::Magnet(m) => m.hash(&mut h),
        TorrentSource::File(b) => b.hash(&mut h),
    }
    app().show_window(Key::Torrent(h.finish()), how, || {
        let d = Rc::new(Torrent {
            source,
            probe: Cell::default(),
            info: RefCell::default(),
            adding: Cell::default(),
            ready: Cell::default(),
            me: RefCell::default(),
        });
        d.me.replace(Rc::downgrade(&d));
        d
    });
}
/// Opens the magnet links of a text. What is left are its other addresses; true if there was one.
pub fn take_magnets(text: &str) -> (bool, Vec<String>) {
    const MAX: usize = 10;
    let all = urls::magnets(text);
    let mut rest = text.to_owned();
    for m in &all {
        // Or the parts of one would be taken for addresses.
        rest = rest.replace(m.as_str(), " ");
    }
    for m in all.iter().take(MAX) {
        open(TorrentSource::Magnet(m.clone()), Show::Front);
    }
    if all.len() > MAX {
        let t = format!(
            "Only the first {MAX} of {} magnet links were opened.",
            all.len()
        );
        small::notice("Too many torrents at once", &t);
    }
    (!all.is_empty(), urls::extract(&rest))
}
/// Asks for a `.torrent` file.
pub fn choose(owner: Wnd) {
    let Some(p) = shell::pick_open(owner, "Open a torrent file", "Torrent files|*.torrent|") else {
        return;
    };
    match read_file(&p) {
        Ok(b) => open(TorrentSource::File(b), Show::Front),
        Err(e) => small::notice("The file could not be read", &e),
    }
}
fn read_file(p: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read;
    const MAX: u64 = 16 << 20;
    let mut b = vec![];
    let f = std::fs::File::open(p).map_err(|e| e.to_string())?;
    let read = f.take(MAX + 1).read_to_end(&mut b);
    match read.map_err(|e| e.to_string())? as u64 {
        0..=MAX => Ok(b),
        _ => Err("The file is too large for a torrent file.".into()),
    }
}
