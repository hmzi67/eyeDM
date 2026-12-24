//! "Links of a page": what one web page links to, of which the user picks some. They go on to
//! the question for several files.
use super::batch::{self, File};
use super::{IDCANCEL, IDOK};
use crate::app::{app, Key, Reply};
use crate::win32::dialog::{Dialog, Show};
use crate::win32::template::Template;
use crate::win32::theme::{tone, Tone};
use crate::win32::{listview as lv, *};
use crate::{format, urls};
use dm_api::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TITLE: &str = "Links of a page";
const URL: i32 = 10;
const READ: i32 = 11;
const NAME: i32 = 12;
const FILTER: i32 = 13;
const CATEGORY: i32 = 14;
const HERE: i32 = 15;
const LIST: i32 = 16;
/// In the place of the list while there is none.
const MESSAGE: i32 = 17;
const ALL: i32 = 18;
const NONE: i32 = 19;
const COUNT: i32 = 20;
const CUT: i32 = 21;
/// Posted to itself: the list has its new size now.
const WM_COLUMNS: u32 = WM_APP + 50;
/// Runs out a moment after the last key in the filter.
const TYPED: usize = 1;

pub fn template() -> Template {
    Template::new(TITLE, 500, 296)
        .label(-1, "Address of the &page", (14, 8, 300, 9))
        .edit(URL, 0, (14, 18, 390, 14))
        .button(READ, "&Read page", (412, 18, 74, 14))
        .value(NAME, (14, 40, 472, 11))
        .label(-1, "&Filter", (14, 59, 30, 9))
        .edit(FILTER, 0, (46, 57, 140, 14))
        .label(-1, "&Category", (196, 59, 42, 9))
        .combo(CATEGORY, (240, 57, 96, 14))
        .check(HERE, "Only links to &this site", (350, 59, 136, 10))
        .list(LIST, LVS_SINGLESEL | LVS_NOSORTHEADER, (14, 77, 472, 150))
        .hidden()
        .para(MESSAGE, (14, 79, 472, 40))
        .button(ALL, "Tick &all", (14, 233, 60, 14))
        .button(NONE, "Tick &none", (80, 233, 60, 14))
        .value(COUNT, (148, 236, 338, 9))
        .value(CUT, (14, 253, 472, 9))
        .default(IDOK, "D&ownload...", (346, 272, 78, 16))
        .button(IDCANCEL, "Close", (432, 272, 54, 16))
        .standalone()
}
fn columns(l: Wnd) {
    let r = l.rect();
    let cw = r.right - r.left - scale(20, l.dpi());
    for (n, part) in [(0, 26), (1, 26), (2, 34), (3, 14)] {
        l.send(LVM_SETCOLUMNWIDTH, n, (cw * part / 100) as isize);
    }
}

/// What the user wants to see.
#[derive(Default)]
struct Look {
    /// All of these have to be in the name, the text or the address. In small letters.
    words: Vec<String>,
    category: Option<Category>,
    here: bool,
}
impl Look {
    fn shows(&self, l: &PageLink) -> bool {
        let all = || format!("{}\n{}\n{}", l.file_name, l.text, l.url).to_lowercase();
        !(self.here && l.elsewhere)
            && self.category.is_none_or(|c| c == l.category)
            && (self.words.is_empty() || {
                let t = all();
                self.words.iter().all(|w| t.contains(w))
            })
    }
}
/// "3 of 40 ticked, 12 shown"; ticks that cannot be seen are told, because they count too.
fn count_text(ticks: &[bool], shown: &[usize]) -> String {
    let n = ticks.iter().filter(|t| **t).count();
    let seen = shown.iter().filter(|i| ticks[**i]).count();
    let mut t = format!("{n} of {} ticked", ticks.len());
    if shown.len() < ticks.len() {
        t += &format!(", {} shown", shown.len());
    }
    if seen < n {
        t += &format!(", {} of the ticked not shown", n - seen);
    }
    t
}
/// The picked links as they go on to the question for several files. A login is for its own
/// site only.
fn files(page: &RequestSpec, links: &[PageLink], ticks: &[bool]) -> Vec<File> {
    let site = urls::origin(&page.url);
    let on = links.iter().zip(ticks).filter(|x| *x.1);
    on.map(|(l, _)| File {
        name: l.file_name.clone(),
        handed: None,
        request: RequestSpec {
            url: l.url.clone(),
            referer: Some(page.url.clone()),
            credentials: page
                .credentials
                .clone()
                .filter(|_| urls::origin(&l.url) == site),
            ..Default::default()
        },
    })
    .collect()
}

