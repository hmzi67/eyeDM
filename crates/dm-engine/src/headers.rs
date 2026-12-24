//! Parsers for the response headers that matter. All input is untrusted.
use percent_encoding::percent_decode;
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentRange {
    /// `bytes first-last/total`; the total may be `*`.
    Range {
        first: u64,
        last: u64,
        total: Option<u64>,
    },
    /// `bytes */total`
    Unsatisfied { total: u64 },
}

fn number(s: &str) -> Option<u64> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

pub fn parse_content_range(v: &str) -> Option<ContentRange> {
    let v = v.trim();
    let unit = v.get(..5)?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range, total) = v[5..].trim_start().split_once('/')?;
    let (range, total) = (range.trim(), total.trim());
    if range == "*" {
        return number(total).map(|total| ContentRange::Unsatisfied { total });
    }
    let (a, b) = range.split_once('-')?;
    let (first, last) = (number(a.trim())?, number(b.trim())?);
    let total = match total {
        "*" => None,
        t => Some(number(t)?),
    };
    if last < first || last == u64::MAX || total.is_some_and(|t| last >= t) {
        return None;
    }
    Some(ContentRange::Range { first, last, total })
}

pub fn parse_content_length(v: &str) -> Option<u64> {
    number(v.trim())
}

/// Seconds or an HTTP date, capped at one hour.
pub fn parse_retry_after(v: &str, now: SystemTime) -> Option<Duration> {
    let v = v.trim();
    let d = match number(v) {
        Some(s) => Duration::from_secs(s),
        None => httpdate::parse_http_date(v)
            .ok()?
            .duration_since(now)
            .unwrap_or_default(),
    };
    Some(d.min(Duration::from_secs(3600)))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Disposition {
    /// `filename*`, decoded.
    pub extended: Option<String>,
    /// `filename`, raw bytes.
    pub plain: Option<Vec<u8>>,
}

/// Splits `a; b="c;d"` at `sep` into parameters, minding quotes.
fn params(v: &[u8], sep: u8) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let mut key = Vec::new();
        while i < v.len() && v[i] != b'=' && v[i] != sep {
            key.push(v[i]);
            i += 1;
        }
        let mut val = Vec::new();
        if i < v.len() && v[i] == b'=' {
            i += 1;
            while i < v.len() && v[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < v.len() && v[i] == b'"' {
                i += 1;
                while i < v.len() && v[i] != b'"' {
                    // Only \" is an escape: servers send raw backslashes in names.
                    if v[i] == b'\\' && v.get(i + 1) == Some(&b'"') {
                        i += 1;
                    }
                    val.push(v[i]);
                    i += 1;
                }
                while i < v.len() && v[i] != sep {
                    i += 1;
                }
            } else {
                while i < v.len() && v[i] != sep {
                    val.push(v[i]);
                    i += 1;
                }
                while val.last().is_some_and(|b| b.is_ascii_whitespace()) {
                    val.pop();
                }
            }
        }
        i += 1; // the separator
        let key = String::from_utf8_lossy(&key).trim().to_ascii_lowercase();
        out.push((key, val));
    }
    out
}

pub fn parse_disposition(v: &[u8]) -> Disposition {
    let mut d = Disposition::default();
    for (k, val) in params(v, b';') {
        match k.as_str() {
            "filename*" if d.extended.is_none() => d.extended = decode_extended(&val),
            "filename" if d.plain.is_none() && !val.is_empty() => d.plain = Some(val),
            _ => {}
        }
    }
    d
}

/// RFC 5987: `charset'language'percent-encoded`.
fn decode_extended(v: &[u8]) -> Option<String> {
    let mut parts = v.splitn(3, |b| *b == b'\'');
    let charset = parts.next()?;
    parts.next()?;
    let bytes: Vec<u8> = percent_decode(parts.next()?).collect();
    if charset.eq_ignore_ascii_case(b"utf-8") {
        String::from_utf8(bytes).ok()
    } else if charset.eq_ignore_ascii_case(b"iso-8859-1") {
        Some(bytes.iter().map(|b| *b as char).collect())
    } else {
        None
    }
}

