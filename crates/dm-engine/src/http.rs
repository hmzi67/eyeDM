//! One HTTP request with our own redirect, credential and error rules, on top of ureq.
use crate::digest::{self, Logins, Scheme};
use crate::filename::latin1_or_utf8;
use crate::headers::*;
use crate::transport::{PlainProxyConnector, TcpConnector};
use crate::util::base64;
use dm_api::{Credentials, EngineError, SiteCookies};
use std::io::Read;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use ureq::http::{header, HeaderMap, HeaderName, HeaderValue};
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::unversioned::resolver::DefaultResolver;
#[cfg(windows)]
use ureq::unversioned::transport::NativeTlsConnector as TlsConnector;
#[cfg(not(windows))]
use ureq::unversioned::transport::RustlsConnector as TlsConnector;
use ureq::unversioned::transport::{ConnectProxyConnector, Connector};
use ureq::{Agent, Body, Proxy, ProxyProtocol};
use url::Url;

const MAX_REDIRECTS: usize = 10;
const MAX_URL: usize = 16 * 1024;

pub struct ProxyConf {
    pub host: String,
    pub port: u16,
    pub credentials: Option<Credentials>,
}

/// Like `parse_url`, for what makes sense on the web only: pages, videos, cookies, redirects.
pub fn web_url(s: &str) -> Result<(Url, Option<Credentials>), EngineError> {
    let r = parse_url(s)?;
    match r.0.scheme() {
        "ftp" => Err(EngineError::UnsupportedScheme),
        _ => Ok(r),
    }
}

/// Accepts absolute http(s) and ftp URLs. Removes the fragment and any user:password part,
/// returning the latter separately.
pub fn parse_url(s: &str) -> Result<(Url, Option<Credentials>), EngineError> {
    let s = s.trim();
    if s.is_empty() || s.len() > MAX_URL {
        return Err(EngineError::InvalidUrl);
    }
    let mut u = Url::parse(s).map_err(|_| EngineError::InvalidUrl)?;
    if !matches!(u.scheme(), "http" | "https" | "ftp") {
        return Err(EngineError::UnsupportedScheme);
    }
    if u.host_str().is_none_or(str::is_empty) || u.port() == Some(0) {
        return Err(EngineError::InvalidUrl);
    }
    if u.scheme() == "ftp" {
        crate::ftp::file_path(&u)?;
    }
    let decode = |s: &str| {
        percent_encoding::percent_decode_str(s)
            .decode_utf8_lossy()
            .into_owned()
    };
    let creds = (!u.username().is_empty()).then(|| Credentials {
        user: decode(u.username()),
        password: dm_api::Secret(decode(u.password().unwrap_or(""))),
    });
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.set_fragment(None);
    Ok((u, creds))
}

