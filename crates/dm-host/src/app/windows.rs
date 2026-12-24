//! The program is found by its hidden window, and the message goes there as WM_COPYDATA.
use super::*;
use std::os::windows::ffi::OsStrExt;
use std::ptr::null;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::DataExchange::COPYDATASTRUCT;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Installed as Tidepull.exe; Windows does not mind the case.
pub fn program(me: &Path) -> Option<PathBuf> {
    Some(me.with_file_name("Tidepull.exe"))
}

/// The hidden window of the running program.
pub fn find(dir: &Path) -> Option<HWND> {
    let (class, title) = (wide(HIDDEN_CLASS), wide(instance_name(dir)));
    let h = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
    (!h.is_null()).then_some(h)
}

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

/// None = no answer in time, or the window has gone.
pub fn send(h: HWND, bytes: &[u8], limit: Duration) -> Option<isize> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        // The browser in front has started us; this passes the right to come to the front on.
        AllowSetForegroundWindow(pid);
        let c = COPYDATASTRUCT {
            dwData: MAGIC,
            cbData: bytes.len() as u32,
            lpData: bytes.as_ptr() as *mut _,
        };
        let mut r = 0;
        let ok = SendMessageTimeoutW(
            h,
            WM_COPYDATA,
            0,
            &c as *const _ as isize,
            SMTO_ABORTIFHUNG,
            limit.as_millis() as u32,
            &mut r,
        );
        (ok != 0).then_some(r as isize)
    }
}

/// Only fixed words and our own paths: nothing the browser said.
fn command_line(exe: &Path, dev: &Dev) -> String {
    let mut c = format!("\"{}\" --minimized", exe.display());
    if dev.quiet {
        c += " --no-shell --no-clipboard";
    }
    if let Some(d) = &dev.data_dir {
        let d = d.display().to_string();
        c += &format!(" --data-dir \"{}\"", d.trim_end_matches('\\'));
    }
    c
}

/// The program must go on when the browser closes, so it leaves the browser's job if it can.
/// It gets none of our handles, or the browser would wait for it to close them.
pub fn start(exe: &Path, dev: &Dev) -> Result<(), Problem> {
    let command = command_line(exe, dev);
    let dir = wide(exe.parent().unwrap_or(Path::new("")));
    let exe = wide(exe);
    for flags in [CREATE_BREAKAWAY_FROM_JOB, 0] {
        let mut line = wide(&command);
        unsafe {
            let mut si: STARTUPINFOW = std::mem::zeroed();
            si.cb = size_of::<STARTUPINFOW>() as u32;
            let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
            let ok = CreateProcessW(
                exe.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                0,
                flags | CREATE_DEFAULT_ERROR_MODE,
                null(),
                dir.as_ptr(),
                &si,
                &mut pi,
            );
            if ok != 0 {
                CloseHandle(pi.hThread);
                CloseHandle(pi.hProcess);
                return Ok(());
            }
        }
    }
    Err(Problem::NoAnswer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::System::StationsAndDesktops::*;
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    #[test]
    fn command_lines() {
        let exe = Path::new("C:\\Program Files\\T\\Tidepull.exe");
        assert_eq!(
            command_line(exe, &Dev::default()),
            "\"C:\\Program Files\\T\\Tidepull.exe\" --minimized"
        );
        let dev: Dev = serde_json::from_str(r#"{"data_dir":"D:\\x y\\","quiet":true}"#).unwrap();
        assert!(command_line(exe, &dev)
            .ends_with("--minimized --no-shell --no-clipboard --data-dir \"D:\\x y\""));
    }
    /// Is not ready for a long time, and hangs when it gets a message after that.
    unsafe extern "system" fn slow(h: HWND, m: u32, w: usize, l: isize) -> isize {
        if m == WM_COPYDATA {
            let born = GetWindowLongPtrW(h, GWLP_USERDATA) as u64;
            if GetTickCount64() - born > 8500 {
                std::thread::sleep(Duration::from_secs(20));
            }
            return 0;
        }
        DefWindowProcW(h, m, w, l)
    }
    #[test]
    fn answers_within_ten_seconds() {
        let dir = std::env::temp_dir().join(format!("tidepull-host-test-{}", std::process::id()));
        let desk = wide(dir.file_name().unwrap());
        let title = wide(instance_name(&dir));
        let enter = move || unsafe {
            let d = CreateDesktopW(desk.as_ptr(), null(), null(), 0, GENERIC_ALL, null());
            assert!(!d.is_null() && SetThreadDesktop(d) != 0);
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let there = enter.clone();
        std::thread::spawn(move || unsafe {
            there();
            let class = wide(HIDDEN_CLASS);
            let mut c: WNDCLASSW = std::mem::zeroed();
            c.lpfnWndProc = Some(slow);
            c.lpszClassName = class.as_ptr();
            assert!(RegisterClassW(&c) != 0);
            let z = std::ptr::null_mut();
            let (c, t) = (class.as_ptr(), title.as_ptr());
            let h = CreateWindowExW(0, c, t, WS_POPUP, 0, 0, 0, 0, z, z, z, null());
            SetWindowLongPtrW(h, GWLP_USERDATA, GetTickCount64() as isize);
            tx.send(()).unwrap();
            let mut m: MSG = std::mem::zeroed();
            while GetMessageW(&mut m, z, 0, 0) > 0 {
                DispatchMessageW(&m);
            }
        });
        rx.recv().unwrap();
        // Where the first thread of a test has no window, it may change its desktop.
        let took = std::thread::spawn(move || {
            enter();
            let p = Place {
                exe: "Q:\\none\\Tidepull.exe".into(),
                dev: Dev {
                    data_dir: Some(dir),
                    quiet: true,
                },
            };
            let t0 = Instant::now();
            assert_eq!(forward_to(p, b"{}"), Err(Problem::NoAnswer));
            t0.elapsed()
        });
        let took = took.join().unwrap();
        assert!(took <= Duration::from_secs(10), "{took:?}");
        assert!(took > Duration::from_secs(8), "gave up early: {took:?}");
    }
    #[test]
    fn a_window_that_has_gone_does_not_answer() {
        assert_eq!(send(1 as HWND, b"{}", LIMIT), None);
    }
}