/// One way to log in that a WWW-Authenticate header offers.
#[derive(Debug, PartialEq)]
pub struct Offer {
    /// In lower case, like the names of the parameters.
    pub scheme: String,
    params: Vec<(String, Vec<u8>)>,
}

impl Offer {
    pub fn param(&self, name: &str) -> Option<&[u8]> {
        let p = self.params.iter().find(|(k, _)| k == name);
        p.map(|(_, v)| &**v)
    }

    /// For the user to read.
    pub fn realm(&self) -> Option<String> {
        let r = String::from_utf8_lossy(self.param("realm")?);
        let r: String = r.chars().filter(|c| !c.is_control()).take(200).collect();
        Some(r).filter(|r| !r.is_empty())
    }
}

/// Splits at the commas outside of quotes.
fn list(v: &[u8]) -> Vec<&[u8]> {
    let (mut out, mut from, mut quoted, mut escaped) = (vec![], 0, false, false);
    for (i, b) in v.iter().enumerate() {
        match b {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b',' if !quoted => {
                out.push(v[from..i].trim_ascii());
                from = i + 1;
            }
            _ => {}
        }
    }
    out.push(v[from..].trim_ascii());
    out
}

fn unquote(v: &[u8]) -> Vec<u8> {
    let Some(inner) = v.strip_prefix(b"\"") else {
        return v.to_vec();
    };
    let (mut out, mut rest) = (Vec::new(), inner.iter());
    while let Some(b) = rest.next().filter(|b| **b != b'"') {
        out.extend(if *b == b'\\' { rest.next() } else { Some(b) });
    }
    out
}

/// The commas between the offers of one header and those between the parameters of an offer
/// look the same.
pub fn offers(v: &[u8]) -> Vec<Offer> {
    let mut all: Vec<Offer> = Vec::new();
    let lower = |v: &[u8]| String::from_utf8_lossy(v.trim_ascii()).to_ascii_lowercase();
    for part in list(v).into_iter().filter(|p| !p.is_empty()) {
        let word = part.iter().position(|b| matches!(b, b' ' | b'\t' | b'='));
        let (word, rest) = part.split_at(word.unwrap_or(part.len()));
        let mut param = part;
        if !rest.trim_ascii_start().starts_with(b"=") {
            all.push(Offer {
                scheme: lower(word),
                params: vec![],
            });
            param = rest;
        }
        let eq = param.iter().position(|b| *b == b'=');
        if let (Some(i), Some(o)) = (eq, all.last_mut()) {
            let value = unquote(param[i + 1..].trim_ascii());
            o.params.push((lower(&param[..i]), value));
        }
    }
    all
}

/// Same validator, ignoring the weak marker.
pub fn same_etag(a: &str, b: &str) -> bool {
    a.trim_start_matches("W/") == b.trim_start_matches("W/")
}

