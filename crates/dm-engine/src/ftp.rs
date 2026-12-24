//! One file by plain FTP (RFC 959, 2428, 3659), answered in the terms of HTTP, so that everything
//! behind it is the same for both. Each request has its own control and data connection.
use crate::headers::ContentRange;
use crate::http::{map_error, Head, HttpError, Request, Response};
use crate::transport::{dial, wait_input};
use dm_api::{Credentials, EngineError, Secret};
use percent_encoding::percent_decode_str;
use std::io::{self, ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};
use ureq::unversioned::resolver::{DefaultResolver, Resolver};
use ureq::unversioned::transport::NextTimeout;
use url::Url;

const MAX_LINE: usize = 4096;
/// Some servers have a long greeting.
const MAX_LINES: usize = 500;

/// The name for the server. Fails for what cannot be a file, or could smuggle in a command.
pub fn file_path(u: &Url) -> Result<Vec<u8>, EngineError> {
    if u.path().ends_with('/') {
        return Err(EngineError::InvalidInput("a folder, not a file".into()));
    }
    let path = u.path().strip_prefix('/').unwrap_or(u.path());
    let mut out: Vec<u8> = percent_decode_str(path).collect();
    // To FTP this is a part of the name like any other.
    if let Some(q) = u.query() {
        out.push(b'?');
        out.extend(percent_decode_str(q));
    }
    match out.iter().any(u8::is_ascii_control) {
        true => Err(EngineError::InvalidUrl),
        false => Ok(out),
    }
}

struct Wire {
    stream: TcpStream,
    cancel: Arc<AtomicBool>,
    timeout: Duration,
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match wait_input(&self.stream, Some(self.timeout), &self.cancel) {
            Ok(true) => self.stream.read(buf),
            Ok(false) => Err(ErrorKind::TimedOut.into()),
            Err(e) => Err(e.into_io()),
        }
    }
}

struct Reply {
    code: u16,
    /// All lines.
    text: String,
}

struct Control {
    wire: Wire,
    /// Received, but not used yet.
    rest: Vec<u8>,
    timeout: Duration,
}

fn io_failed(e: io::Error) -> HttpError {
    map_error(e.into())
}

fn protocol(what: &str) -> HttpError {
    HttpError::Fatal(EngineError::Protocol(what.into()))
}

