//! yt-dlp for the Mac as a folder: the single file unpacks itself at each start, which takes many
//! seconds. EyeDM.app has it as an archive, for a program in there could not be updated without
//! breaking the app's signature. In the tools folder it is `yt-dlp-VERSION/`, and `yt-dlp` a link
//! into it. The project's folder cannot update itself, so that is done here too.
use crate::util::{disk_err, hex, lock};
use dm_api::EngineError;
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

const PROGRAM: &str = "yt-dlp_macos";

/// "2026.12.12" as numbers, or `None` for anything else.
fn version(s: &str) -> Option<Vec<u32>> {
    let v = s.split('.').map(|n| {
        let digits = !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| n.parse().ok()).flatten()
    });
    v.collect::<Option<Vec<u32>>>().filter(|v| v.len() >= 3)
}

/// The version `link` leads to, if it is one of ours.
fn installed(link: &Path) -> Option<Vec<u32>> {
    let to = fs::read_link(link).ok()?;
    let dir = to.parent()?.to_str()?.strip_prefix("yt-dlp-")?;
    version(dir)
}

/// Puts the archive that came with the app into `tools`, if there is no yt-dlp or an older one
/// of ours. A yt-dlp that the user put there stays.
pub fn seed(resources: &Path, tools: &Path) -> io::Result<()> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = lock(&ONE);
    let Ok(all) = fs::read_dir(resources) else {
        return Ok(());
    };
    let found = all.flatten().find_map(|e| {
        let name = e.file_name().into_string().ok()?;
        let v = name.strip_prefix("yt-dlp-")?.strip_suffix(".zip")?;
        version(v).map(|n| (e.path(), v.to_owned(), n))
    });
    let Some((zip, name, new)) = found else {
        return Ok(());
    };
    let link = tools.join("yt-dlp");
    if link.exists() && installed(&link).is_none_or(|old| old >= new) {
        return Ok(());
    }
    place(&zip, &name, tools)
}

/// Unpacks `zip` and makes it the one that is used. Nothing may be running from an older one.
fn place(zip: &Path, version: &str, tools: &Path) -> io::Result<()> {
    fs::create_dir_all(tools)?;
    let name = format!("yt-dlp-{version}");
    let (new, dir) = (tools.join(format!("{name}.new")), tools.join(&name));
    crate::store::remove_dir(&new)?;
    let done = Command::new("/usr/bin/ditto")
        .args(["-x", "-k", "--noqtn"])
        .args([zip, &new])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let whole = done.as_ref().is_ok_and(|s| s.success()) && new.join(PROGRAM).is_file();
    if !whole {
        let _ = crate::store::remove_dir(&new);
        done?;
        return Err(io::Error::other("yt-dlp could not be unpacked"));
    }
    crate::store::remove_dir(&dir)?;
    fs::rename(&new, &dir)?;
    let link = tools.join("yt-dlp.new");
    crate::store::remove_if_there(&link)?;
    std::os::unix::fs::symlink(Path::new(&name).join(PROGRAM), &link)?;
    fs::rename(&link, tools.join("yt-dlp"))?;
    for e in fs::read_dir(tools)?.flatten() {
        let old = e.file_name();
        let v = old.to_str().and_then(|n| n.strip_prefix("yt-dlp-"));
        let v = v.map(|v| v.strip_suffix(".new").unwrap_or(v));
        if old != *name && v.and_then(self::version).is_some() {
            // Only room is lost if it stays.
            let _ = crate::store::remove_dir(&e.path());
        }
    }
    Ok(())
}

/// Is it a yt-dlp in a folder, which cannot update itself?
pub fn is_folder(exe: &Path) -> bool {
    exe.with_file_name("_internal").is_dir()
}

const PAGE: &str = "https://github.com/yt-dlp/yt-dlp/releases";

/// Gets the newest one. `curl` runs the system's program with these arguments in `dir` and gives
/// what it says.
pub fn update(
    link: &Path,
    dir: &Path,
    curl: &dyn Fn(&[&str]) -> Result<String, EngineError>,
) -> Result<(), EngineError> {
    let bad = |s: &str| EngineError::Io(s.into());
    let at = curl(&["-I", "-o", "head", "-w", "%{url_effective}", &latest()])?;
    let name = at.trim().rsplit('/').next().unwrap_or_default();
    let new = version(name).ok_or_else(|| bad("no version of yt-dlp was found"))?;
    if installed(link).is_some_and(|old| old >= new) {
        return Ok(());
    }
    let from = format!("{PAGE}/download/{name}");
    curl(&["-o", "sums", &format!("{from}/SHA2-256SUMS")])?;
    curl(&["-o", "zip", &format!("{from}/{PROGRAM}.zip")])?;
    let zip: PathBuf = dir.join("zip");
    let sums = fs::read_to_string(dir.join("sums")).map_err(|e| disk_err(&e))?;
    let all = fs::read(&zip).map_err(|e| disk_err(&e))?;
    if !listed(&sums, &hex(&Sha256::digest(all))) {
        return Err(bad("the new yt-dlp did not arrive intact"));
    }
    let tools = link.parent().ok_or_else(|| bad("no tools folder"))?;
    place(&zip, name, tools).map_err(|e| disk_err(&e))
}

