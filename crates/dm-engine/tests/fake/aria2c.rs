//! A stand-in for aria2c in the tests. Like the real one (1.37.0) it reads what to do from stdin,
//! prints a line about each second, keeps notes beside its files and goes on from them.
//! `script.json` beside it says how to behave; `calls.log` lists how it was called.
#[allow(dead_code)]
mod content;
use content::content;
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::exit;
use std::time::Duration;

fn say(s: String) {
    let mut o = std::io::stdout();
    let _ = writeln!(o, "{s}");
    let _ = o.flush();
}
fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn main() {
    let home = std::env::current_exe().unwrap();
    let home = home.parent().unwrap();
    let script = fs::read(home.join("script.json")).unwrap();
    let script: Value = serde_json::from_slice(&script).unwrap();
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut lines = input.lines();
    let what = lines.next().unwrap().to_string();
    let from_input: Vec<String> = lines.map(str::to_string).collect();
    let call = json!({"what": what, "args": args, "options": from_input});
    let mut log = OpenOptions::new();
    log.create(true).append(true);
    let mut log = log.open(home.join("calls.log")).unwrap();
    log.write_all(format!("{call}\n").as_bytes()).unwrap();
    for o in &from_input {
        args.push(format!("--{}", o.strip_prefix(' ').expect("an option")));
    }
    let option = |name: &str| {
        let mut v = args.iter().filter_map(|a| a.strip_prefix("--"));
        v.find_map(|a| a.strip_prefix(name)?.strip_prefix('='))
    };
    let on = |name: &str| option(name) == Some("true");

    // Held as long as this process lives. Two in one folder must never happen.
    let name = std::env::current_dir().unwrap();
    let name: String = name
        .to_string_lossy()
        .replace(|c: char| !c.is_alphanumeric(), "_");
    fs::create_dir_all(home.join("locks")).unwrap();
    let mut o = OpenOptions::new();
    o.create(true).write(true).truncate(false);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::share_mode(&mut o, 0);
    let guard = o.open(home.join("locks").join(name));
    let guard = guard.ok().filter(|f| cfg!(windows) || f.try_lock().is_ok());
    let guard = guard.unwrap_or_else(|| exit(99));

    if let Some(code) = script["exit"].as_i64() {
        eprintln!("errorCode={code} http://tracker.example/SECRET");
        exit(code as i32);
    }
    let tick = script["tick"].as_u64().unwrap_or(20);
    if on("bt-metadata-only") {
        assert!(what.starts_with("magnet:?") && on("bt-save-metadata"));
        // Until it is killed.
        loop {
            if script["nobody"] != true {
                break;
            }
            say("[#008813 0B/0B CN:0 SD:0 DL:0B]".into());
            sleep(tick);
        }
        let ext = if cfg!(windows) {
            "torrent__temp"
        } else {
            "torrent"
        };
        let hash = &what["magnet:?xt=urn:btih:".len()..][..40];
        fs::copy(home.join("offered.torrent"), format!("{hash}.{ext}")).unwrap();
        return;
    }

    // ---- the download ----
    assert!(Path::new(&what).is_file(), "{what}");
    let top = script["name"].as_str().unwrap();
    let files: Vec<(String, u64)> = serde_json::from_value(script["files"].clone()).unwrap();
    let single = script["single"] == true;
    let path = |rel: &str| match single {
        true => PathBuf::from(top),
        false => Path::new(top).join(rel),
    };
    let chosen: Option<Vec<usize>> =
        option("select-file").map(|s| s.split(',').map(|n| n.parse().unwrap()).collect());
    let wanted = |n: usize| chosen.as_ref().is_none_or(|c| c.contains(&(n + 1)));
    let notes = PathBuf::from(format!("{top}.aria2"));
    let mut have: u64 = 0;
    if let Ok(n) = fs::read_to_string(&notes) {
        have = n.parse().unwrap();
    } else if Path::new(top).exists() && !on("allow-overwrite") {
        eprintln!("errorCode=13 File already exists");
        exit(13);
    }
    if on("check-integrity") {
        // As far as it is right.
        have = 0;
        for (n, (rel, size)) in files.iter().enumerate().filter(|(n, _)| wanted(*n)) {
            let _ = n;
            let is = fs::read(path(rel)).unwrap_or_default();
            let should = content(rel, *size);
            let good = is.iter().zip(&should).take_while(|(a, b)| a == b).count() as u64;
            have += good;
            if good < *size {
                break;
            }
        }
        say(format!(
            "[#008813 0B/9B(0%) CN:0] [Checksum:#008813 {have}B/9B(0%)]"
        ));
    }
    let total: u64 = files
        .iter()
        .enumerate()
        .filter(|(n, _)| wanted(*n))
        .map(|(_, f)| f.1)
        .sum();
    let step = script["step"].as_u64().unwrap_or(1 << 20);
    let limit = option("max-overall-download-limit").map(|n| n.parse::<u64>().unwrap());
    let step = limit.map_or(step, |n| step.min(n * tick / 1000).max(1));
    let stop_at = script["stall_at"].as_u64().unwrap_or(u64::MAX);
    let break_at = script["break_at"].as_u64().unwrap_or(u64::MAX);
    let mut at = 0;
    for (n, (rel, size)) in files.iter().enumerate() {
        let p = path(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        let mut f = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&p)
            .unwrap();
        if !wanted(n) {
            // A piece reaches into the neighbours.
            f.write_all(b"??").unwrap();
            continue;
        }
        let data = content(rel, *size);
        while have < at + size {
            let from = have - at;
            let to = (from + step).min(*size);
            f.seek(SeekFrom::Start(from)).unwrap();
            f.write_all(&data[from as usize..to as usize]).unwrap();
            have += to - from;
            // Never half written, also when it is killed right now.
            let new = format!("{top}.aria2__temp");
            fs::write(&new, have.to_string()).unwrap();
            fs::rename(&new, &notes).unwrap();
            say(" *** Download Progress Summary as of Thu Dec 24 09:00:00 2026 ***".into());
            let rate = (to - from) * 1000 / tick;
            say(format!(
                "[#008813 {have}B/{total}B(12%) CN:3 SD:1 DL:{rate}B ETA:14s]"
            ));
            say(format!("FILE: {}", p.display()));
            sleep(tick);
            if have >= break_at && !home.join("broken").exists() {
                fs::write(home.join("broken"), "").unwrap();
                exit(6);
            }
            loop {
                if have < stop_at {
                    break;
                }
                say(format!("[#008813 {have}B/{total}B(12%) CN:0 SD:0 DL:0B]"));
                sleep(tick);
            }
        }
        at += size;
    }
    say("[#008813 SEED(0.0) CN:4 SD:0]".into());
    for (n, (rel, _)) in files.iter().enumerate() {
        if !wanted(n) {
            let _ = fs::remove_file(path(rel));
        }
    }
    if chosen.is_none() {
        let _ = fs::remove_file(&notes);
    }
    drop(guard);
}