/// `cancel` ends any request of this agent within a fraction of a second.
pub fn make_agent(
    proxy: Option<&ProxyConf>,
    read_timeout: Duration,
    cancel: Arc<AtomicBool>,
) -> Result<Agent, EngineError> {
    let proxy = match proxy {
        None => None,
        Some(p) => {
            let host = if p.host.contains(':') && !p.host.starts_with('[') {
                format!("[{}]", p.host)
            } else {
                p.host.clone()
            };
            let mut b = Proxy::builder(ProxyProtocol::Http).host(&host).port(p.port);
            if let Some(c) = &p.credentials {
                b = b.username(&c.user).password(&c.password.0);
            }
            Some(
                b.build()
                    .map_err(|_| EngineError::InvalidInput("proxy address".into()))?,
            )
        }
    };
    let config = Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        // Always set, or ureq would pick up a proxy from the environment.
        .proxy(proxy)
        .user_agent(concat!("EyeDM/", env!("CARGO_PKG_VERSION")))
        .accept_encoding("identity")
        .timeout_resolve(Some(Duration::from_secs(15)))
        .timeout_connect(Some(Duration::from_secs(20)))
        .timeout_send_request(Some(read_timeout))
        .timeout_recv_response(Some(read_timeout))
        .timeout_per_read(Some(read_timeout))
        .timeout_per_write(Some(read_timeout))
        .tls_config(
            TlsConfig::builder()
                .provider(match cfg!(windows) {
                    true => TlsProvider::NativeTls,
                    false => TlsProvider::Rustls,
                })
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .max_idle_connections(0)
        .build();
    let connector = ()
        .chain(PlainProxyConnector {
            cancel: cancel.clone(),
        })
        .chain(ConnectProxyConnector::default())
        .chain(TcpConnector { cancel })
        .chain(TlsConnector::default());
    Ok(Agent::with_parts(
        config,
        connector,
        DefaultResolver::default(),
    ))
}

/// Who the browser is to the sites it handed a download over from.
#[derive(Clone, Debug, Default)]
pub struct Browser {
    /// With the address each was meant for.
    cookies: Vec<(Url, HeaderValue)>,
    user_agent: Option<HeaderValue>,
}

impl Browser {
    /// Anything unusable is left out: `check_request` has refused it before.
    pub fn new(cookies: &[SiteCookies], user_agent: Option<&str>) -> Self {
        let cookie = |c: &SiteCookies| {
            let mut v = HeaderValue::from_bytes(c.header.0.trim().as_bytes()).ok()?;
            v.set_sensitive(true);
            Some((web_url(&c.url).ok()?.0, v))
        };
        Browser {
            cookies: cookies.iter().filter_map(cookie).collect(),
            user_agent: user_agent.and_then(|u| HeaderValue::from_bytes(u.as_bytes()).ok()),
        }
    }
    /// The cookies for exactly this scheme, host and port. Of several, those the browser
    /// gave for this very address, or else the first.
    fn cookies_for(&self, u: &Url) -> Option<&HeaderValue> {
        let same = |x: &Url| x.scheme() == u.scheme() && site(x) == site(u);
        let mut here = self.cookies.iter().filter(|(x, _)| same(x));
        let exact = here.clone().find(|(x, _)| x == u);
        exact.or_else(|| here.next()).map(|(_, v)| v)
    }
}

pub struct Request<'a> {
    pub url: &'a Url,
    pub referer: Option<&'a str>,
    pub browser: &'a Browser,
    /// First byte and, inclusive, last byte.
    pub range: Option<(u64, Option<u64>)>,
    pub if_range: Option<&'a str>,
    /// Credentials given for this download; sent only to the original site.
    pub own: Option<&'a Credentials>,
    /// Saved credentials for exactly this scheme, host and port.
    pub saved: &'a dyn Fn(&Url) -> Option<Credentials>,
    pub logins: &'a Logins,
    /// The one the agent was made with.
    pub cancel: &'a Arc<AtomicBool>,
}

#[derive(Clone, Debug, Default)]
pub struct Head {
    pub status: u16,
    /// Absent if the server did not announce a trustworthy length.
    pub length: Option<u64>,
    pub range: Option<ContentRange>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub disposition: Option<Vec<u8>>,
    pub multipart: bool,
    pub retry_after: Option<Duration>,
    /// The site wants a login in a way we know. With its realm.
    pub challenge: Option<Option<String>>,
    /// Compressed for the transfer only: not the bytes of the file.
    pub encoded: bool,
}

pub struct Response {
    pub head: Head,
    pub url: Url,
    /// The login this answer was given to.
    pub login: Option<Credentials>,
    /// Logins that were answered with a redirect, and where.
    pub passed: Vec<(Url, Credentials)>,
    /// The redirects led from https back to http.
    pub downgraded: bool,
    pub body: Box<dyn Read + Send>,
}

#[derive(Debug, PartialEq)]
pub enum HttpError {
    /// Worth trying again.
    Transient(EngineError),
    Fatal(EngineError),
    /// The proxy wants credentials.
    ProxyAuth,
}

/// Follows redirects and decides who gets to see credentials.
pub struct Hops {
    origin: (String, Option<u16>),
    secure: bool,
    same_site: bool,
    downgraded: bool,
}

fn site(u: &Url) -> (String, Option<u16>) {
    (
        u.host_str().unwrap_or("").to_ascii_lowercase(),
        u.port_or_known_default(),
    )
}

