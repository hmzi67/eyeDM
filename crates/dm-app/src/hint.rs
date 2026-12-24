//! What the browser knows about a file it hands over.
use crate::urls;
use dm_api::browser::Item;
use dm_api::ProbeInfo;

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
    use dm_api::{Category, RequestSpec};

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
}
