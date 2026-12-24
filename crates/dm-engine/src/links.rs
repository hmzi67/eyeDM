//! Reads one page and lists what it links to: the site grabber. It follows no links.
use crate::http::{self, Browser, HttpError, Request};
use crate::state::Env;
use crate::{filename, settings};
use dm_api::{Credentials, EngineError, PageLink, PageLinks, Settings};
use std::collections::HashSet;
use std::io::Read;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use url::Url;

const MAX_PAGE: u64 = 8 << 20;
const MAX_LINKS: usize = 5000;
const MAX_TEXT: usize = 200;

pub fn read(
    env: &Env,
    agent: &ureq::Agent,
    url: &Url,
    referer: Option<&str>,
    own: Option<&Credentials>,
    browser: &Browser,
    cancel: &Arc<AtomicBool>,
) -> Result<PageLinks, EngineError> {
    if url.scheme() == "ftp" {
        return Err(EngineError::UnsupportedScheme);
    }
    let r = http::send(
        agent,
        &Request {
            url,
            referer,
            browser,
            range: None,
            if_range: None,
            own,
            saved: &|u: &Url| env.saved(u),
            logins: &env.logins,
            cancel,
        },
    )
    .map_err(|e| match e {
        HttpError::Transient(e) | HttpError::Fatal(e) => e,
        HttpError::ProxyAuth => EngineError::Http { status: 407 },
    })?;
    match r.head.status {
        200 if r.head.encoded => {
            return Err(EngineError::Protocol("unexpected Content-Encoding".into()))
        }
        200 => {}
        401 => return Err(EngineError::AuthRequired),
        status => return Err(EngineError::Http { status }),
    }
    let mut page = Vec::new();
    r.body
        .take(MAX_PAGE)
        .read_to_end(&mut page)
        .map_err(http::body_error)?;
    Ok(find(
        &filename::latin1_or_utf8(&page),
        &r.url,
        &env.settings(),
    ))
}

fn find(html: &str, page: &Url, s: &Settings) -> PageLinks {
    let mut out = PageLinks {
        title: String::new(),
        links: vec![],
        cut: html.len() as u64 >= MAX_PAGE,
    };
    let mut base = page.clone();
    let mut seen = HashSet::from([bare(page.clone())]);
    let mut rest = html;
    while let Some((tag, after)) = next_tag(rest) {
        rest = after;
        let address = match tag.name.as_str() {
            // Their content is not markup.
            "script" | "style" => {
                rest = past(rest, &format!("</{}", tag.name));
                continue;
            }
            "title" if out.title.is_empty() => {
                out.title = text(rest, "</title");
                continue;
            }
            "base" => {
                if let Some(b) = tag.get("href").and_then(|h| page.join(h).ok()) {
                    base = b;
                }
                continue;
            }
            "a" | "area" => tag.get("href"),
            "img" | "video" | "audio" | "source" | "embed" => tag.get("src"),
            _ => continue,
        };
        let joined = address.and_then(|a| base.join(a.trim()).ok());
        // Without a login in the address, and only what can be downloaded.
        let Some((url, _)) = joined.and_then(|u| http::parse_url(u.as_str()).ok()) else {
            continue;
        };
        let url = bare(url);
        if !seen.insert(url.clone()) {
            continue;
        }
        if out.links.len() == MAX_LINKS {
            out.cut = true;
            break;
        }
        let file_name = filename::choose(None, &url);
        out.links.push(PageLink {
            text: match tag.name.as_str() {
                "a" => text(rest, "</a"),
                _ => tidy(tag.get("alt").unwrap_or_default()),
            },
            category: settings::categorize(s, &file_name).0,
            file_name,
            elsewhere: site(&url) != site(page),
            url: url.into(),
        });
    }
    out
}

/// `#part` is a place in the same page.
fn bare(mut u: Url) -> Url {
    u.set_fragment(None);
    u
}

fn site(u: &Url) -> &str {
    let h = u.host_str().unwrap_or_default();
    h.strip_prefix("www.").unwrap_or(h)
}

struct Tag {
    name: String,
    attrs: Vec<(String, String)>,
}
impl Tag {
    /// The first one counts, as in browsers.
    fn get(&self, name: &str) -> Option<&str> {
        let a = self.attrs.iter().find(|(n, _)| n == name)?;
        Some(&a.1)
    }
}

/// The next opening tag and what follows it.
fn next_tag(mut s: &str) -> Option<(Tag, &str)> {
    loop {
        s = &s[s.find('<')? + 1..];
        if s.starts_with("!--") {
            s = past(s, "-->");
        } else if s.starts_with(|c: char| c.is_ascii_alphabetic()) {
            break;
        }
    }
    let end = s.find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')?;
    let name = s[..end].to_ascii_lowercase();
    let mut attrs = vec![];
    s = &s[end..];
    loop {
        s = s.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if let Some(after) = s.strip_prefix('>') {
            return Some((Tag { name, attrs }, after));
        }
        // A name may begin with "=", however odd.
        let first = s.chars().next()?.len_utf8();
        let len = s[first..].find(|c: char| c.is_ascii_whitespace() || "/>=".contains(c))?;
        let key = s[..first + len].to_ascii_lowercase();
        s = s[first + len..].trim_start();
        let mut value = "";
        if let Some(v) = s.strip_prefix('=') {
            let v = v.trim_start();
            (value, s) = match v.chars().next()? {
                q @ ('"' | '\'') => v[1..].split_once(q)?,
                _ => v.split_at(v.find(|c: char| c.is_ascii_whitespace() || c == '>')?),
            };
        }
        attrs.push((key, unescape(value)));
    }
}

