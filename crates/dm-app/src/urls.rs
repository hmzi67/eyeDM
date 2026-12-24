//! Addresses: checking, guessing file names, finding them in text.
use dm_api::{Category, CategoryRule, Credentials, Secret};
use url::Url;

/// Returns the normalised address if it is a usable http, https or ftp one.
pub fn parse(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() || s.len() > 32 * 1024 || s.contains(char::is_whitespace) {
        return None;
    }
    let u = Url::parse(s).ok()?;
    (matches!(u.scheme(), "http" | "https" | "ftp") && u.host_str().is_some_and(|h| !h.is_empty()))
        .then(|| u.into())
}
/// Like `parse`, but accepts "example.com/file.zip" typed without a scheme.
pub fn parse_typed(s: &str) -> Option<String> {
    let t = s.trim();
    parse(t).or_else(|| {
        let host = t.split(['/', '?', '#']).next()?;
        (!t.contains("://") && host.contains('.') && !host.contains('@'))
            .then(|| parse(&format!("https://{t}")))?
    })
}
/// Takes a login written into the address ("https://user:password@host/") out of it, so that
/// it never shows on screen. The part after "#" goes too: it is never sent.
pub fn split_login(s: &str) -> (String, Option<Credentials>) {
    let Ok(mut u) = Url::parse(s) else {
        return (s.into(), None);
    };
    let c = (!u.username().is_empty()).then(|| Credentials {
        user: percent_decode(u.username()),
        password: Secret(percent_decode(u.password().unwrap_or(""))),
    });
    // These fail only for addresses that cannot hold a login.
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.set_fragment(None);
    (u.into(), c)
}
/// The site a login belongs to: the host, with its port when that is unusual.
pub fn host(s: &str) -> String {
    let u = Url::parse(s).ok();
    let h = u.as_ref().and_then(|u| Some((u.host_str()?, u.port())));
    match h {
        Some((h, Some(p))) => format!("{h}:{p}"),
        Some((h, None)) => h.into(),
        None => String::new(),
    }
}

/// "https://host" with the port if it is unusual: what a login is stored for.
pub fn origin(s: &str) -> String {
    let scheme = Url::parse(s).map_or(String::new(), |u| u.scheme().into());
    format!("{scheme}://{}", host(s))
}

/// Name to show until the server tells us the real one.
pub fn guess_name(url: &str) -> String {
    let u = Url::parse(url).ok();
    let seg = u
        .as_ref()
        .and_then(|u| u.path_segments()?.next_back().map(str::to_owned))
        .unwrap_or_default();
    let n = clean_name(&percent_decode(&seg));
    if n.is_empty() {
        "download".into()
    } else {
        n
    }
}
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                o.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}
/// Drops characters Windows does not allow; the engine checks again.
pub fn clean_name(s: &str) -> String {
    let s: String = s
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' | '\u{61c}')
        })
        .map(|c| if "<>:\"|?*".contains(c) { '_' } else { c })
        .collect();
    let s = s.trim_start().trim_end_matches([' ', '.']);
    if is_reserved(s) {
        format!("_{s}")
    } else {
        s.to_owned()
    }
}
/// Device names, which Windows treats specially whatever the extension.
fn is_reserved(name: &str) -> bool {
    let b = name.split('.').next().unwrap_or("").trim_end();
    let b = b.to_uppercase();
    let number = |p| {
        b.strip_prefix(p).is_some_and(|r| {
            let mut c = r.chars();
            matches!(c.next(), Some('1'..='9' | '¹' | '²' | '³')) && c.next().is_none()
        })
    };
    matches!(
        b.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || number("COM")
        || number("LPT")
}
/// Longer names are shortened by the engine.
const LONGEST: usize = 200;
/// Why a typed file name cannot be used, if it cannot.
pub fn name_problem(s: &str) -> Option<&'static str> {
    // The engine would quietly use another name than the one shown, so refuse here whatever it
    // would change.
    if s.trim().is_empty() {
        Some("Enter a file name.")
    } else if is_reserved(s) {
        Some("Windows keeps this name for a device. Choose another file name.")
    } else if s.encode_utf16().count() > LONGEST {
        Some("The file name is too long. Use 200 characters or fewer.")
    } else if s != clean_name(s) {
        Some("The file name has characters Windows does not allow: < > : \" | ? * or a space or dot at the end.")
    } else {
        None
    }
}
pub fn extension(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((a, e)) if !a.is_empty() => e.to_lowercase(),
        _ => String::new(),
    }
}
pub fn category_of(name: &str, rules: &[CategoryRule]) -> Category {
    let e = extension(name);
    rules
        .iter()
        .find(|r| !e.is_empty() && r.extensions.iter().any(|x| x.eq_ignore_ascii_case(&e)))
        .map_or(Category::General, |r| r.category)
}