pub fn is_strong_etag(e: &str) -> bool {
    e.len() >= 2 && e.starts_with('"') && e.ends_with('"')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_range() {
        use ContentRange::*;
        let r = |first, last, total| Some(Range { first, last, total });
        assert_eq!(parse_content_range("bytes 0-9/10"), r(0, 9, Some(10)));
        assert_eq!(parse_content_range("Bytes 5-9/*"), r(5, 9, None));
        assert_eq!(
            parse_content_range("bytes */0"),
            Some(Unsatisfied { total: 0 })
        );
        for bad in [
            "",
            "byte",
            "bytes",
            "bytes 0-9",
            "bytes 9-0/10",
            "bytes 0-10/10",
            "bytes -5/10",
            "bytes +1-2/10",
            "bytes 0-99999999999999999999/*",
            "bytes 0-18446744073709551615/*",
            "bytes */*",
            "items 0-9/10",
            "bytés 0-9/10",
        ] {
            assert_eq!(parse_content_range(bad), None, "{bad}");
        }
    }

    #[test]
    fn retry_after() {
        let now = httpdate::parse_http_date("Tue, 22 Dec 2026 10:00:00 GMT").unwrap();
        let p = |s| parse_retry_after(s, now).map(|d| d.as_secs());
        assert_eq!(p("7"), Some(7));
        assert_eq!(p("999999"), Some(3600));
        assert_eq!(p("Tue, 22 Dec 2026 10:00:30 GMT"), Some(30));
        assert_eq!(p("Tue, 22 Dec 2026 09:00:00 GMT"), Some(0));
        assert_eq!(p("soon"), None);
        assert_eq!(p("-3"), None);
    }

    #[test]
    fn disposition() {
        let p = |s: &str| parse_disposition(s.as_bytes());
        let plain = |s: &str| p(s).plain.map(|b| String::from_utf8(b).unwrap());
        assert_eq!(
            plain("attachment; filename=a.txt").as_deref(),
            Some("a.txt")
        );
        assert_eq!(
            plain("attachment; filename=\"a;b\\\"c.txt\" ; x=y").as_deref(),
            Some("a;b\"c.txt")
        );
        assert_eq!(
            plain("attachment; FileName = \"..\\..\\x.exe\"").as_deref(),
            Some("..\\..\\x.exe")
        );
        assert_eq!(plain("attachment; filename=\"open"), Some("open".into()));
        assert_eq!(plain("attachment; filename="), None);
        assert_eq!(
            p("a; filename*=iso-8859-1'en'%A3.txt").extended.as_deref(),
            Some("£.txt")
        );
        assert_eq!(p("a; filename*=utf-8''%ff").extended, None);
        assert_eq!(p("a; filename*=nothing").extended, None);
        assert_eq!(p("\"\\"), Disposition::default());
    }

    #[test]
    fn logins_offered() {
        let all = |s: &str| {
            let all = offers(s.as_bytes()).into_iter();
            all.map(|o| (o.scheme.clone(), o.realm()))
                .collect::<Vec<_>>()
        };
        let one = |s: &str, r: Option<&str>| (s.to_string(), r.map(String::from));
        let mine = one("basic", Some("My, site"));
        assert_eq!(all("Basic realm=\"My, site\""), std::slice::from_ref(&mine));
        assert_eq!(all("BASIC\tRealm = \"My, site\""), [mine]);
        assert_eq!(
            all("Digest realm=\"x\", nonce=n, Basic"),
            [one("digest", Some("x")), one("basic", None)]
        );
        assert_eq!(
            all("Negotiate, , NTLM abc==, Basic realm=a b"),
            [
                one("negotiate", None),
                one("ntlm", None),
                one("basic", Some("a b"))
            ]
        );
        // Not an offer of Basic.
        assert_eq!(
            all("Digest realm=\"a \\\", Basic realm=b\""),
            [one("digest", Some("a \", Basic realm=b"))]
        );
        assert_eq!(all("NotBasic"), [one("notbasic", None)]);
        assert_eq!(all("realm=\"x\""), []);
        assert_eq!(all(""), []);
        assert_eq!(all("Basic realm=\"\\"), [one("basic", None)]);
        let d = offers(b"Digest nonce=\"a==\",qop=\"auth,auth-int\", stale=TRUE").remove(0);
        assert_eq!(d.param("nonce"), Some(&b"a=="[..]));
        assert_eq!(d.param("qop"), Some(&b"auth,auth-int"[..]));
        assert_eq!(d.param("stale"), Some(&b"TRUE"[..]));
    }

    #[test]
    fn etags() {
        assert!(same_etag("W/\"a\"", "\"a\""));
        assert!(!same_etag("\"a\"", "\"b\""));
        assert!(is_strong_etag("\"a\""));
        assert!(!is_strong_etag("W/\"a\""));
    }
}