/// Position of `end`, in any case of letters.
fn position(s: &str, end: &str) -> Option<usize> {
    let mut found = s.as_bytes().windows(end.len());
    found.position(|w| w.eq_ignore_ascii_case(end.as_bytes()))
}

fn past<'a>(s: &'a str, end: &str) -> &'a str {
    position(s, end).map_or("", |at| &s[at + end.len()..])
}

/// The words before `end`, without the tags between them.
fn text(s: &str, end: &str) -> String {
    // Far enough for any real link, and it keeps an unclosed one from costing the whole page.
    let near = s.floor_char_boundary(4096);
    let s = &s[..position(&s[..near], end).unwrap_or(0)];
    let mut out = String::new();
    for (i, part) in s.split('<').enumerate() {
        let words = match i {
            0 => part,
            _ => part.split_once('>').map_or("", |(_, words)| words),
        };
        out.push_str(words);
    }
    tidy(&unescape(&out))
}

fn tidy(s: &str) -> String {
    let words: Vec<&str> = s
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect();
    words.join(" ").chars().take(MAX_TEXT).collect()
}

/// Only what is common in addresses and names; the rest stays as it is.
fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut parts = s.split('&');
    out.push_str(parts.next().unwrap_or_default());
    for p in parts {
        let known = p.split_once(';').and_then(|(name, after)| {
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                n => {
                    let n = n.strip_prefix('#')?;
                    let code = match n.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => n.parse(),
                    };
                    char::from_u32(code.ok()?)?
                }
            };
            Some((c, after))
        });
        match known {
            Some((c, after)) => {
                out.push(c);
                out.push_str(after);
            }
            None => {
                out.push('&');
                out.push_str(p);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use dm_api::Category;

    fn on(html: &str) -> PageLinks {
        let page = Url::parse("https://www.example.com/files/index.html").unwrap();
        find(html, &page, &settings::default_settings("/data".as_ref()))
    }
    fn urls(html: &str) -> Vec<String> {
        on(html).links.into_iter().map(|l| l.url).collect()
    }

    #[test]
    fn links_of_a_page() {
        let p = on(r##"<!DOCTYPE html><TITLE> My &amp; <b>files</b>
            </TITLE><!-- <a href="no1.zip"> --><script>x = '<a href="no2.zip">'</script>
            <a class=x HREF='a.zip?x=1&amp;y=2#part'><b>The</b>  zip</a> <a href="a.zip?x=1&y=2">again</a>
            <a href=/b.mp4>B</a><img alt="A cat" src="//img.example.net/c.png"/>
            <a href="#top">top</a><a href="javascript:x()">j</a><a href="mailto:a@b.c">m</a>
            <a href="https://u:p@example.com/d.pdf">D</a><a name="x">none</a>"##);
        assert_eq!(p.title, "My & files");
        assert!(!p.cut);
        let got: Vec<_> = p
            .links
            .iter()
            .map(|l| (l.url.as_str(), l.text.as_str(), l.elsewhere))
            .collect();
        assert_eq!(
            got,
            [
                (
                    "https://www.example.com/files/a.zip?x=1&y=2",
                    "The zip",
                    false
                ),
                ("https://www.example.com/b.mp4", "B", false),
                ("https://img.example.net/c.png", "A cat", true),
                ("https://example.com/d.pdf", "D", false),
            ]
        );
        assert_eq!(p.links[0].file_name, "a.zip");
        assert_eq!(p.links[1].category, Category::Video);
    }

    #[test]
    fn another_base() {
        assert_eq!(
            urls(r#"<base href="/other/"><a href="a.zip">"#),
            ["https://www.example.com/other/a.zip"]
        );
    }

    #[test]
    fn broken_pages_do_no_harm() {
        for s in [
            "",
            "<",
            "<a",
            "<a ",
            "<a href",
            "<a href=",
            "<a href=\"x",
            "<a =",
            "<a é",
            "<!--",
            "<script>",
            "<a href='x'>ü<",
            "<é>",
            "</a>",
            "&#x110000;",
            "<a href=x&#0;>",
        ] {
            on(s);
        }
        assert_eq!(unescape("a&b&amp;&#65;&#x42;&no;&"), "a&b&AB&no;&");
        let long = format!("<a href=x>{}</a>", "ü".repeat(5000));
        assert_eq!(on(&long).links[0].text, "");
        let many: String = (0..=MAX_LINKS).map(|i| format!("<a href={i}>")).collect();
        let p = on(&many);
        assert!(p.cut && p.links.len() == MAX_LINKS);
    }
}