/// Every distinct http, https or ftp address in a piece of text, in order.
pub fn extract(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut seen = std::collections::HashSet::new();
    let split = |c: char| c.is_whitespace() || "\"'<>`|".contains(c);
    for w in text.split(split) {
        let l = w.to_ascii_lowercase();
        // "sftp://" is another thing.
        let ftp = l.find("ftp://").filter(|n| !l[..*n].ends_with('s'));
        let Some(at) = [l.find("http://"), l.find("https://"), ftp]
            .into_iter()
            .flatten()
            .min()
        else {
            continue;
        };
        let mut s = w[at..].trim_end_matches(['.', ',', ';', '!']);
        // Drop a closing bracket only if it was opened outside the address.
        while let Some(t) = s.strip_suffix([')', ']', '}']) {
            if s.contains(['(', '[', '{']) {
                break;
            }
            s = t;
        }
        if let Some(u) = parse(s) {
            if seen.insert(u.clone()) {
                out.push(u);
            }
        }
    }
    out
}
/// Every distinct magnet address in a piece of text, in order. The engine checks them.
pub fn magnets(text: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for w in text.split(|c: char| c.is_whitespace() || "\"'<>`|".contains(c)) {
        let at = w.to_ascii_lowercase().find("magnet:?");
        if let Some(m) = at.map(|n| &w[n..]).filter(|m| !out.iter().any(|o| o == m)) {
            out.push(m.into());
        }
    }
    out
}
/// The page of a YouTube video, as docs/VIDEO.md writes it, for any address of one, and the address
/// of a stream's playlist (HLS, DASH) as it is. What is there is never what the user wants to save.
pub fn video_page(url: &str) -> Option<String> {
    let u = Url::parse(url).ok()?;
    if !matches!(u.scheme(), "http" | "https") {
        return None;
    }
    let stream = u.path().to_ascii_lowercase();
    // yt-dlp is not given logins, so one with a login stays a file.
    if (stream.ends_with(".m3u8") || stream.ends_with(".mpd")) && u.username().is_empty() {
        return Some(split_login(url).0);
    }
    if u.port().is_some() {
        return None;
    }
    let h = u.host_str()?;
    let path: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    let id = match (h, path.as_slice()) {
        ("youtu.be", [id]) => id.to_string(),
        ("youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com", ["watch"]) => {
            u.query_pairs().find(|p| p.0 == "v")?.1.into_owned()
        }
        (
            "youtube.com" | "www.youtube.com" | "m.youtube.com" | "www.youtube-nocookie.com",
            ["shorts" | "embed" | "live", id],
        ) => id.to_string(),
        _ => return None,
    };
    let ok = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    // Embedded playlists and channels have these words in the place of the video.
    (id.len() == 11 && id.bytes().all(ok) && id != "videoseries" && id != "live_stream")
        .then(|| format!("https://www.youtube.com/watch?v={id}"))
}
/// Is this the address of a YouTube playlist, and not of one video in it?
pub fn is_video_list(url: &str) -> bool {
    let u = Url::parse(url).ok().filter(|u| u.port().is_none());
    u.is_some_and(|u| {
        matches!(u.scheme(), "http" | "https")
            && matches!(
                u.host_str(),
                Some("youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com")
            )
            && u.path().trim_end_matches('/') == "/playlist"
            && u.query_pairs().any(|(k, v)| k == "list" && !v.is_empty())
    })
}
/// Clipboard text that is exactly one address.
pub fn single(text: &str) -> Option<String> {
    let t = text.trim();
    (t.len() < 8192).then(|| parse(t)).flatten()
}
/// The magnet link, if the text is nothing but one.
pub fn magnet(text: &str) -> Option<String> {
    let t = text.trim();
    let mut all = magnets(t);
    all.pop().filter(|m| m == t && t.len() < 8192)
}
/// Clipboard monitoring offers only files of a type the user has set up, videos and torrents.
pub fn worth_offering(text: &str, rules: &[CategoryRule]) -> Option<String> {
    if let Some(m) = magnet(text) {
        return Some(m);
    }
    let u = single(text)?;
    let known = category_of(&guess_name(&u), rules) != Category::General;
    (known || video_page(&u).is_some() || is_video_list(&u)).then_some(u)
}

/// File types as people type them: "zip, *.rar .7z".
pub fn extensions(s: &str) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    for e in s.split([' ', ',', ';', '\r', '\n', '\t']) {
        let e = e.trim_start_matches(['*', '.']).to_lowercase();
        if !e.is_empty() && !v.contains(&e) {
            v.push(e);
        }
    }
    v
}

