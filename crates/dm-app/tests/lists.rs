//! Playlists, the links of a page and live recordings in the real windows, with the simulated
//! engine.
mod rig;

use rig::{shown, until, wide, Rig};
use serde_json::json;
use std::ptr::{null, null_mut};
use std::time::Duration;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const PLAYLIST: &str = "Download a playlist";
const LINKS: &str = "Links of a page";
const BATCH: &str = "Add several downloads";
const OPEN_LIST: usize = 1007;
const OPEN_LINKS: usize = 1008;
/// The same in both windows.
const URL: i32 = 10;
const READ: i32 = 11;
const NAME: i32 = 12;

fn rig() -> Rig {
    let mut r = Rig::new();
    r.extra = "--mock";
    r.start();
    r
}
fn windows(r: &Rig, end: &str) -> Vec<HWND> {
    let v = r.windows().into_iter();
    v.filter(|(_, t)| t.ends_with(end)).map(|x| x.0).collect()
}
fn window(r: &Rig, end: &str) -> HWND {
    until(end, || windows(r, end).pop())
}
fn item(w: HWND, id: i32) -> HWND {
    let h = unsafe { GetDlgItem(w, id) };
    assert!(!h.is_null());
    h
}
fn on(w: HWND, id: i32) -> bool {
    unsafe { IsWindowEnabled(item(w, id)) != 0 }
}
fn get(w: HWND, id: i32) -> String {
    let mut b = [0u16; 600];
    let n = unsafe { SendMessageW(item(w, id), WM_GETTEXT, b.len(), b.as_mut_ptr() as isize) };
    String::from_utf16_lossy(&b[..n as usize])
}
fn set(w: HWND, id: i32, s: &str) {
    unsafe { SendMessageW(item(w, id), WM_SETTEXT, 0, wide(s).as_ptr() as isize) };
}
fn press(w: HWND, id: i32) {
    unsafe { PostMessageW(w, WM_COMMAND, id as usize, 0) };
}
fn choose(w: HWND, id: i32, n: usize) {
    unsafe {
        SendMessageW(item(w, id), CB_SETCURSEL, n, 0);
        PostMessageW(
            w,
            WM_COMMAND,
            id as usize | (CBN_SELCHANGE as usize) << 16,
            0,
        );
    }
}
fn says(w: HWND, id: i32, what: &str) {
    until(what, || get(w, id).starts_with(what).then_some(()));
}
fn open(r: &Rig, command: usize, title: &str) -> HWND {
    unsafe { PostMessageW(r.main(), WM_COMMAND, command, 0) };
    window(r, title)
}
fn read(w: HWND, url: &str) {
    until("address", || on(w, URL).then_some(()));
    set(w, URL, url);
    until("button", || on(w, READ).then_some(()));
    press(w, READ);
}
/// Rows in the main window.
fn rows(r: &Rig) -> isize {
    unsafe {
        let l = FindWindowExW(r.main(), null_mut(), wide("SysListView32").as_ptr(), null());
        SendMessageW(l, LVM_GETITEMCOUNT, 0, 0)
    }
}

mod list {
    pub const LIST: i32 = 13;
    pub const MESSAGE: i32 = 14;
    pub const UPDATE: i32 = 15;
    pub const ALL: i32 = 16;
    pub const NONE: i32 = 17;
    pub const COUNT: i32 = 18;
    pub const CUT: i32 = 19;
    pub const QUALITY: i32 = 20;
    pub const FOLDER: i32 = 21;
}

