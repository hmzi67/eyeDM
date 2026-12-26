//! Downloads handed over by the browser add-on, through its host. Nothing here starts one: each
//! message only leads to a window in which the user decides.
use super::handed::Handed;
use super::{batch, file_info, main_window, refresh, tray, video};
use crate::app::app;
pub use crate::hint::Hint;
use crate::urls;
use crate::win32::dialog::Show;
use dm_api::browser::{left_to_it, parse, Item, Message, REFUSED, TAKEN};
use dm_api::VideoPage;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// More windows than this at once would only bury the user; the rest wait.
const MAX_WINDOWS: usize = 10;
const MAX_WAITING: usize = 2000;

enum Todo {
    Open,
    One(batch::File, Hint),
    Several(Vec<batch::File>),
    Video(VideoPage),
}
thread_local! {
    static INBOX: RefCell<VecDeque<Todo>> = const { RefCell::new(VecDeque::new()) };
    static WINDOWS: Cell<usize> = const { Cell::new(0) };
}

/// Held by every window that another program has caused.
pub struct Token(());
impl Token {
    pub fn new() -> Self {
        WINDOWS.set(WINDOWS.get() + 1);
        Token(())
    }
}
impl Drop for Token {
    fn drop(&mut self) {
        WINDOWS.set(WINDOWS.get() - 1);
    }
}

fn weight(t: &Todo) -> usize {
    match t {
        Todo::Several(v) => v.len(),
        _ => 1,
    }
}
fn full(more: usize) -> bool {
    let now: usize = INBOX.with_borrow(|q| q.iter().map(weight).sum());
    now + file_info::waiting() + more > MAX_WAITING
}
/// Is there still room for one more window that the user has not asked for here?
pub fn room() -> bool {
    WINDOWS.get() < MAX_WINDOWS
}
/// The answer to one message. Windows come later, so that the browser is not kept waiting.
pub fn take(bytes: &[u8]) -> isize {
    let todo = match parse(bytes) {
        None => return REFUSED,
        Some(Message::Ping) => return TAKEN,
        Some(Message::Open) => Todo::Open,
        Some(Message::Video(_)) if full(1) => return REFUSED,
        Some(Message::Video(p)) => Todo::Video(p),
        Some(Message::Add(v)) if left_to_it(&v) => return REFUSED,
        Some(Message::Add(mut v)) => {
            if full(v.len()) {
                return REFUSED;
            }
            match v.pop() {
                Some(i) if v.is_empty() => {
                    let h = Hint::new(&i);
                    Todo::One(file(i), h)
                }
                last => Todo::Several(v.into_iter().chain(last).map(file).collect()),
            }
        }
    };
    INBOX.with_borrow_mut(|q| q.push_back(todo));
    app().hidden.post(tray::WM_BROWSER, 0, 0);
    TAKEN
}
/// Opens what there is room for. Called for every message and regularly.
pub fn show_waiting() {
    // The main window needs no room and does not wait for others to be closed.
    let open = INBOX.with_borrow_mut(|q| {
        let n = q.len();
        q.retain(|t| !matches!(t, Todo::Open));
        n != q.len()
    });
    if open && !app().quitting.get() {
        main_window::show();
    }
    while !app().quitting.get() && room() {
        // Showing one may pump messages, so no borrow is held then.
        let Some(t) = INBOX.with_borrow_mut(|q| q.pop_front()) else {
            return;
        };
        match t {
            Todo::Open => main_window::show(),
            Todo::One(f, h) => {
                if let Some((f, h)) = refresh::offer(f, h) {
                    file_info::add_request(f.request, h, Show::Guarded, f.handed);
                }
            }
            Todo::Several(v) => batch::open_files(v, Show::Guarded),
            Todo::Video(p) => video::open(p, Show::Guarded),
        }
    }
}
fn file(i: Item) -> batch::File {
    let name = Hint::new(&i).name;
    let mut request = i.request;
    let (url, login) = urls::split_login(&request.url);
    request.credentials = login;
    request.url = url;
    let name = name.unwrap_or_else(|| urls::guess_name(&request.url));
    batch::File {
        handed: Some(Handed::new(&request, &name)),
        name,
        request,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_are_counted() {
        let a = Token::new();
        let b = Token::new();
        assert_eq!(WINDOWS.get(), 2);
        drop((a, b));
        assert_eq!(WINDOWS.get(), 0);
    }
}
