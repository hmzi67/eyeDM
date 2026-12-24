//! What a magnet address and a `.torrent` file say. Both come from strangers.
use crate::sha1::sha1;
use crate::util::hex;
use dm_api::{EngineError, TorrentError, TorrentFile};
use std::ops::Range;

/// Larger ones exist only by mistake or on purpose.
pub const MAX_TORRENT: usize = 16 << 20;
const MAX_VALUES: u32 = 2_000_000;
const MAX_DEPTH: u32 = 32;
const MAX_MAGNET: usize = 64 * 1024;
const MAX_TRACKERS: usize = 100;

#[derive(Debug)]
pub struct Meta {
    pub name: String,
    /// Without what only fills gaps.
    pub files: Vec<TorrentFile>,
    /// Including that.
    pub count: usize,
    /// The hash that names the torrent, in hex.
    pub hash: String,
}

#[derive(Debug, PartialEq)]
pub struct Magnet {
    pub hash: String,
    /// Put together anew from the parts that were understood, all of it plain ASCII.
    pub uri: String,
}

fn bad() -> EngineError {
    EngineError::Torrent(TorrentError::NotATorrent)
}

/// The address that names a torrent without saying who else is asked for it.
pub fn address(hash: &str) -> String {
    format!("magnet:?xt=urn:btih:{hash}")
}

pub fn is_address(s: &str) -> bool {
    let hash = s.strip_prefix("magnet:?xt=urn:btih:");
    hash.is_some_and(|h| h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

pub fn magnet(s: &str) -> Result<Magnet, EngineError> {
    use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
    let s = s.trim();
    if s.len() > MAX_MAGNET {
        return Err(EngineError::InvalidUrl);
    }
    let u = url::Url::parse(s).map_err(|_| EngineError::InvalidUrl)?;
    if u.scheme() != "magnet" {
        return Err(EngineError::UnsupportedScheme);
    }
    let (mut hash, mut newer, mut trackers) = (None, false, vec![]);
    for (k, v) in u.query_pairs() {
        match k.split('.').next() {
            Some("xt") => match v.strip_prefix("urn:btih:") {
                Some(h) => hash = hash.or(plain_hash(h)),
                None => newer |= v.starts_with("urn:btmh:"),
            },
            Some("tr") if trackers.len() < MAX_TRACKERS => {
                let t = url::Url::parse(&v).ok();
                let t = t.filter(|t| matches!(t.scheme(), "http" | "https" | "udp"));
                trackers.extend(t.filter(|t| t.host_str().is_some()).map(String::from));
            }
            _ => {}
        }
    }
    let hash = hash.ok_or(match newer {
        true => EngineError::Torrent(TorrentError::Unsupported),
        false => EngineError::InvalidUrl,
    })?;
    let mut uri = address(&hash);
    for t in trackers {
        uri += &format!("&tr={}", utf8_percent_encode(&t, NON_ALPHANUMERIC));
    }
    Ok(Magnet { hash, uri })
}

/// Hex, or the older base 32.
fn plain_hash(h: &str) -> Option<String> {
    if h.len() == 40 && h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(h.to_lowercase());
    }
    if h.len() != 32 {
        return None;
    }
    let (mut out, mut have, mut bits) = (vec![], 0u32, 0);
    for b in h.bytes() {
        let v = match b.to_ascii_uppercase() {
            b @ b'A'..=b'Z' => b - b'A',
            b @ b'2'..=b'7' => b - b'2' + 26,
            _ => return None,
        };
        have = (have << 5 | u32::from(v)) & 0xFFFF;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((have >> bits) as u8);
        }
    }
    Some(hex(&out))
}

// ---- the file ----

enum Value<'a> {
    Number(i64),
    Text(&'a [u8]),
    List(Vec<Value<'a>>),
    /// With the place of each value in the file.
    Dict(Vec<(&'a [u8], Value<'a>, Range<usize>)>),
}
impl<'a> Value<'a> {
    fn get(&self, key: &str) -> Option<&Value<'a>> {
        let Value::Dict(d) = self else { return None };
        d.iter()
            .find(|(k, ..)| *k == key.as_bytes())
            .map(|(_, v, _)| v)
    }
    fn number(&self) -> Option<i64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }
    fn text(&self) -> Option<&'a [u8]> {
        match self {
            Value::Text(t) => Some(t),
            _ => None,
        }
    }
    fn list(&self) -> Option<&[Value<'a>]> {
        match self {
            Value::List(l) => Some(l),
            _ => None,
        }
    }
}