impl Hops {
    pub fn new(u: &Url) -> Self {
        Hops {
            origin: site(u),
            secure: u.scheme() == "https",
            same_site: true,
            downgraded: false,
        }
    }
    /// Once left, the original site's credentials are never sent again.
    pub fn visit(&mut self, u: &Url) {
        let https = u.scheme() == "https";
        if self.secure && !https {
            self.downgraded = true;
        }
        self.secure |= https;
        let (host, port) = site(u);
        // http -> https on the default ports is the usual upgrade, not another site.
        let upgrade = https && self.origin.1 == Some(80) && port == Some(443);
        if host != self.origin.0 || (port != self.origin.1 && !upgrade) {
            self.same_site = false;
        }
    }
    pub fn may_send_own(&self) -> bool {
        self.same_site && !self.downgraded
    }
    pub fn may_send_saved(&self) -> bool {
        !self.downgraded
    }
}

fn text(h: &HeaderMap, n: HeaderName) -> Option<String> {
    h.get(n)
        .map(|v| latin1_or_utf8(v.as_bytes()).trim().to_string())
        .filter(|v| !v.is_empty() && v.len() <= 1024)
}

fn all_offers(h: &HeaderMap) -> Vec<Offer> {
    let all = h.get_all(header::WWW_AUTHENTICATE).iter();
    all.flat_map(|v| offers(v.as_bytes())).collect()
}

fn read_head(status: u16, h: &HeaderMap, url: &Url) -> Head {
    Head {
        status,
        length: if h.contains_key(header::TRANSFER_ENCODING) {
            None
        } else {
            text(h, header::CONTENT_LENGTH).and_then(|v| parse_content_length(&v))
        },
        range: text(h, header::CONTENT_RANGE).and_then(|v| parse_content_range(&v)),
        // Only values that can be sent back in If-Range.
        etag: text(h, header::ETAG).filter(|v| v.bytes().all(|b| (0x20..0x7f).contains(&b))),
        last_modified: text(h, header::LAST_MODIFIED)
            .filter(|v| httpdate::parse_http_date(v).is_ok()),
        disposition: h
            .get(header::CONTENT_DISPOSITION)
            .map(|v| v.as_bytes().to_vec()),
        multipart: text(h, header::CONTENT_TYPE)
            .is_some_and(|v| v.to_ascii_lowercase().starts_with("multipart/byteranges")),
        retry_after: text(h, header::RETRY_AFTER)
            .and_then(|v| parse_retry_after(&v, SystemTime::now())),
        challenge: digest::choose(&all_offers(h)).map(|(_, realm)| realm),
        encoded: encoded(h, url),
    }
}

/// Is there a Content-Encoding that is not simply the format of the file itself? Many
/// servers label a `.gz` file that way; it is saved as it comes.
fn encoded(h: &HeaderMap, url: &Url) -> bool {
    let kind = text(h, header::CONTENT_TYPE)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let kind = kind.split(';').next().unwrap_or("").trim().to_string();
    let path = url.path().to_ascii_lowercase();
    let all: Vec<String> = h
        .get_all(header::CONTENT_ENCODING)
        .iter()
        .flat_map(|v| {
            let v = latin1_or_utf8(v.as_bytes()).to_ascii_lowercase();
            v.split(',')
                .map(|x| x.trim().to_string())
                .collect::<Vec<_>>()
        })
        .collect();
    all.iter().any(|e| {
        let (ends, types): (&[&str], &[&str]) = match e.as_str() {
            "" | "identity" => return false,
            "gzip" | "x-gzip" => (
                &[".gz", ".tgz", ".svgz"],
                &[
                    "application/gzip",
                    "application/x-gzip",
                    "application/x-tgz",
                ],
            ),
            "br" => (&[".br"], &[]),
            "zstd" => (&[".zst", ".tzst"], &["application/zstd"]),
            "compress" | "x-compress" => (&[".z"], &["application/x-compress"]),
            "bzip2" | "x-bzip2" => (&[".bz2", ".tbz2"], &["application/x-bzip2"]),
            "xz" | "x-xz" => (&[".xz", ".txz"], &["application/x-xz"]),
            _ => (&[], &[]),
        };
        !ends.iter().any(|x| path.ends_with(x)) && !types.contains(&kind.as_str())
    })
}

fn basic_value(c: &Credentials) -> Option<HeaderValue> {
    let b = base64(format!("{}:{}", c.user, c.password.0).as_bytes());
    let mut v = HeaderValue::from_str(&format!("Basic {b}")).ok()?;
    v.set_sensitive(true);
    Some(v)
}

