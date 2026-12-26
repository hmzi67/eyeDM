//! Tells the browsers of this user where the add-on's host is, so that nobody has to install
//! anything beside the app. At every start: a browser may have been added, or the app moved.
use serde_json::json;
use std::io;
use std::path::Path;

const HOST: &str = "com.eyedm.host";
const ADDON: &str = "chrome-extension://clpjlmjhljigfionkipgjlipjngpiggg/";
/// Their folders in ~/Library/Application Support.
const BROWSERS: [&str; 4] = [
    "Google/Chrome",
    "Microsoft Edge",
    "BraveSoftware/Brave-Browser",
    "Chromium",
];

/// `bundle` is EyeDM.app and `data` our own folder, which gets the add-on: browsers load it from
/// a folder and cannot look into an app.
pub fn connect(support: &Path, bundle: &Path, data: &Path) -> io::Result<()> {
    let from = bundle.join("Contents/Resources/extension");
    let to = data.join("extension");
    if !same(&from, &to) {
        let new = data.join("extension.new");
        remove(&new)?;
        copy(&from, &new)?;
        remove(&to)?;
        std::fs::rename(&new, &to)?;
    }
    let host = json!({
        "name": HOST,
        "description": "Hands downloads to EyeDM",
        "path": bundle.join("Contents/MacOS/eyedm-host"),
        "type": "stdio",
        "allowed_origins": [ADDON],
    });
    let host = serde_json::to_vec_pretty(&host)?;
    for b in BROWSERS.map(|b| support.join(b)) {
        // A folder for a browser that is not there would only be litter.
        if !b.is_dir() {
            continue;
        }
        let dir = b.join("NativeMessagingHosts");
        let file = dir.join(format!("{HOST}.json"));
        if std::fs::read(&file).is_ok_and(|old| old == host) {
            continue;
        }
        std::fs::create_dir_all(&dir)?;
        // The browser may read it at any moment.
        let new = dir.join(format!("{HOST}.new"));
        std::fs::write(&new, &host)?;
        std::fs::rename(&new, &file)?;
    }
    Ok(())
}

fn names(dir: &Path) -> io::Result<Vec<std::ffi::OsString>> {
    let mut v = std::fs::read_dir(dir)?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<io::Result<Vec<_>>>()?;
    v.sort();
    Ok(v)
}
fn same(a: &Path, b: &Path) -> bool {
    match (names(a), names(b)) {
        (Ok(x), Ok(y)) => x == y && x.iter().all(|n| same(&a.join(n), &b.join(n))),
        (Err(_), Err(_)) => {
            matches!((std::fs::read(a), std::fs::read(b)), (Ok(x), Ok(y)) if x == y)
        }
        _ => false,
    }
}
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    if !from.is_dir() {
        // Only what is in it: not the mark that macOS gives to downloads.
        return std::fs::write(to, std::fs::read(from)?);
    }
    std::fs::create_dir_all(to)?;
    for n in names(from)? {
        copy(&from.join(&n), &to.join(&n))?;
    }
    Ok(())
}
fn remove(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn browsers_learn_of_the_app_and_of_its_new_place() {
        let root = std::env::temp_dir().join(format!("eyedm-browsers-{}", std::process::id()));
        let (support, data) = (root.join("Support"), root.join("Support/EyeDM"));
        let chrome = support.join("Google/Chrome");
        fs::create_dir_all(&chrome).unwrap();
        fs::create_dir_all(&data).unwrap();
        let app = |name: &str, version: &str| {
            let app = root.join(name).join("EyeDM.app");
            let ext = app.join("Contents/Resources/extension");
            fs::create_dir_all(ext.join("lib")).unwrap();
            fs::write(ext.join("manifest.json"), version).unwrap();
            fs::write(ext.join("lib").join(version), "x").unwrap();
            app
        };
        let file = chrome.join("NativeMessagingHosts/com.eyedm.host.json");
        let path = || {
            let v: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            v["path"].as_str().unwrap().to_owned()
        };

        let first = app("first", "1");
        connect(&support, &first, &data).unwrap();
        assert!(path().ends_with("first/EyeDM.app/Contents/MacOS/eyedm-host"));
        assert!(data.join("extension/lib/1").is_file());
        assert!(!support.join("Microsoft Edge").exists());

        let made = fs::metadata(&file).unwrap().modified().unwrap();
        connect(&support, &first, &data).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), made);

        // Updated, moved, and another browser is there now.
        fs::create_dir_all(support.join("Microsoft Edge")).unwrap();
        connect(&support, &app("second", "2"), &data).unwrap();
        assert!(path().contains("/second/"));
        assert!(support
            .join("Microsoft Edge/NativeMessagingHosts/com.eyedm.host.json")
            .is_file());
        assert!(data.join("extension/lib/2").is_file());
        assert!(!data.join("extension/lib/1").exists());
        fs::remove_dir_all(&root).unwrap();
    }
}