#[derive(Default)]
struct Links {
    probe: Cell<Option<RequestId>>,
    /// The page the links are of, or that is being read: the address box may say another by now.
    page: RefCell<RequestSpec>,
    /// To be remembered as soon as the server has accepted it.
    keep: RefCell<Option<Credentials>>,
    links: RefCell<Vec<PageLink>>,
    /// Kept here and not in the list, which holds only what the filter lets through.
    ticks: RefCell<Vec<bool>>,
    /// The link in each row.
    shown: RefCell<Vec<usize>>,
    /// Off while the program itself changes the ticks.
    ready: Cell<bool>,
    me: RefCell<Weak<Links>>,
}
impl Links {
    fn enable(&self, w: Wnd, on: bool) {
        for id in [FILTER, CATEGORY, HERE, LIST, ALL, NONE, IDOK] {
            w.item(id).enable(on);
        }
    }
    fn focus(&self, w: Wnd, id: i32) {
        w.post(WM_NEXTDLGCTL, w.item(id).0 as usize, 1);
    }
    /// Shows a text in the place of the list.
    fn message_text(&self, w: Wnd, text: Option<&str>) {
        w.set(MESSAGE, text.unwrap_or(""));
        w.item(MESSAGE).show(text.is_some());
        w.item(LIST).show(text.is_none());
    }
    /// There are no links: says why. With `again` the address can be used.
    fn say(&self, w: Wnd, text: &str, again: bool) {
        self.links.take();
        self.ticks.take();
        self.shown.take();
        self.enable(w, false);
        w.set(READ, "&Read page");
        for id in [NAME, COUNT, CUT] {
            w.set(id, "");
        }
        self.message_text(w, Some(text));
        w.item(URL).enable(again);
        w.item(READ).enable(again);
    }
    /// What the address box asks for.
    fn typed(&self, w: Wnd) {
        let Some(u) = urls::parse_typed(&w.get(URL)).filter(|u| !u.starts_with("ftp:")) else {
            let t = "This is not an http or https address. Check it and try again.";
            message_box(w, TITLE, t, BoxKind::Error);
            w.item(URL).focus();
            return w.select_all(URL);
        };
        let (url, own) = urls::split_login(&u);
        let old = self.page.take();
        let same = urls::origin(&old.url) == urls::origin(&url);
        self.page.replace(RequestSpec {
            url,
            credentials: own.or(old.credentials.filter(|_| same)),
            ..Default::default()
        });
        self.read(w);
    }
    fn read(&self, w: Wnd) {
        if let Some(p) = self.probe.take() {
            app().cancel_probe(p);
        }
        self.say(w, "Reading the page...", false);
        self.focus(w, IDCANCEL);
        let request = self.page.borrow().clone();
        let me = self.me.borrow().clone();
        let id = app().request(
            |req| Command::ReadPage { req, request },
            Box::new(move |r| {
                if let (Some(d), Reply::Page(r)) = (me.upgrade(), r) {
                    d.probe.set(None);
                    if w.exists() {
                        d.done(w, r);
                    }
                }
            }),
        );
        self.probe.set(Some(id));
    }
    fn done(&self, w: Wnd, r: Result<PageLinks, EngineError>) {
        let keep = self.keep.take();
        let p = match r {
            Ok(p) => p,
            Err(e) => {
                self.say(w, &format::sentence(&format::error(&e)), true);
                let login = e == EngineError::AuthRequired;
                w.set(READ, if login { "Log &in..." } else { "Tr&y again" });
                return self.focus(w, READ);
            }
        };
        if let Some(c) = keep {
            let url = self.page.borrow().url.clone();
            super::prompts::save_login(&url, &c);
        }
        if p.links.is_empty() {
            let t = "This page has no links. Links that a page adds by script are not found.";
            self.say(w, t, true);
            w.set(NAME, &p.title);
            return self.focus(w, URL);
        }
        w.set(NAME, &p.title);
        if p.cut {
            let n = p.links.len();
            w.set(
                CUT,
                &format!("Only the first {n} links are listed here. The page may have more."),
            );
        }
        self.ticks.replace(vec![false; p.links.len()]);
        self.links.replace(p.links);
        self.enable(w, true);
        w.item(URL).enable(true);
        w.item(READ).enable(true);
        self.fill(w);
        self.focus(w, LIST);
    }
    fn look(&self, w: Wnd) -> Look {
        let words = w.get(FILTER).to_lowercase();
        Look {
            words: words.split_whitespace().map(str::to_owned).collect(),
            category: w
                .combo_sel(CATEGORY)
                .and_then(|n| format::CATEGORIES.get(n.checked_sub(1)?).copied()),
            here: w.checked(HERE),
        }
    }
    /// Puts in the rows that the filter lets through.
    fn fill(&self, w: Wnd) {
        let look = self.look(w);
        // Copied, so that nothing is borrowed while messages are sent.
        let rows: Vec<(usize, PageLink, bool)> = {
            let (links, ticks) = (self.links.borrow(), self.ticks.borrow());
            let all = links.iter().zip(ticks.iter()).enumerate();
            all.filter(|(_, (l, _))| look.shows(l))
                .map(|(n, (l, t))| (n, l.clone(), *t))
                .collect()
        };
        let l = w.item(LIST);
        self.ready.set(false);
        self.shown.replace(rows.iter().map(|r| r.0).collect());
        set_redraw(l, false);
        l.send(LVM_DELETEALLITEMS, 0, 0);
        l.send(LVM_SETITEMCOUNT, rows.len(), 0);
        for (n, (_, x, on)) in rows.iter().enumerate() {
            let kind = format::category(x.category);
            lv::insert(l, n as i32, &[&x.file_name, &x.text, &x.url, kind]);
            if *on {
                lv::set_checked(l, n as i32, true);
            }
        }
        set_redraw(l, true);
        self.ready.set(true);
        self.message_text(w, rows.is_empty().then_some("No link matches the filter."));
        self.count(w);
    }
    fn count(&self, w: Wnd) {
        let (t, any) = {
            let ticks = self.ticks.borrow();
            (
                count_text(&ticks, &self.shown.borrow()),
                ticks.contains(&true),
            )
        };
        w.set(COUNT, &t);
        w.item(IDOK).enable(any);
    }
    /// Only what is shown.
    fn tick(&self, w: Wnd, on: bool) {
        {
            let mut ticks = self.ticks.borrow_mut();
            for i in self.shown.borrow().iter() {
                ticks[*i] = on;
            }
        }
        self.ready.set(false);
        lv::set_checked(w.item(LIST), -1, on);
        self.ready.set(true);
        self.count(w);
    }
}
impl Dialog for Links {
    fn template(&self) -> Template {
        template()
    }
    fn init(&self, w: Wnd) {
        tone(w, NAME, Tone::Title);
        tone(w, CUT, Tone::Muted);
        w.cue(URL, "https://");
        let mut v = vec!["All"];
        v.extend(format::CATEGORIES.map(format::category));
        w.combo_fill(CATEGORY, &v, 0);
        let l = w.item(LIST);
        lv::style(
            l,
            LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER,
        );
        for (n, t) in ["Name", "Text", "Address", "Category"].iter().enumerate() {
            lv::column(l, n, t, 100, false);
        }
        columns(l);
        let t = "Enter the address of a web page to see what can be downloaded from it.";
        self.say(w, t, true);
        w.item(READ).enable(false);
    }
    fn message(&self, w: Wnd, msg: u32, _: usize, _: isize) -> Option<isize> {
        match msg {
            WM_DPICHANGED => w.post(WM_COLUMNS, 0, 0),
            WM_COLUMNS => columns(w.item(LIST)),
            _ => {}
        }
        None
    }
    fn notify(&self, w: Wnd, h: &NMHDR, lp: isize) -> isize {
        if h.idFrom != LIST as usize || h.code != LVN_ITEMCHANGED || !self.ready.get() {
            return 0;
        }
        let c = unsafe { &*(lp as *const NMLISTVIEW) };
        // Moving through the rows changes them too.
        if (c.uNewState ^ c.uOldState) & LVIS_STATEIMAGEMASK != 0 {
            let at = self.shown.borrow().get(c.iItem as usize).copied();
            if let Some(i) = at {
                self.ticks.borrow_mut()[i] = c.uNewState & LVIS_STATEIMAGEMASK == 2 << 12;
            }
            self.count(w);
        }
        0
    }
    fn timer(&self, w: Wnd, id: usize) {
        if id == TYPED {
            unsafe { KillTimer(w.0, TYPED) };
            if !self.links.borrow().is_empty() {
                self.fill(w);
            }
        }
    }
    fn command(&self, w: Wnd, id: i32, code: u32) {
        // Enter in the address reads it.
        if id == URL && matches!(code, EN_SETFOCUS | EN_KILLFOCUS) {
            let to = if code == EN_SETFOCUS { READ } else { IDOK };
            w.send(DM_SETDEFID, to as usize, 0);
            return;
        }
        // Enter reaches the default button also while it is disabled.
        if !w.item(id).enabled() {
            return;
        }
        match id {
            URL if code == EN_CHANGE => {
                w.set(READ, "&Read page");
                w.item(READ).enable(!w.get(URL).trim().is_empty());
            }
            READ if w.get(READ).starts_with("Log") => {
                let host = urls::host(&self.page.borrow().url);
                let Some((c, keep)) = super::prompts::login(w, &host, None).filter(|_| w.exists())
                else {
                    return;
                };
                self.keep.replace(keep.then(|| c.clone()));
                self.page.borrow_mut().credentials = Some(c);
                self.read(w);
            }
            READ => self.typed(w),
            FILTER if code == EN_CHANGE => w.set_timer(TYPED, 250),
            CATEGORY if code == CBN_SELCHANGE => self.fill(w),
            HERE => self.fill(w),
            ALL => self.tick(w, true),
            NONE => self.tick(w, false),
            IDOK => {
                let v = files(
                    &self.page.borrow(),
                    &self.links.borrow(),
                    &self.ticks.borrow(),
                );
                // This window stays, with its ticks, for the case that something is left out.
                if !v.is_empty() {
                    batch::open_files(v, Show::Front);
                }
            }
            _ => {}
        }
    }
    fn destroyed(&self) {
        if let Some(p) = self.probe.take() {
            app().cancel_probe(p);
        }
    }
}