/// What the proxy gets to see with this very request. With https the tunnel takes care of it, and
/// inside of that it would reach the site.
fn proxy_login(proxy: Option<&Proxy>, to: &Url) -> Option<HeaderValue> {
    let p = proxy.filter(|_| to.scheme() == "http")?;
    basic_value(&Credentials {
        user: p.username()?.into(),
        password: dm_api::Secret(p.password().unwrap_or("").into()),
    })
}

/// Some characters that the URL standard leaves alone are refused by the `http` crate.
fn request_target(u: &Url) -> String {
    let s = u.as_str();
    if s.parse::<ureq::http::Uri>().is_ok() {
        return s.to_string();
    }
    s.chars()
        .map(|c| match c {
            '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '|' | '}' | ' ' => {
                format!("%{:02X}", c as u32)
            }
            c => c.to_string(),
        })
        .collect()
}

/// The browsers' default, "strict-origin-when-cross-origin": everything for the same site, just
/// the site for others, and nothing from https to http.
fn referer_for(r: Url, to: &Url) -> Option<Url> {
    if r.origin() == to.origin() {
        return Some(r);
    }
    if r.scheme() == "https" && to.scheme() == "http" {
        return None;
    }
    r.join("/").ok()
}

/// Would the site have answered better with a login? Some never ask for one: they lead to a page
/// where one logs in, or say that there is no such file.
fn misses_login(status: u16, h: &HeaderMap) -> bool {
    let kind = text(h, header::CONTENT_TYPE).unwrap_or_default();
    match status {
        200..=299 => kind.to_ascii_lowercase().starts_with("text/html"),
        416 => false,
        // Often said to those only who are not logged in.
        429 | 503 => true,
        s => !retryable_status(s),
    }
}

type Answer = ureq::http::Response<Body>;

/// Sends the login in the way the site wants. As long as that is unknown the first request goes
/// without: Basic would give the password away to a site that takes care not to be told it.
/// Returns the login too, if it was sent.
fn with_login(
    logins: &Logins,
    url: &Url,
    login: Option<Credentials>,
    call: impl Fn(Option<HeaderValue>) -> Result<Answer, HttpError>,
) -> Result<(Answer, Option<Credentials>), HttpError> {
    let Some(c) = login else {
        return Ok((call(None)?, None));
    };
    let uri: Option<ureq::http::Uri> = request_target(url).parse().ok();
    let uri = uri.as_ref().and_then(|u| u.path_and_query());
    let uri = uri.map_or("/", |p| p.as_str());
    let mut way = logins.get(url, &c.user);
    // The site has told it only just now, so it cannot be out of date.
    let mut fresh = false;
    let mut left = 4;
    loop {
        let value = match &way {
            None => None,
            Some(Scheme::Basic) => basic_value(&c),
            Some(Scheme::Digest(d)) => d.answer(&c, uri),
        };
        let sent = value.is_some();
        let r = call(value)?;
        left -= 1;
        let status = r.status().as_u16();
        let offers = all_offers(r.headers());
        let offer = digest::choose(&offers).map(|(s, _)| s);
        let next = match (&way, offer) {
            (None, Some(s)) if status == 401 => Some(s),
            // It may accept Basic without saying so, unless it wants a Digest we cannot do.
            (None, None) if status == 401 => {
                let digest = offers.iter().any(|o| o.scheme == "digest");
                (!digest).then_some(Scheme::Basic)
            }
            (None, _) => misses_login(status, r.headers()).then_some(Scheme::Basic),
            (Some(Scheme::Basic), Some(s @ Scheme::Digest(_))) if status == 401 => Some(s),
            (Some(Scheme::Digest(_)), Some(Scheme::Digest(d))) if status == 401 => {
                let again = d.stale || !fresh;
                let new = logins.learn(url, &c.user, Scheme::Digest(d));
                again.then_some(new)
            }
            _ => None,
        };
        match next {
            Some(s) if left > 0 => way = Some(logins.learn(url, &c.user, s)),
            _ => return Ok((r, sent.then_some(c))),
        }
        fresh = true;
    }
}