fn latest() -> String {
    format!("{PAGE}/latest")
}

fn listed(sums: &str, sha: &str) -> bool {
    let zip = format!("{PROGRAM}.zip");
    sums.lines().any(|l| {
        let mut w = l.split_whitespace();
        w.next() == Some(sha) && w.next() == Some(&zip)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::testutil::TempDir;

    /// An archive with a program that says its version.
    fn archive(root: &Path, dir: &Path, v: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let from = root.join("from");
        fs::create_dir_all(from.join("_internal")).unwrap();
        fs::write(from.join("_internal/lib"), v).unwrap();
        fs::write(from.join(PROGRAM), format!("#!/bin/sh\necho {v}\n")).unwrap();
        fs::set_permissions(from.join(PROGRAM), fs::Permissions::from_mode(0o755)).unwrap();
        fs::create_dir_all(dir).unwrap();
        let zip = dir.join(format!("yt-dlp-{v}.zip"));
        let mut c = Command::new("/usr/bin/ditto");
        assert!(c
            .args(["-c", "-k"])
            .args([&from, &zip])
            .status()
            .unwrap()
            .success());
        zip
    }
    fn says(tools: &Path) -> String {
        let o = Command::new(tools.join("yt-dlp")).output().unwrap();
        String::from_utf8(o.stdout).unwrap().trim().into()
    }

    #[test]
    fn comes_with_the_app_and_never_goes_back() {
        let d = TempDir::new();
        let (root, tools) = (d.path(), d.path().join("tools"));
        seed(&root.join("nothing"), &tools).unwrap();
        assert!(!tools.exists());
        for (app, has) in [
            ("2026.2.3", "2026.2.3"),
            ("2026.12.1", "2026.12.1"),
            ("2026.3.9", "2026.12.1"),
        ] {
            let res = root.join(app);
            archive(root, &res, app);
            seed(&res, &tools).unwrap();
            assert_eq!(says(&tools), has);
            assert_eq!(fs::read_dir(&tools).unwrap().count(), 2);
        }
        // Lost, and damaged.
        fs::remove_dir_all(tools.join("yt-dlp-2026.12.1")).unwrap();
        seed(&root.join("2026.3.9"), &tools).unwrap();
        assert_eq!(says(&tools), "2026.3.9");
        let broken = root.join("broken");
        fs::create_dir(&broken).unwrap();
        fs::write(broken.join("yt-dlp-2027.1.1.zip"), "half").unwrap();
        assert!(seed(&broken, &tools).is_err());
        assert_eq!(says(&tools), "2026.3.9");
        // The user's own.
        fs::remove_file(tools.join("yt-dlp")).unwrap();
        fs::write(tools.join("yt-dlp"), "mine").unwrap();
        seed(&root.join("2026.12.1"), &tools).unwrap();
        assert_eq!(fs::read(tools.join("yt-dlp")).unwrap(), b"mine");
    }

    #[test]
    fn an_update_must_be_what_the_project_lists() {
        let d = TempDir::new();
        let (root, tools, work) = (d.path(), d.path().join("tools"), d.path().join("work"));
        fs::create_dir(&work).unwrap();
        archive(root, &root.join("app"), "2026.2.3");
        seed(&root.join("app"), &tools).unwrap();
        let zip = fs::read(archive(root, &root.join("new"), "2026.4.5")).unwrap();
        let sha = hex(&Sha256::digest(&zip));
        let go = |sums: String| {
            let curl = |a: &[&str]| {
                let url = *a.last().unwrap();
                match url.rsplit('/').next().unwrap() {
                    "latest" => return Ok(format!("{PAGE}/tag/2026.4.5")),
                    "SHA2-256SUMS" => fs::write(work.join("sums"), &sums).unwrap(),
                    _ => fs::write(work.join("zip"), &zip).unwrap(),
                }
                assert!(url.contains("/download/2026.4.5/"));
                Ok(String::new())
            };
            update(&tools.join("yt-dlp"), &work, &curl)
        };
        assert!(go(format!("{sha}  yt-dlp_macos\n")).is_err());
        assert!(go(format!("{}  yt-dlp_macos.zip\n", "0".repeat(64))).is_err());
        assert_eq!(says(&tools), "2026.2.3");
        go(format!("{sha}  yt-dlp_macos.zip\n")).unwrap();
        assert_eq!(says(&tools), "2026.4.5");
    }
}