pub fn open() {
    app().show_window(Key::PageLinks, Show::Front, || {
        let d = Rc::new(Links::default());
        d.me.replace(Rc::downgrade(&d));
        d
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn link(url: &str, text: &str, category: Category, elsewhere: bool) -> PageLink {
        PageLink {
            url: url.into(),
            text: text.into(),
            file_name: urls::guess_name(url),
            category,
            elsewhere,
        }
    }
    fn some() -> Vec<PageLink> {
        vec![
            link(
                "https://a.test/Tide.pdf",
                "Maps",
                Category::Documents,
                false,
            ),
            link("https://a.test:8/x.zip", "", Category::Compressed, true),
            link("https://b.test/tide.zip", "", Category::Compressed, true),
        ]
    }
    #[test]
    fn filters() {
        let v = some();
        let seen = |words: &str, category, here| {
            let words = words.split_whitespace().map(str::to_owned).collect();
            let k = Look {
                words,
                category,
                here,
            };
            let on = v.iter().enumerate().filter(|x| k.shows(x.1));
            on.map(|x| x.0).collect::<Vec<_>>()
        };
        assert_eq!(seen("", None, false), [0, 1, 2]);
        assert_eq!(seen("tide", None, false), [0, 2]);
        assert_eq!(seen("maps tide", None, false), [0]);
        assert_eq!(seen("tide", Some(Category::Compressed), false), [2]);
        assert_eq!(seen("", None, true), [0]);
    }
    #[test]
    fn counts_tell_hidden_ticks() {
        let t = [true, false, true];
        assert_eq!(count_text(&t, &[0, 1, 2]), "2 of 3 ticked");
        assert_eq!(
            count_text(&t, &[0, 1]),
            "2 of 3 ticked, 2 shown, 1 of the ticked not shown"
        );
    }
    #[test]
    fn a_login_stays_on_its_site() {
        let page = RequestSpec {
            url: "https://a.test/list".into(),
            credentials: Some(Credentials {
                user: "me".into(),
                password: Secret("x".into()),
            }),
            ..Default::default()
        };
        let v = files(&page, &some(), &[true, true, false]);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name, "Tide.pdf");
        assert_eq!(v[0].request.referer.as_deref(), Some("https://a.test/list"));
        assert!(v[0].request.credentials.is_some());
        assert!(v[1].request.credentials.is_none(), "another port");
    }
}