pub fn send(agent: &Agent, req: &Request) -> Result<Response, HttpError> {
    if req.url.scheme() == "ftp" {
        return crate::ftp::send(agent, req);
    }
    let mut url = req.url.clone();
    let mut hops = Hops::new(&url);
    let mut passed = Vec::new();
    let mut referer = req.referer.and_then(|r| Some(web_url(r).ok()?.0));
    for _ in 0..=MAX_REDIRECTS {
        // Once shortened for one site, it stays so for the rest of the way.
        referer = referer.and_then(|r| referer_for(r, &url));
        let call = |login: Option<HeaderValue>| {
            let mut b = agent.get(request_target(&url));
            if let Some((a, z)) = req.range {
                let z = z.map(|z| z.to_string()).unwrap_or_default();
                b = b.header("Range", format!("bytes={a}-{z}"));
                if let Some(v) = req.if_range {
                    b = b.header("If-Range", v);
                }
            }
            if let Some(r) = &referer {
                b = b.header("Referer", r.as_str());
            }
            if let Some(v) = &req.browser.user_agent {
                b = b.header("User-Agent", v);
            }
            if let Some(v) = req.browser.cookies_for(&url) {
                b = b.header("Cookie", v);
            }
            if let Some(v) = login {
                b = b.header("Authorization", v);
            }
            let proxy = agent.config().proxy();
            if let Some(v) = proxy_login(proxy, &url) {
                b = b.header("Proxy-Authorization", v);
            }
            let r = b.call().map_err(map_error)?;
            // Of a tunnel ureq says so itself.
            match r.status().as_u16() {
                407 if proxy.is_some() && url.scheme() == "http" => Err(HttpError::ProxyAuth),
                _ => Ok(r),
            }
        };
        let own = req.own.filter(|_| hops.may_send_own()).cloned();
        let login = own.or_else(|| hops.may_send_saved().then(|| (req.saved)(&url)).flatten());
        let (r, login) = with_login(req.logins, &url, login, call)?;
        let status = r.status().as_u16();
        let location = r.headers().get(header::LOCATION);
        if let (301 | 302 | 303 | 307 | 308, Some(l)) = (status, location) {
            let next = latin1_or_utf8(l.as_bytes());
            let next = url
                .join(next.trim())
                .map_err(|_| HttpError::Fatal(EngineError::Protocol("bad redirect".into())))?;
            passed.extend(login.map(|c| (url.clone(), c)));
            // Credentials inside a redirect are dropped by web_url.
            url = web_url(next.as_str()).map_err(HttpError::Fatal)?.0;
            hops.visit(&url);
            continue;
        }
        // Cloudflare's check for a real browser. Not ours to pass.
        if r.headers()
            .get("cf-mitigated")
            .is_some_and(|v| v == "challenge")
        {
            return Err(HttpError::Fatal(EngineError::BrowserOnly));
        }
        return Ok(Response {
            head: read_head(status, r.headers(), &url),
            url,
            login,
            passed,
            downgraded: hops.downgraded,
            body: Box::new(r.into_body().into_reader()),
        });
    }
    Err(HttpError::Fatal(EngineError::TooManyRedirects))
}

pub fn map_error(e: ureq::Error) -> HttpError {
    use ureq::Error as E;
    use HttpError::*;
    match e {
        // What rustls has to say: a bad certificate, or no version in common. A connection that
        // broke is of another kind.
        #[cfg(not(windows))]
        E::Io(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            Fatal(EngineError::Tls(e.to_string()))
        }
        E::Io(e) => Transient(io_error(&e)),
        E::Timeout(ureq::Timeout::Resolve) => Transient(EngineError::Dns),
        E::Timeout(_) => Transient(EngineError::Timeout),
        E::HostNotFound => Transient(EngineError::Dns),
        E::ConnectionFailed => Transient(EngineError::Connect),
        #[cfg(windows)]
        E::NativeTls(e) => tls_error(e.to_string()),
        E::Tls(e) => Fatal(EngineError::Tls(e.into())),
        E::TlsRequired => Fatal(EngineError::Tls("no secure connection".into())),
        E::ConnectProxyFailed(m) if m.contains("responded 407") => ProxyAuth,
        E::ConnectProxyFailed(m) => Transient(EngineError::Protocol(m)),
        E::Protocol(e) => Transient(EngineError::Protocol(e.to_string())),
        E::LargeResponseHeader(..) => Fatal(EngineError::Protocol("header too large".into())),
        E::BadUri(_) | E::Http(_) => Fatal(EngineError::InvalidUrl),
        E::InvalidProxyUrl => Fatal(EngineError::InvalidInput("proxy address".into())),
        e => Fatal(EngineError::Protocol(e.to_string())),
    }
}