impl Control {
    fn line(&mut self, until: Instant) -> Result<Vec<u8>, HttpError> {
        loop {
            if let Some(i) = self.rest.iter().position(|b| *b == b'\n') {
                return Ok(self.rest.drain(..=i).collect());
            }
            if self.rest.len() > MAX_LINE {
                return Err(protocol("FTP reply too long"));
            }
            // For the reply as a whole, however slowly it comes in.
            self.wire.timeout = until.saturating_duration_since(Instant::now());
            let mut buf = [0; 1024];
            match self.wire.read(&mut buf) {
                Ok(0) => return Err(HttpError::Transient(EngineError::Disconnected)),
                Ok(n) => self.rest.extend(&buf[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(io_failed(e)),
            }
        }
    }

    fn reply(&mut self) -> Result<Reply, HttpError> {
        let until = Instant::now() + self.timeout;
        let mut text = String::new();
        let mut code = None;
        for _ in 0..MAX_LINES {
            let line = String::from_utf8_lossy(&self.line(until)?).into_owned();
            let line = line.trim_end();
            text.push_str(line);
            text.push('\n');
            let digits = line
                .get(..3)
                .filter(|d| d.bytes().all(|b| b.is_ascii_digit()));
            let number = digits.and_then(|d| d.parse().ok());
            // "220-" begins a reply of several lines, which ends with "220 ".
            let more = line.as_bytes().get(3) == Some(&b'-');
            match (code, number) {
                (None, None) => return Err(protocol("not an FTP server")),
                (None, Some(n)) if more => code = Some(n),
                (None, Some(code)) => return Ok(Reply { code, text }),
                (Some(c), Some(n)) if c == n && !more => return Ok(Reply { code: c, text }),
                _ => {}
            }
        }
        Err(protocol("FTP reply too long"))
    }

    /// The only place where something is sent.
    fn command(&mut self, verb: &str, arg: &[u8]) -> Result<Reply, HttpError> {
        if arg.iter().any(u8::is_ascii_control) {
            return Err(HttpError::Fatal(EngineError::InvalidUrl));
        }
        let mut line = verb.as_bytes().to_vec();
        if !arg.is_empty() {
            line.push(b' ');
            line.extend(arg);
        }
        line.extend(b"\r\n");
        self.wire.stream.write_all(&line).map_err(io_failed)?;
        self.reply()
    }

    fn login(&mut self, c: &Credentials) -> Result<Reply, HttpError> {
        let r = self.command("USER", c.user.as_bytes())?;
        match r.code {
            331 => self.command("PASS", c.password.0.as_bytes()),
            _ => Ok(r),
        }
    }

    /// Opens the data connection. The address that the server names is ignored: it is often
    /// wrong behind a router, and could lead us to another machine.
    fn data(&mut self, budget: Duration) -> Result<Result<Wire, Reply>, HttpError> {
        let mut refused = None;
        for (verb, code, port) in [
            ("EPSV", 229, epsv_port as fn(&str) -> Option<u16>),
            ("PASV", 227, pasv_port),
        ] {
            let r = self.command(verb, b"")?;
            if r.code != code {
                refused = Some(Ok(Err(r)));
                continue;
            }
            let last = r.text.lines().last().unwrap_or("");
            let port = port(last.get(4..).unwrap_or("")).filter(|p| *p != 0);
            let port = port.ok_or_else(|| protocol("unusable FTP data port"))?;
            let mut to = self.wire.stream.peer_addr().map_err(io_failed)?;
            to.set_port(port);
            // Some routers only understand PASV.
            match dial(&[to], budget, &self.wire.cancel) {
                Ok(stream) => {
                    return Ok(Ok(Wire {
                        stream,
                        cancel: self.wire.cancel.clone(),
                        timeout: self.timeout,
                    }))
                }
                Err(e) => refused = Some(Err(map_error(e))),
            }
        }
        refused.unwrap_or_else(|| Err(protocol("no FTP data connection")))
    }
}

/// "Entering Extended Passive Mode (|||6446|)"
fn epsv_port(s: &str) -> Option<u16> {
    let s = s.split_once('(')?.1;
    let mark = s.chars().next()?;
    s.split(mark).nth(3)?.parse().ok()
}

/// "Entering Passive Mode (127,0,0,1,25,46)", by some servers without the brackets.
fn pasv_port(s: &str) -> Option<u16> {
    let s = &s[s.find(|c: char| c.is_ascii_digit())?..];
    let end = s.find(|c: char| !c.is_ascii_digit() && c != ',');
    let n: Vec<u8> = s[..end.unwrap_or(s.len())]
        .split(',')
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;
    match n[..] {
        [_, _, _, _, a, b] => Some(u16::from_be_bytes([a, b])),
        _ => None,
    }
}

/// "19980615100045.014" as HTTP writes it.
fn http_date(s: &str) -> Option<String> {
    let s = s.trim().get(..14)?;
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let month = s[4..6].parse::<usize>().ok()?.checked_sub(1)?;
    let names = "JanFebMarAprMayJunJulAugSepOctNovDec";
    let month = names.get(month * 3..month * 3 + 3)?;
    let (year, day, h, m, sec) = (&s[..4], &s[6..8], &s[8..10], &s[10..12], &s[12..]);
    // The parser insists on the right day of the week.
    let t = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
        .iter()
        .find_map(|w| {
            let d = format!("{w}, {day} {month} {year} {h}:{m}:{sec} GMT");
            httpdate::parse_http_date(&d).ok()
        });
    Some(httpdate::fmt_http_date(t?))
}

/// What a refusal would be called in HTTP.
fn status(r: &Reply) -> Result<u16, HttpError> {
    let text = r.text.to_ascii_lowercase();
    let full = ["too many", "maximum", "many connections", "limit"];
    match r.code {
        400..=499 => Ok(503),
        // Many servers say this when there are too many connections.
        530 if full.iter().any(|t| text.contains(t)) => Ok(503),
        530 | 332 => Ok(401),
        550 => Ok(404),
        // What the server says might repeat the login.
        c => Err(protocol(&format!("FTP reply {c}"))),
    }
}

struct Body {
    data: Wire,
    control: Control,
    /// Bytes still to come, if the size is known.
    left: Option<u64>,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let most = self
            .left
            .map_or(buf.len(), |l| l.min(buf.len() as u64) as usize);
        if most == 0 {
            return Ok(0);
        }
        let n = self.data.read(&mut buf[..most])?;
        if let Some(left) = &mut self.left {
            *left -= n as u64;
        }
        if n == 0 {
            // A connection that broke looks just like the end of the file.
            let whole = self.left.is_none()
                && matches!(self.control.reply(), Ok(r) if matches!(r.code, 226 | 250));
            if !whole {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            self.left = Some(0);
        }
        Ok(n)
    }
}

pub fn send(agent: &ureq::Agent, req: &Request) -> Result<Response, HttpError> {
    let config = agent.config();
    if config.proxy().is_some() {
        let why = "FTP does not work through a proxy";
        return Err(HttpError::Fatal(EngineError::InvalidInput(why.into())));
    }
    let path = file_path(req.url).map_err(HttpError::Fatal)?;
    let login = req.own.cloned().or_else(|| (req.saved)(req.url));
    let answer = |head: Head, body: Box<dyn Read + Send>| {
        Ok(Response {
            head,
            url: req.url.clone(),
            login: login.clone(),
            passed: vec![],
            downgraded: false,
            body,
        })
    };
    let refuse = |r: Reply| {
        let status = status(&r)?;
        let head = Head {
            status,
            challenge: (status == 401).then_some(None),
            // The server may still be counting a connection that we have just closed.
            retry_after: (status == 503).then_some(Duration::from_secs(1)),
            ..Head::default()
        };
        answer(head, Box::new(io::empty()))
    };

    let limits = config.timeouts();
    let minute = Duration::from_secs(60);
    let connect = limits.connect.unwrap_or(minute);
    let timeout = limits.recv_response.unwrap_or(minute);
    let host = req.url.host_str().unwrap_or("");
    let port = req.url.port_or_known_default().unwrap_or(21);
    let uri = format!("http://{host}:{port}/").parse();
    let uri = uri.map_err(|_| HttpError::Fatal(EngineError::InvalidUrl))?;
    let wait = NextTimeout {
        after: limits.resolve.unwrap_or(minute).into(),
        reason: ureq::Timeout::Resolve,
        ..NextTimeout::default()
    };
    let addrs = DefaultResolver::default().resolve(&uri, config, wait);
    let stream = dial(&addrs.map_err(map_error)?, connect, req.cancel).map_err(map_error)?;
    stream.set_write_timeout(Some(timeout)).map_err(io_failed)?;
    let mut c = Control {
        wire: Wire {
            stream,
            cancel: req.cancel.clone(),
            timeout,
        },
        rest: Vec::new(),
        timeout,
    };

    let mut r = c.reply()?;
    if r.code == 120 {
        // "Ready in some minutes": it says so again when it is.
        r = c.reply()?;
    }
    if r.code != 220 {
        return refuse(r);
    }
    let anonymous = || Credentials {
        user: "anonymous".into(),
        password: Secret("anonymous@".into()),
    };
    let r = c.login(&login.clone().unwrap_or_else(anonymous))?;
    if !matches!(r.code, 230 | 202) {
        return refuse(r);
    }
    let r = c.command("TYPE", b"I")?;
    if r.code != 200 {
        return refuse(r);
    }
    // Both are extensions. Whether there is such a file is for RETR to say.
    let mut ask = |verb| -> Result<Option<String>, HttpError> {
        let r = c.command(verb, &path)?;
        let value = r.text.get(4..).unwrap_or("").trim().to_string();
        Ok((r.code == 213).then_some(value))
    };
    let size: Option<u64> = ask("SIZE")?.and_then(|s| s.parse().ok());
    let last_modified = ask("MDTM")?.and_then(|s| http_date(&s));
    let head = |status, length, range| Head {
        status,
        length,
        range,
        last_modified: last_modified.clone(),
        ..Head::default()
    };

    let from = req.range.map_or(0, |(from, _)| from);
    if let Some(total) = size.filter(|s| from > 0 && from >= *s) {
        let range = Some(ContentRange::Unsatisfied { total });
        return answer(head(416, None, range), Box::new(io::empty()));
    }
    let rest = |c: &mut Control, at: u64| -> Result<bool, HttpError> {
        Ok(c.command("REST", at.to_string().as_bytes())?.code == 350)
    };
    let mut partial = req.range.is_some() && size.is_some_and(|s| s > 0);
    if partial && from == 0 {
        // Can the server begin in the middle? To be known before anyone relies on it.
        partial = rest(&mut c, 1)? && rest(&mut c, 0)?;
    }
    let data = match c.data(connect)? {
        Ok(d) => d,
        Err(r) => return refuse(r),
    };
    // Counts for the command right after it only.
    if from > 0 && !(partial && rest(&mut c, from)?) {
        // Like a server that ignores the range. Nobody wants the file from its start.
        return answer(head(200, size, None), Box::new(io::empty()));
    }
    let r = c.command("RETR", &path)?;
    if !matches!(r.code, 125 | 150) {
        return refuse(r);
    }
    let (head, left) = match size.filter(|_| partial) {
        Some(total) => {
            let to = req.range.and_then(|(_, to)| to);
            let last = to.map_or(total - 1, |to| to.clamp(from, total - 1));
            let range = ContentRange::Range {
                first: from,
                last,
                total: Some(total),
            };
            let n = last - from + 1;
            (head(206, Some(n), Some(range)), Some(n))
        }
        None => (head(200, size, None), size),
    };
    let body = Body {
        data,
        control: c,
        left,
    };
    answer(head, Box::new(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let path = |s: &str| file_path(&Url::parse(s).unwrap());
        let ok = |s: &str| String::from_utf8(path(s).unwrap()).unwrap();
        assert_eq!(ok("ftp://h/pub/a%20b"), "pub/a b");
        assert_eq!(ok("ftp://h/%2Fetc/x?y=%41"), "/etc/x?y=A");
        for s in ["ftp://h", "ftp://h/", "ftp://h/pub/"] {
            assert!(matches!(path(s), Err(EngineError::InvalidInput(_))), "{s}");
        }
        for s in ["a%0d%0aDELE%20b", "a%0Ab", "a%00", "a?%0d", "%7f"] {
            let r = path(&format!("ftp://h/{s}"));
            assert_eq!(r, Err(EngineError::InvalidUrl), "{s}");
        }
    }

    #[test]
    fn ports() {
        assert_eq!(epsv_port("Extended (|||6446|)"), Some(6446));
        assert_eq!(epsv_port("(!!!1!)."), Some(1));
        for s in ["", "(", "(|||", "(|||x|)", "(|||65536|)", "|||1|", "(||)"] {
            assert_eq!(epsv_port(s), None, "{s}");
        }
        assert_eq!(pasv_port("Passive (1,2,3,4,25,46)."), Some(25 * 256 + 46));
        assert_eq!(pasv_port("ok 1,2,3,4,0,21"), Some(21));
        for s in [
            "",
            "(1,2,3,4,5)",
            "(1,2,3,4,256,1)",
            "(1,2,3,4,5,6,7)",
            "(1,,2)",
        ] {
            assert_eq!(pasv_port(s), None, "{s}");
        }
    }

    #[test]
    fn dates() {
        let d = http_date("19941106084937.123");
        assert_eq!(d.as_deref(), Some("Sun, 06 Nov 1994 08:49:37 GMT"));
        for s in [
            "",
            "1994110608493",
            "19941306084937",
            "19940006084937",
            "1994110608é9371",
        ] {
            assert_eq!(http_date(s), None, "{s}");
        }
    }

    #[test]
    fn refusals() {
        let of = |code, text: &str| {
            status(&Reply {
                code,
                text: text.into(),
            })
            .ok()
        };
        assert_eq!(of(530, "530 Login incorrect."), Some(401));
        assert_eq!(of(530, "530 Sorry, too many connections"), Some(503));
        assert_eq!(of(421, ""), Some(503));
        assert_eq!(of(425, ""), Some(503));
        assert_eq!(of(550, "550 No such file"), Some(404));
        assert_eq!(of(550, "550 unlimited.zip: No such file"), Some(404));
        assert_eq!(of(502, ""), None);
    }
}