struct Parser<'a> {
    data: &'a [u8],
    at: usize,
    left: u32,
}
impl<'a> Parser<'a> {
    fn until(&mut self, end: u8) -> Option<&'a str> {
        // No number is longer.
        let rest = self.data.get(self.at..)?;
        let n = rest.iter().take(21).position(|b| *b == end)?;
        self.at += n + 1;
        let s = std::str::from_utf8(&rest[..n]).ok()?;
        (!s.starts_with('+')).then_some(s)
    }
    fn text(&mut self) -> Option<&'a [u8]> {
        let n: usize = self.until(b':')?.parse().ok()?;
        let end = self.at.checked_add(n)?;
        let t = self.data.get(self.at..end)?;
        self.at = end;
        Some(t)
    }
    fn ended(&mut self) -> Option<bool> {
        let end = *self.data.get(self.at)? == b'e';
        self.at += usize::from(end);
        Some(end)
    }
    fn value(&mut self, depth: u32) -> Option<Value<'a>> {
        self.left = self.left.checked_sub(1)?;
        let depth = depth.checked_sub(1)?;
        Some(match self.data.get(self.at)? {
            b'i' => {
                self.at += 1;
                Value::Number(self.until(b'e')?.parse().ok()?)
            }
            b'l' => {
                self.at += 1;
                let mut l = vec![];
                while !self.ended()? {
                    l.push(self.value(depth)?);
                }
                Value::List(l)
            }
            b'd' => {
                self.at += 1;
                let mut d = vec![];
                while !self.ended()? {
                    let key = self.text()?;
                    let from = self.at;
                    let v = self.value(depth)?;
                    d.push((key, v, from..self.at));
                }
                Value::Dict(d)
            }
            _ => Value::Text(self.text()?),
        })
    }
}

/// Only to be looked at.
fn shown(raw: &[u8]) -> String {
    let odd = |c: char| c.is_control() || crate::filename::is_bidi(c);
    let s = crate::filename::latin1_or_utf8(raw);
    s.chars().map(|c| if odd(c) { '_' } else { c }).collect()
}

