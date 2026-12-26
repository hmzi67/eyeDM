//! The engine and the browser's messages, for the Mac app in `mac/`. A few C functions that
//! take and give JSON; the header is `mac/eyedm.h`.
#![cfg(target_os = "macos")]

mod browsers;
mod core;
mod listen;

// Plain logic of the Windows app that is the same here.
#[allow(dead_code)]
#[path = "../../dm-app/src/format.rs"]
mod format;
#[allow(dead_code)]
#[path = "../../dm-app/src/hint.rs"]
mod hint;
#[allow(dead_code)]
#[path = "../../dm-app/src/model.rs"]
mod model;
#[allow(dead_code)]
#[path = "../../dm-app/src/urls.rs"]
mod urls;

/// What those files want of the Windows module of the same name.
mod win32 {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct LocalTime {
        pub year: u16,
        pub month: u8,
        pub day: u8,
        pub hour: u8,
        pub minute: u8,
    }
    pub fn local_time(unix_ms: i64) -> LocalTime {
        // SAFETY: plain data, and a call that only writes to it.
        let t = unsafe {
            let mut t: libc::tm = std::mem::zeroed();
            libc::localtime_r(&(unix_ms / 1000), &mut t);
            t
        };
        LocalTime {
            year: (t.tm_year + 1900) as u16,
            month: (t.tm_mon + 1) as u8,
            day: t.tm_mday as u8,
            hour: t.tm_hour as u8,
            minute: t.tm_min as u8,
        }
    }
}

use crate::core::Core;
use serde_json::{json, Value};
use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

static CORE: OnceLock<Arc<Core>> = OnceLock::new();

/// A panic must not cross into Swift. Null then, or for nothing to say.
fn answer(f: impl FnOnce() -> Option<Value>) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(f))
        .ok()
        .flatten()
        .and_then(|v| CString::new(v.to_string()).ok())
        .map_or(std::ptr::null_mut(), CString::into_raw)
}
/// # Safety
/// Null or a NUL-terminated string.
unsafe fn text(p: *const c_char) -> Option<String> {
    (!p.is_null()).then(|| CStr::from_ptr(p).to_string_lossy().into_owned())
}

/// Moves the folder from when the app was called Tidepull, unless there is a new one.
fn take_over(old: &Path, new: &Path) -> std::io::Result<()> {
    if old.is_dir() && !new.exists() {
        std::fs::rename(old, new)?;
    }
    Ok(())
}

/// Nothing to do when it does not run from an app, as in tests.
fn connect(data: &Path) -> std::io::Result<()> {
    let me = std::env::current_exe()?;
    let bundle = me.ancestors().nth(3);
    match (
        bundle.filter(|b| b.extension() == Some("app".as_ref())),
        data.parent(),
    ) {
        (Some(bundle), Some(support)) => browsers::connect(support, bundle, data),
        _ => Ok(()),
    }
}

/// Starts everything; once per run, and not on the main thread: it reads the disk and perhaps the
/// keychain. `wake` is called from any thread when `tp_drain` has something new.
/// Gives `{"error": ...}` or the first state.
///
/// # Safety
/// `data_dir` is null for the usual folder, or a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn tp_start(data_dir: *const c_char, wake: extern "C" fn()) -> *mut c_char {
    // Only a Rust `main` does this by itself.
    libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    let dir = text(data_dir).map(PathBuf::from);
    let usual = dir.is_none();
    answer(|| {
        let dir = match dir {
            Some(d) => d,
            None => {
                let d = dm_api::browser::default_data_dir();
                let old = d.with_file_name("Tidepull");
                if let Err(e) = take_over(&old, &d) {
                    // Going on would show an empty list and hide the old one for good.
                    let e = format!("The folder {} could not be renamed: {e}", old.display());
                    return Some(json!({ "error": e }));
                }
                d
            }
        };
        Some(match Core::start(dir.clone(), Arc::new(move || wake())) {
            Ok(c) => {
                let mut state = c.state();
                // Not for a trial with a folder of its own: the browsers go on with the real one.
                if let Some(Err(e)) = usual.then(|| connect(&dir)) {
                    let e = format!("Your browsers could not be told about EyeDM: {e}");
                    state["link"] = state["link"].as_str().map_or(e, Into::into).into();
                }
                let _ = CORE.set(c);
                state
            }
            Err(_) if listen::elsewhere(&dir, !std::env::args().any(|a| a == "--minimized")) => {
                json!({ "elsewhere": true })
            }
            Err(e) => json!({ "error": e }),
        })
    })
}

/// Everything new since the last call, or null.
#[no_mangle]
pub extern "C" fn tp_drain() -> *mut c_char {
    answer(|| CORE.get()?.drain())
}

/// What moves in the running downloads.
#[no_mangle]
pub extern "C" fn tp_progress() -> *mut c_char {
    answer(|| Some(CORE.get()?.progress()))
}

/// Does one thing for the user. False: it was not understood.
///
/// # Safety
/// `command` is a NUL-terminated string.
#[no_mangle]
pub unsafe extern "C" fn tp_do(command: *const c_char) -> bool {
    let command = text(command).unwrap_or_default();
    catch_unwind(AssertUnwindSafe(|| {
        CORE.get().is_some_and(|c| c.command(&command))
    }))
    .unwrap_or(false)
}

/// Saves and stops; takes up to some 15 s.
#[no_mangle]
pub extern "C" fn tp_shutdown() {
    let _ = catch_unwind(|| {
        if let Some(c) = CORE.get() {
            c.shutdown()
        }
    });
}

/// # Safety
/// `p` came from one of the functions above, and is not used again.
#[no_mangle]
pub unsafe extern "C" fn tp_free(p: *mut c_char) {
    if !p.is_null() {
        drop(CString::from_raw(p));
    }
}

#[cfg(test)]
mod tests {
    use super::take_over;
    use std::fs;

    #[test]
    fn the_old_folder_is_taken_over_once() {
        let root = std::env::temp_dir().join(format!("eyedm-move-{}", std::process::id()));
        let (old, new) = (root.join("Tidepull"), root.join("EyeDM"));
        fs::create_dir_all(&root).unwrap();
        take_over(&old, &new).unwrap();
        assert!(!new.exists());

        fs::create_dir(&old).unwrap();
        fs::write(old.join("queues.json"), "mine").unwrap();
        take_over(&old, &new).unwrap();
        assert!(!old.exists());
        assert_eq!(fs::read(new.join("queues.json")).unwrap(), b"mine");

        // Both there: neither is touched.
        fs::create_dir(&old).unwrap();
        take_over(&old, &new).unwrap();
        assert!(old.exists() && new.join("queues.json").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