#[test]
fn a_playlist_from_its_address_to_the_list() {
    use list::*;
    let r = rig();
    r.launch("https://www.youtube.com/playlist?list=PL123");
    let w = window(&r, PLAYLIST);
    says(w, COUNT, "5 of 5 ticked");
    assert_eq!(get(w, NAME), "Coast & harbour");
    assert!(shown(item(w, LIST)) && !shown(item(w, MESSAGE)));
    assert_eq!(get(w, CUT), "");
    // The same address again brings no second window.
    r.launch("https://www.youtube.com/playlist?list=PL123");
    assert_eq!(windows(&r, PLAYLIST).len(), 1);

    press(w, NONE);
    says(w, COUNT, "0 of 5 ticked");
    until("no button", || (!on(w, IDOK)).then_some(()));
    press(w, IDOK);
    press(w, ALL);
    says(w, COUNT, "5 of 5 ticked");
    assert!(get(w, FOLDER).ends_with("Video"));
    choose(w, QUALITY, 5);
    until("other folder", || {
        get(w, FOLDER).ends_with("Music").then_some(())
    });

    // Refused: all is as it was, to try again.
    let good = get(w, FOLDER);
    set(w, FOLDER, r"C:\refuse");
    press(w, IDOK);
    let other = || windows(&r, PLAYLIST).into_iter().find(|h| *h != w);
    let b = until("message", other);
    unsafe { PostMessageW(b, WM_CLOSE, 0, 0) };
    until("end", || other().is_none().then_some(()));
    until("button", || on(w, IDOK).then_some(()));
    assert_eq!(get(w, COUNT), "5 of 5 ticked");
    assert_eq!(rows(&r), 13);
    set(w, FOLDER, &good);
    press(w, IDOK);
    until("end", || windows(&r, PLAYLIST).is_empty().then_some(()));
    until("rows", || (rows(&r) == 18).then_some(()));
}

#[test]
fn problems_with_a_playlist() {
    use list::*;
    let r = rig();
    let w = open(&r, OPEN_LIST, PLAYLIST);
    assert!(!on(w, READ) && !on(w, IDOK));
    read(w, "https://v.test/gone");
    until("again", || (get(w, READ) == "Tr&y again").then_some(()));
    assert!(on(w, URL) && !on(w, IDOK) && !shown(item(w, UPDATE)));
    read(w, "https://v.test/outdated");
    until("offer", || shown(item(w, UPDATE)).then_some(()));
    press(w, UPDATE);
    says(w, MESSAGE, "Updating");
    // After it the list is read by itself.
    says(w, COUNT, "5 of 5 ticked");
    // An address without a scheme, and a list that is too long.
    read(w, "v.test/long");
    says(w, COUNT, "500 of 500 ticked");
    says(w, CUT, "Only the first 500 videos");

    // Closed while it reads: the answer finds nobody.
    read(w, "https://v.test/a");
    says(w, MESSAGE, "Reading the list");
    press(w, IDCANCEL);
    until("end", || windows(&r, PLAYLIST).is_empty().then_some(()));
    std::thread::sleep(Duration::from_millis(2000));
    assert!(windows(&r, PLAYLIST).is_empty());
    assert_eq!(rows(&r), 13);
}

#[test]
fn playlists_among_many_links() {
    let r = rig();
    let add = |v: &[&str]| r.add(v.iter().map(|u| json!({"url": u})).collect());
    let list = "https://www.youtube.com/playlist?list=PL123";
    add(&[list, "https://f.test/1.zip", "https://f.test/2.zip"]);
    let w = window(&r, BATCH);
    says(w, 19, "2 of 2 ticked");
    says(w, 21, "1 playlist left out");
    press(w, IDCANCEL);
    until("end", || windows(&r, BATCH).is_empty().then_some(()));
    add(&[list, list]);
    window(&r, PLAYLIST);
    assert!(windows(&r, BATCH).is_empty());
}