/// Windows reports what is wrong with a certificate or protocol as a negative error code.
/// Anything else during the handshake means that the connection broke.
#[cfg(windows)]
fn tls_error(m: String) -> HttpError {
    if m.contains("(os error -") {
        HttpError::Fatal(EngineError::Tls(m))
    } else {
        HttpError::Transient(EngineError::Tls(m))
    }
}

fn io_error(e: &std::io::Error) -> EngineError {
    use std::io::ErrorKind::*;
    match e.kind() {
        ConnectionRefused | HostUnreachable | NetworkUnreachable | NetworkDown
        | AddrNotAvailable | PermissionDenied | NotConnected => EngineError::Connect,
        TimedOut | WouldBlock => EngineError::Timeout,
        _ => EngineError::Disconnected,
    }
}

/// An error while reading a body.
pub fn body_error(e: std::io::Error) -> EngineError {
    match map_error(ureq::Error::from(e)) {
        HttpError::Transient(e) | HttpError::Fatal(e) => e,
        HttpError::ProxyAuth => EngineError::Disconnected,
    }
}

/// Is this status worth another try later?
pub fn retryable_status(s: u16) -> bool {
    matches!(s, 408 | 425 | 429 | 500 | 502 | 503 | 504)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn urls() {
        let (p, c) = parse_url(" https://ann:p%40ss@Example.com/a#frag ").unwrap();
        assert_eq!(p.as_str(), "https://example.com/a");
        let c = c.unwrap();
        assert_eq!((c.user.as_str(), c.password.0.as_str()), ("ann", "p@ss"));
        for s in ["ftps://h/x", "file:///c:/x", "javascript:1", "data:,x"] {
            assert_eq!(parse_url(s).unwrap_err(), EngineError::UnsupportedScheme);
        }
        for s in ["", "h/x", "http://", "http://h:0/", "http://h:99999/"] {
            assert_eq!(parse_url(s).unwrap_err(), EngineError::InvalidUrl, "{s}");
        }
        let (p, c) = parse_url("ftp://ann:pw@h:21/a%20b#x").unwrap();
        assert_eq!(
            (p.as_str(), c.unwrap().user.as_str()),
            ("ftp://h/a%20b", "ann")
        );
        assert_eq!(
            web_url("ftp://h/x").unwrap_err(),
            EngineError::UnsupportedScheme
        );
        assert_eq!(
            parse_url("ftp://h/%0a").unwrap_err(),
            EngineError::InvalidUrl
        );
    }

    #[test]
    fn credentials_stay_home() {
        let own = |chain: &[&str]| {
            let mut h = Hops::new(&u(chain[0]));
            chain[1..].iter().for_each(|x| h.visit(&u(x)));
            (h.may_send_own(), h.may_send_saved())
        };
        assert_eq!(own(&["https://a/"]), (true, true));
        assert_eq!(own(&["https://a/", "https://a/2"]), (true, true));
        assert_eq!(own(&["http://a/", "https://a/2"]), (true, true));
        assert_eq!(own(&["https://a/", "https://b/"]), (false, true));
        assert_eq!(
            own(&["https://a/", "https://b/", "https://a/"]),
            (false, true)
        );
        assert_eq!(own(&["https://a/", "https://a:8443/"]), (false, true));
        assert_eq!(own(&["https://a/", "http://a/"]), (false, false));
        assert_eq!(
            own(&["http://a/", "https://b/", "http://b/"]),
            (false, false)
        );
    }

    #[test]
    fn transfer_compression() {
        let e = |enc: &str, kind: &str, url: &str| {
            let mut h = HeaderMap::new();
            h.insert("content-encoding", enc.parse().unwrap());
            h.insert("content-type", kind.parse().unwrap());
            encoded(&h, &u(url))
        };
        assert!(e("gzip", "text/html", "http://h/a.html"));
        assert!(e("br", "application/gzip", "http://h/a.gz"));
        assert!(e("identity, gzip", "", "http://h/a?x=.gz"));
        assert!(!e("Identity", "", "http://h/a"));
        assert!(!e("x-gzip", "", "http://h/a.TAR.GZ?x"));
        assert!(!e("gzip", "Application/X-Gzip; a=b", "http://h/a"));
        assert!(!encoded(&HeaderMap::new(), &u("http://h/a")));
    }

    #[cfg(not(windows))]
    #[test]
    fn broken_handshake_or_bad_certificate() {
        use std::io::ErrorKind::*;
        let e = |k| map_error(ureq::Error::Io(std::io::Error::new(k, "x")));
        assert!(matches!(
            e(InvalidData),
            HttpError::Fatal(EngineError::Tls(_))
        ));
        for k in [UnexpectedEof, ConnectionReset] {
            assert!(matches!(e(k), HttpError::Transient(_)));
        }
    }

    #[cfg(windows)]
    #[test]
    fn broken_handshake_or_bad_certificate() {
        let e = |m: &str| tls_error(m.into());
        assert!(matches!(
            e("expired (os error -2146762495)"),
            HttpError::Fatal(_)
        ));
        assert!(matches!(
            e("reset (os error 10054)"),
            HttpError::Transient(_)
        ));
        assert!(matches!(e("unexpected EOF"), HttpError::Transient(_)));
    }

    #[test]
    fn odd_urls_can_be_sent() {
        for s in [
            "http://h/a|b?q={x}^`\"<>",
            "http://h/é ü?ö",
            "http://[::1]:8/x",
        ] {
            assert!(
                request_target(&u(s)).parse::<ureq::http::Uri>().is_ok(),
                "{s}"
            );
        }
    }

    #[test]
    fn referers() {
        let r = |from: &str, to: &str| referer_for(u(from), &u(to)).map(String::from);
        let page = "https://a.test/dir/page?q=1";
        let site = Some("https://a.test/".to_string());
        assert_eq!(r(page, "https://a.test:443/f").as_deref(), Some(page));
        for to in [
            "https://b.test/f",
            "https://sub.a.test/f",
            "https://a.test:8443/f",
        ] {
            assert_eq!(r(page, to), site, "{to}");
        }
        assert_eq!(r(page, "http://a.test/f"), None);
        assert_eq!(r(page, "http://b.test/f"), None);
        let up = r("http://a.test:81/page", "https://a.test/f");
        assert_eq!(up.as_deref(), Some("http://a.test:81/"));
    }

    #[test]
    fn cookies_stay_home() {
        let c = |url: &str, header: &str| SiteCookies {
            url: url.into(),
            header: dm_api::Secret(header.into()),
        };
        let b = Browser::new(
            &[
                c("https://a.test/", "s=1"),
                c("https://a.test/deep/f", "s=1; p=2"),
                c("http://a.test/", "plain=1"),
                c("https://a.test:8443/", "port=1"),
                c("https://x.test/", "bad\r\nA: b"),
            ],
            Some("Mozilla/5.0"),
        );
        let sent = |s: &str| {
            b.cookies_for(&u(s))
                .map(|v| v.to_str().unwrap().to_string())
        };
        assert_eq!(sent("https://A.test:443/f?q").as_deref(), Some("s=1"));
        assert_eq!(sent("https://a.test/deep/f").as_deref(), Some("s=1; p=2"));
        assert_eq!(sent("http://a.test/f").as_deref(), Some("plain=1"));
        assert_eq!(sent("https://a.test:8443/").as_deref(), Some("port=1"));
        for s in [
            "https://a.test:444/",
            "http://a.test:443/",
            "https://b.a.test/",
            "https://test/",
            "https://x.test/",
        ] {
            assert_eq!(sent(s), None, "{s}");
        }
        assert!(!format!("{b:?}").contains("plain"));
    }

    #[test]
    fn proxy_login_stays_out_of_the_tunnel() {
        let to = |user: Option<&str>, to: &str| {
            let mut b = Proxy::builder(ProxyProtocol::Http).host("p").port(1);
            if let Some(user) = user {
                b = b.username(user).password("p:w");
            }
            proxy_login(b.build().ok().as_ref(), &u(to))
        };
        assert_eq!(to(Some("u"), "http://h/").unwrap(), "Basic dTpwOnc=");
        assert_eq!(to(Some("u"), "https://h/"), None);
        assert_eq!(to(None, "http://h/"), None);
        assert_eq!(proxy_login(None, &u("http://h/")), None);
    }

    #[test]
    fn password_is_not_printed() {
        let v = basic_value(&Credentials {
            user: "u".into(),
            password: dm_api::Secret("p".into()),
        });
        assert_eq!(format!("{:?}", v.unwrap()), "Sensitive");
    }
}