pub fn read(data: &[u8]) -> Result<Meta, EngineError> {
    if data.len() > MAX_TORRENT {
        return Err(bad());
    }
    let mut p = Parser {
        data,
        at: 0,
        left: MAX_VALUES,
    };
    let all = p.value(MAX_DEPTH).ok_or_else(bad)?;
    let Value::Dict(d) = &all else {
        return Err(bad());
    };
    let info = d.iter().find(|(k, ..)| *k == b"info").ok_or_else(bad)?;
    let (_, info, place) = info;
    if info.get("pieces").and_then(Value::text).is_none() {
        // The second version of the format, which our program does not know.
        return Err(match info.get("file tree") {
            Some(_) => EngineError::Torrent(TorrentError::Unsupported),
            None => bad(),
        });
    }
    let either = |v: &Value<'_>, key: &str| -> Option<Vec<u8>> {
        let t = v.get(&format!("{key}.utf-8")).or(v.get(key))?;
        Some(t.text()?.to_vec())
    };
    let name = shown(&either(info, "name").ok_or_else(bad)?);
    let size = |v: &Value<'_>| u64::try_from(v.get("length")?.number()?).ok();
    let mut files = vec![];
    let mut count = 1;
    match info.get("files").and_then(Value::list) {
        None => files.push(TorrentFile {
            number: 1,
            path: name.clone(),
            size: size(info).ok_or_else(bad)?,
        }),
        Some(list) => {
            count = list.len();
            for (n, f) in (1..).zip(list) {
                let path = f.get("path.utf-8").or(f.get("path"));
                let path = path.and_then(Value::list).ok_or_else(bad)?;
                let path: Option<Vec<String>> = path.iter().map(|p| p.text().map(shown)).collect();
                let path = path.filter(|p| !p.is_empty()).ok_or_else(bad)?;
                let fills = f.get("attr").and_then(Value::text);
                if fills.is_some_and(|a| a.contains(&b'p')) {
                    continue;
                }
                files.push(TorrentFile {
                    number: n,
                    path: path.join("/"),
                    size: size(f).ok_or_else(bad)?,
                });
            }
        }
    }
    let total = files.iter().try_fold(0u64, |a, f| a.checked_add(f.size));
    if files.is_empty() || total.is_none_or(|t| t > i64::MAX as u64) {
        return Err(bad());
    }
    Ok(Meta {
        name,
        files,
        count,
        hash: hex(&sha1(&data[place.clone()])),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const HASH: &str = "67f95546ed09824923b3260e811ef2838d877823";

    #[test]
    fn hashes() {
        let h = |d: &[u8]| hex(&sha1(d));
        assert_eq!(h(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(h(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            h(&[b'a'; 1_000_000]),
            "34aa973cd4c4daa4f61eeb2bdbad27316534016f"
        );
    }

    #[test]
    fn magnets() {
        let m = magnet(&format!(
            " magnet:?dn=A+film&xt=urn:btih:{}&tr=udp%3A%2F%2Ft.test%3A80&tr=file:///etc/passwd&x=1\n",
            HASH.to_uppercase()
        ));
        let m = m.unwrap();
        assert_eq!(m.hash, HASH);
        assert_eq!(
            m.uri,
            format!("magnet:?xt=urn:btih:{HASH}&tr=udp%3A%2F%2Ft%2Etest%3A80")
        );
        assert!(is_address(&address(HASH)) && !is_address(&m.uri));
        // RFC 4648's own example, filled up to the right length.
        let m = magnet("magnet:?xt=urn:btih:MZXW6YTBOJTG633CMFZGM33PMJQXEZTP").unwrap();
        assert_eq!(m.hash, hex(b"foobarfoobarfoobarfo"));
        assert_eq!(
            magnet("magnet:?xt=urn:btmh:1220aa").unwrap_err(),
            EngineError::Torrent(TorrentError::Unsupported)
        );
        for bad in ["magnet:?dn=x", "magnet:?xt=urn:btih:12", "magnet:"] {
            assert_eq!(magnet(bad).unwrap_err(), EngineError::InvalidUrl);
        }
    }

    /// Whatever is inside, the program gets one line with one address and no options.
    #[test]
    fn a_magnet_carries_nothing_else() {
        for evil in [
            "%0A dir=/tmp",
            "\n dir=/tmp",
            "%09http://b.test/",
            "%0D%0A out=x",
        ] {
            for m in [
                format!("magnet:?xt=urn:btih:{HASH}&tr=http://a.test/{evil}"),
                format!("magnet:?xt=urn:btih:{HASH}{evil}&xt=urn:btih:{HASH}"),
                format!("magnet:?xt=urn:btih:{HASH}&dn={evil}"),
            ] {
                if let Ok(m) = magnet(&m) {
                    assert!(m.uri.bytes().all(|b| b.is_ascii_graphic()), "{m:?}");
                }
            }
        }
    }

    #[test]
    fn files() {
        let m = read(
            b"d8:announce3:udp4:infod5:filesld6:lengthi3e4:pathl1:a5:b.txteed4:attr1:p\
            6:lengthi9e4:pathl4:.pad1:9eed6:lengthi0e4:pathl3:\xE2\x80\xAE1:zeee4:name3:T/x\
            12:piece lengthi1e6:pieces0:ee",
        )
        .unwrap();
        assert_eq!((m.name.as_str(), m.count), ("T/x", 3));
        let f: Vec<_> = m
            .files
            .iter()
            .map(|f| (f.number, &*f.path, f.size))
            .collect();
        assert_eq!(f, [(1, "a/b.txt", 3), (3, "_/z", 0)]);

        let one = read(b"d4:infod6:lengthi7e4:name1:x6:pieces0:ee").unwrap();
        assert_eq!((one.files.len(), one.files[0].size), (1, 7));
        assert_eq!(one.hash, hex(&sha1(b"d6:lengthi7e4:name1:x6:pieces0:e")));
    }

    #[test]
    fn hostile_files() {
        let deep = [&b"d4:info"[..], &[b'l'; 100_000]].concat();
        let many = [&b"l"[..], &b"0:".repeat(3_000_000), b"e"].concat();
        for bad in [
            &b""[..],
            b"d",
            b"i5e",
            b"d4:infoe",
            b"d4:infodee",
            b"d4:info99999999999999999999:x",
            b"d4:info18446744073709551615:x",
            b"d4:infod6:lengthi-1e4:name1:x6:pieces0:ee",
            b"d4:infod5:filesle4:name1:x6:pieces0:ee",
            b"d4:infod5:filesld6:lengthi1e4:pathleee4:name1:x6:pieces0:ee",
            b"d4:infod5:filesld6:lengthi9223372036854775807e4:pathl1:aeed6:lengthi9223372036854775807e4:pathl1:beee4:name1:x6:pieces0:ee",
            b"<html>",
            &deep,
            &many,
        ] {
            let e = read(bad).unwrap_err();
            assert_eq!(e, EngineError::Torrent(TorrentError::NotATorrent));
        }
        assert_eq!(
            read(b"d4:infod9:file treede4:name1:xee").unwrap_err(),
            EngineError::Torrent(TorrentError::Unsupported)
        );
    }
}