#[test]
fn links_of_a_page() {
    const FILTER: i32 = 13;
    const CATEGORY: i32 = 14;
    const HERE: i32 = 15;
    const LIST: i32 = 16;
    const MESSAGE: i32 = 17;
    const ALL: i32 = 18;
    const COUNT: i32 = 20;
    const CUT: i32 = 21;
    let r = rig();
    let w = open(&r, OPEN_LINKS, LINKS);
    read(w, "https://a.test/empty");
    says(w, MESSAGE, "This page has no links");
    read(w, "https://a.test/notfound");
    until("again", || (get(w, READ) == "Tr&y again").then_some(()));

    read(w, "https://a.test/auth");
    until("login", || (get(w, READ) == "Log &in...").then_some(()));
    press(w, READ);
    let l = window(&r, "Login needed");
    set(l, 13, "me");
    set(l, 14, "secret");
    press(l, IDOK);
    says(w, COUNT, "0 of 6 ticked");
    assert_eq!(get(w, NAME), "Harbour museum: downloads");
    until("no button", || (!on(w, IDOK)).then_some(()));

    let count = |t: &str| until(t, || (get(w, COUNT) == t).then_some(()));
    set(w, FILTER, "PHOTOS");
    count("0 of 6 ticked, 2 shown");
    press(w, ALL);
    count("2 of 6 ticked, 2 shown");
    // Ticks outlive the filter.
    set(w, FILTER, "nothing like it");
    count("2 of 6 ticked, 0 shown, 2 of the ticked not shown");
    until("message", || shown(item(w, MESSAGE)).then_some(()));
    assert!(!shown(item(w, LIST)));
    set(w, FILTER, "");
    count("2 of 6 ticked");
    until("list", || shown(item(w, LIST)).then_some(()));
    unsafe { SendMessageW(item(w, HERE), BM_SETCHECK, 1, 0) };
    press(w, HERE);
    count("2 of 6 ticked, 4 shown, 1 of the ticked not shown");
    unsafe { SendMessageW(item(w, HERE), BM_SETCHECK, 0, 0) };
    press(w, HERE);
    count("2 of 6 ticked");
    choose(w, CATEGORY, 2);
    until("filter by category", || {
        get(w, COUNT).contains(" shown").then_some(())
    });
    press(w, IDOK);
    let b = window(&r, BATCH);
    says(b, 19, "2 of 2 ticked");
    press(b, IDCANCEL);
    until("end", || windows(&r, BATCH).is_empty().then_some(()));

    choose(w, CATEGORY, 0);
    read(w, "https://a.test/long");
    says(w, COUNT, "0 of 5000 ticked");
    says(w, CUT, "Only the first 5000 links");
}

#[test]
fn a_live_recording_is_ended_and_kept() {
    let r = rig();
    let page = json!({"url": "https://v.test/onair", "title": "x"});
    r.message(&json!({"v": 1, "type": "video", "page": page}));
    let w = window(&r, "Download a video");
    until("qualities", || on(w, IDOK).then_some(()));
    assert_eq!(get(w, 18), "Live broadcast");
    assert_eq!(get(w, 19), "Recorded until it ends or you stop it");
    press(w, IDOK);
    let p = window(&r, ".mp4");
    until("recording", || {
        let t = get(p, 23);
        (t.ends_with(" recorded") && !t.starts_with("0 ") && get(p, 13) == "&Stop").then_some(())
    });
    press(p, 13);
    // Says that it ends for good.
    press(window(&r, "Stop"), IDYES);
    window(&r, "Download complete");
}

#[test]
fn a_torrent_from_its_magnet_link() {
    const TORRENT: &str = "Download a torrent";
    const MESSAGE: i32 = 12;
    const RETRY: i32 = 13;
    const NONE: i32 = 15;
    const COUNT: i32 = 16;
    const FOLDER: i32 = 17;
    let r = rig();
    let add = |link: &str| {
        let a = open(&r, 1001, "Add a link");
        set(a, URL, link);
        until("button", || on(a, IDOK).then_some(()));
        press(a, IDOK);
        let w = window(&r, TORRENT);
        until("end", || windows(&r, "Add a link").is_empty().then_some(()));
        w
    };
    let closed = || until("end", || windows(&r, TORRENT).is_empty().then_some(()));
    // Looked for as long as the window is open.
    let w = add("magnet:?xt=urn:btih:nobody");
    says(w, MESSAGE, "Looking for others");
    assert!(!on(w, IDOK) && !shown(item(w, RETRY)));
    press(w, IDCANCEL);
    closed();
    let w = add("magnet:?xt=urn:btih:broken");
    says(w, MESSAGE, "This is not a torrent");
    until("again", || on(w, RETRY).then_some(()));
    press(w, IDCANCEL);
    closed();

    let w = add("magnet:?xt=urn:btih:1&dn=x");
    says(w, COUNT, "3 of 3 ticked, 850");
    assert_eq!(get(w, 10), "Harbour film");
    assert!(get(w, FOLDER).ends_with("Video"));
    press(w, NONE);
    says(w, COUNT, "0 of 3 ticked");
    until("no button", || (!on(w, IDOK)).then_some(()));
    press(w, 14);
    says(w, COUNT, "3 of 3 ticked");
    press(w, IDOK);
    closed();
    until("row", || (rows(&r) == 14).then_some(()));
    window(&r, "Harbour film");
}