/// Accepts a host or a pattern, and picks the host out of a pasted address.
pub fn site(s: &str) -> Option<String> {
    let s = s.trim().to_lowercase();
    let s = s.split_once("://").map_or(s.as_str(), |x| x.1);
    let s = s.split(['/', '?', '#']).next().unwrap_or("");
    let ok = |c: char| c.is_alphanumeric() || ".-*:[]_".contains(c);
    (!s.is_empty() && s.chars().all(ok)).then(|| s.to_owned())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LoginField {
    User,
    Password,
}
impl LoginField {
    pub fn pick<T>(self, user: T, password: T) -> T {
        if self == LoginField::User {
            user
        } else {
            password
        }
    }
}
/// What the engine would refuse, checked while the window is still there to correct it.
pub fn login_problem(user: &str, password: &str) -> Option<(LoginField, &'static str)> {
    use LoginField::*;
    let odd = |s: &str| s.len() > 1024 || s.contains(char::is_control);
    if user.is_empty() {
        Some((User, "Enter the user name."))
    } else if user.contains(':') {
        Some((User, "A user name cannot contain a colon (:)."))
    } else if odd(user) {
        Some((User, "This user name cannot be used."))
    } else if odd(password) {
        Some((Password, "This password cannot be used."))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_file_types() {
        let v = extensions("zip, *.RAR;.7z\n\tzip *. ");
        assert_eq!(v, ["zip", "rar", "7z"]);
    }
    #[test]
    fn site_patterns() {
        assert_eq!(site(" *.Example.com ").as_deref(), Some("*.example.com"));
        assert_eq!(site("https://a.test/x?y").as_deref(), Some("a.test"));
        assert_eq!(site("a b"), None);
        assert_eq!(site(""), None);
    }
    #[test]
    fn logins_the_engine_would_refuse() {
        let at = |u, p| login_problem(u, p).map(|x| x.0);
        assert_eq!(at("me@x", "a:b "), None);
        assert_eq!(at("me", ""), None);
        let long = "u".repeat(1025);
        for u in ["", "a:b", "a\nb", &long] {
            assert_eq!(at(u, "p"), Some(LoginField::User), "{u}");
        }
        assert_eq!(at("me", "a\tb"), Some(LoginField::Password));
    }
    #[test]
    fn origin_keeps_the_scheme_and_unusual_port() {
        assert_eq!(origin("https://u:p@A.test/x?y"), "https://a.test");
        assert_eq!(origin("http://a.test:8080/x"), "http://a.test:8080");
    }
    fn rules() -> Vec<CategoryRule> {
        vec![CategoryRule {
            category: Category::Compressed,
            extensions: vec!["zip".into(), "7Z".into()],
            dir: "C:\\x".into(),
        }]
    }
    #[test]
    fn schemes() {
        assert!(parse("https://a.test/x").is_some());
        assert_eq!(parse("FTP://a.test/x").as_deref(), Some("ftp://a.test/x"));
        for s in [
            "",
            "sftp://a/x",
            "ftp://",
            "javascript:alert(1)",
            "file:///c:/x",
            "a b",
            "http://",
            "x",
        ] {
            assert_eq!(parse(s), None, "{s}");
        }
        assert_eq!(
            parse_typed("example.com/a.zip").as_deref(),
            Some("https://example.com/a.zip")
        );
        assert_eq!(parse_typed("hello"), None);
        assert!(parse_typed("ftp://example.com/a").is_some());
    }
    #[test]
    fn names() {
        assert_eq!(guess_name("http://a/b/My%20File.zip?x=1"), "My File.zip");
        assert_eq!(guess_name("http://a/"), "download");
        assert_eq!(guess_name("http://a/..%2f..%5cevil.exe"), "evil.exe");
        assert_eq!(guess_name("http://a/a%3Ab."), "a_b");
        assert_eq!(guess_name("http://a/%E2%80%AEgpj.exe"), "gpj.exe");
        assert_eq!(guess_name("http://a/%4"), "%4");
        assert!(name_problem("a?.zip").is_some() && name_problem("..").is_some());
        assert!(name_problem("ok.zip").is_none() && name_problem("console.txt").is_none());
        assert!(name_problem("con.txt").is_some() && name_problem("LPT1").is_some());
        assert!(name_problem(&"a".repeat(201)).is_some());
        assert_eq!(guess_name("http://a/nul.txt"), "_nul.txt");
    }
    #[test]
    fn logins_leave_the_address() {
        let (u, c) = split_login("https://me%40x:p%3Aw@a.test:81/f.zip?q=1#part");
        assert_eq!(u, "https://a.test:81/f.zip?q=1");
        let c = c.unwrap();
        assert_eq!((c.user.as_str(), c.password.0.as_str()), ("me@x", "p:w"));
        let (u, c) = split_login("https://a.test/f@b.zip");
        assert_eq!(u, "https://a.test/f@b.zip");
        assert!(c.is_none());
        assert_eq!(split_login("https://:pw@a.test/").0, "https://a.test/");
        assert_eq!(host("http://a.test:80/"), "a.test");
        assert_eq!(host("http://a.test:8080/"), "a.test:8080");
    }
    #[test]
    fn categories() {
        assert_eq!(category_of("A.ZIP", &rules()), Category::Compressed);
        assert_eq!(category_of("a.7z", &rules()), Category::Compressed);
        assert_eq!(category_of("zip", &rules()), Category::General);
        assert_eq!(category_of(".zip", &rules()), Category::General);
    }
    #[test]
    fn extraction() {
        let t = "See http://a.test/1.zip, (https://a.test/2.zip) and <a href=\"http://a.test/3_(x).zip\">\n\
                 http://a.test/1.zip ftp://a.test/5 sftp://no/ nothttp HTTPS://A.test/4";
        assert_eq!(
            extract(t),
            [
                "http://a.test/1.zip",
                "https://a.test/2.zip",
                "http://a.test/3_(x).zip",
                "ftp://a.test/5",
                "https://a.test/4"
            ]
        );
        assert!(extract("nothing here").is_empty());
    }
    #[test]
    fn clipboard_logic() {
        assert_eq!(
            single("  https://a.test/x \r\n").as_deref(),
            Some("https://a.test/x")
        );
        assert_eq!(single("text https://a.test/x"), None);
        assert!(worth_offering("https://a.test/x.zip", &rules()).is_some());
        for t in [
            "see https://a.test/x.zip",
            "sftp://a.test/x.zip",
            "https://a.test/x.zip https://a.test/y.zip",
            "",
        ] {
            assert_eq!(worth_offering(t, &rules()), None, "{t}");
        }
        assert!(worth_offering("https://me:pw@a.test/x.zip", &rules()).is_some());
        assert!(worth_offering("https://a.test/page.html", &rules()).is_none());
        assert!(worth_offering("https://youtu.be/aqz-KE-bpKQ", &rules()).is_some());
        assert!(worth_offering("https://www.youtube.com/", &rules()).is_none());
    }
    #[test]
    fn magnet_addresses() {
        let t = "See <a href=\"magnet:?xt=urn:btih:1&dn=a\"> or MAGNET:?xt=2\nmagnet:?xt=urn:btih:1&dn=a magnet";
        assert_eq!(magnets(t), ["magnet:?xt=urn:btih:1&dn=a", "MAGNET:?xt=2"]);
        assert!(extract(t).is_empty());
        let one = "magnet:?xt=urn:btih:1&tr=https://t.test/a.zip";
        assert_eq!(magnet(&format!(" {one}\n")).as_deref(), Some(one));
        assert_eq!(worth_offering(one, &[]).as_deref(), Some(one));
        assert_eq!(magnet(&format!("see {one}")), None);
    }

    #[test]
    fn videos() {
        for s in [
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
            "http://youtube.com/watch?app=desktop&v=aqz-KE-bpKQ&list=PL1&t=30s#x",
            "https://m.youtube.com/watch/?v=aqz-KE-bpKQ",
            "https://youtu.be/aqz-KE-bpKQ?si=abc",
            "https://www.youtube.com/shorts/aqz-KE-bpKQ",
            "https://www.youtube.com/live/aqz-KE-bpKQ?si=abc",
            "https://www.youtube-nocookie.com/embed/aqz-KE-bpKQ?rel=0",
        ] {
            let want = "https://www.youtube.com/watch?v=aqz-KE-bpKQ";
            assert_eq!(video_page(s).as_deref(), Some(want), "{s}");
        }
        let stream = "http://a.test:81/Live/x.M3U8?token=1";
        assert_eq!(video_page(stream).as_deref(), Some(stream));
        for s in [
            "https://me:pw@a.test/x.m3u8",
            "https://a.test/m3u8",
            "https://www.youtube.com/",
            "https://www.youtube.com/watch",
            "https://www.youtube.com/watch?v=short",
            "https://www.youtube.com/watch?v=aqz-KE-bpK%22",
            "https://www.youtube.com/playlist?list=PL1",
            "https://www.youtube.com/@channel/videos",
            "https://www.youtube.com/embed/videoseries?list=PL1",
            "https://www.youtube.com/embed/live_stream?channel=UC1",
            "https://youtube.com.evil.test/watch?v=aqz-KE-bpKQ",
            "https://notyoutube.com/watch?v=aqz-KE-bpKQ",
            "ftp://youtu.be/aqz-KE-bpKQ",
            "youtu.be",
        ] {
            assert_eq!(video_page(s), None, "{s}");
            assert_eq!(is_video_list(s), s.contains("/playlist?"), "{s}");
        }
        assert!(!is_video_list(
            "https://www.youtube.com/watch?v=aqz-KE-bpKQ&list=PL1"
        ));
        assert!(!is_video_list("https://evil.test/playlist?list=PL1"));
    }
}
