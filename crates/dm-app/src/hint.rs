//! What the browser knows about a file it hands over.
use crate::{format, urls};
use dm_api::browser::Item;
use dm_api::{DownloadInfo, ProbeInfo};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hint {
    /// Usable as it is.
    pub name: Option<String>,
    pub size: Option<u64>,
}
impl Hint {
    pub fn new(i: &Item) -> Hint {
        let usable = |s: &String| urls::name_problem(s).is_none();
        let given = i.file_name.as_deref().map(urls::clean_name);
        let given = given.filter(usable);
        let guess = urls::guess_name(&i.request.url);
        let mime = i.mime.as_deref().and_then(extension_of);
        let name = given.clone().unwrap_or_else(|| guess.clone());
        let name = match mime {
            Some(e) if urls::extension(&name).is_empty() => format!("{name}.{e}"),
            _ => name,
        };
        Hint {
            name: (given.is_some() || name != guess)
                .then_some(name)
                .filter(usable),
            size: i.size,
        }
    }
    /// The name to suggest once the server has answered. One the server itself gave comes
    /// first, but the browser knows more than the mere address says.
    pub fn better_than(&self, p: &ProbeInfo) -> String {
        match &self.name {
            Some(n) if p.file_name == urls::guess_name(&p.final_url) => n.clone(),
            _ => p.file_name.clone(),
        }
    }
}
/// How sure it is, before asking the server, that a link leads to the file we want.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Match {
    /// The size is right. Links often work only once, so the server is not asked first.
    Sure,
    /// The name is right and one of the sizes is unknown.
    Maybe,
    No,
}
pub fn matches(i: &DownloadInfo, h: &Hint) -> Match {
    let same = |n: &String| n.eq_ignore_ascii_case(&i.file_name);
    match (i.size, h.size) {
        (Some(a), Some(b)) if a == b => Match::Sure,
        (Some(_), Some(_)) => Match::No,
        _ if h.name.as_ref().is_some_and(same) => Match::Maybe,
        _ => Match::No,
    }
}
/// Why the file behind a new link is not the one we have a part of.
pub fn problem(i: &DownloadInfo, p: &ProbeInfo) -> Option<String> {
    let what = match (i.size, p.size) {
        _ if i.downloaded == 0 => return None,
        (Some(a), Some(b)) if a != b => format!(
            "This link leads to another file: {} instead of {}.",
            format::size(b),
            format::size(a)
        ),
        (Some(_), None) => "The server behind this link does not tell the size of the file.".into(),
        _ if !p.resumable => "The server behind this link cannot continue a download.".into(),
        _ => return None,
    };
    Some(format!("{what} Nothing was changed."))
}

/// For names without one. Only types that say clearly what the file is.
fn extension_of(mime: &str) -> Option<&'static str> {
    let m = mime.split(';').next()?.trim().to_ascii_lowercase();
    Some(match m.as_str() {
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        "video/quicktime" => "mov",
        "audio/mpeg" | "audio/mp3" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/ogg" => "ogg",
        "audio/wav" | "audio/x-wav" => "wav",
        "audio/flac" | "audio/x-flac" => "flac",
        "application/pdf" => "pdf",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/x-7z-compressed" => "7z",
        "application/gzip" => "gz",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use dm_api::{Category, RequestSpec, Status};

    fn hint(url: &str, name: Option<&str>, mime: Option<&str>) -> Hint {
        Hint::new(&Item {
            request: RequestSpec {
                url: url.into(),
                ..Default::default()
            },
            file_name: name.map(Into::into),
            mime: mime.map(Into::into),
            size: None,
        })
    }
    fn name(url: &str, name: Option<&str>, mime: Option<&str>) -> Option<String> {
        hint(url, name, mime).name
    }
    #[test]
    fn names_from_the_browser() {
        let u = "http://a.test/get?id=1";
        assert_eq!(name(u, Some("x.zip"), None).as_deref(), Some("x.zip"));
        let path = "C:\\Users\\me\\Downloads\\x.zip";
        assert_eq!(name(u, Some(path), None).as_deref(), Some("x.zip"));
        assert_eq!(
            name(u, Some("../../CON.txt"), None).as_deref(),
            Some("_CON.txt")
        );
        assert_eq!(name(u, Some(".."), None), None);
        assert_eq!(name(u, Some(&"x".repeat(300)), None), None);
        assert_eq!(name(u, None, None), None);
        let v = "http://a.test/videoplayback?x";
        let mp4 = Some("video/mp4; codecs=x");
        assert_eq!(name(v, None, mp4).as_deref(), Some("videoplayback.mp4"));
        assert_eq!(name(v, Some("a.bin"), mp4).as_deref(), Some("a.bin"));
        assert_eq!(name("http://a.test/a.zip", None, mp4), None);
    }
    #[test]
    fn whose_name_wins() {
        let p = |url: &str, name: &str| ProbeInfo {
            final_url: url.into(),
            file_name: name.into(),
            size: None,
            resumable: true,
            category: Category::General,
            suggested_dir: "C:\\".into(),
        };
        let h = hint("http://a.test/get", Some("page.zip"), None);
        // The server named it.
        let named = p("http://a.test/get", "server.zip");
        assert_eq!(h.better_than(&named), "server.zip");
        // Only the address did.
        let bare = p("http://b.test/raw", "raw");
        assert_eq!(h.better_than(&bare), "page.zip");
        assert_eq!(Hint::default().better_than(&bare), "raw");
    }
    fn sized(name: &str, size: Option<u64>) -> Hint {
        Hint {
            name: Some(name.into()),
            size,
        }
    }
    #[test]
    fn which_browser_download_is_meant() {
        use crate::model::tests::info;
        let i = info(1, "a.zip", Some(100), Status::Stopped);
        assert_eq!(matches(&i, &sized("other.zip", Some(100))), Match::Sure);
        assert_eq!(matches(&i, &sized("a.zip", Some(101))), Match::No);
        assert_eq!(matches(&i, &sized("A.zip", None)), Match::Maybe);
        assert_eq!(matches(&i, &sized("b.zip", None)), Match::No);
        assert_eq!(matches(&i, &Hint::default()), Match::No);
        let i = info(1, "a.zip", None, Status::Stopped);
        assert_eq!(matches(&i, &sized("a.zip", Some(5))), Match::Maybe);
    }
    #[test]
    fn links_to_something_else() {
        use crate::model::tests::info;
        let p = |size, resumable| ProbeInfo {
            final_url: "http://a.test/".into(),
            file_name: "a".into(),
            size,
            resumable,
            category: Category::General,
            suggested_dir: "C:\\".into(),
        };
        let mut i = info(1, "a.zip", Some(100), Status::Stopped);
        assert_eq!(problem(&i, &p(Some(7), true)), None);
        i.downloaded = 50;
        assert_eq!(problem(&i, &p(Some(100), true)), None);
        assert!(problem(&i, &p(Some(7), true)).unwrap().contains("another"));
        assert!(problem(&i, &p(None, true)).is_some());
        assert!(problem(&i, &p(Some(100), false)).is_some());
    }
}
