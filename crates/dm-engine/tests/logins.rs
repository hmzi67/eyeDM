//! A login that is to be remembered is only stored once the server has accepted it.
mod common;
use common::*;
use dm_api::*;
use dm_testserver::{Ask, Resource, TestServer};

const MB: u64 = 1 << 20;

fn answer(r: &Rig, prompt: PromptId, value: Credentials) -> usize {
    let from = r.mark();
    let answer = Answer::Credentials {
        value,
        remember: true,
    };
    r.send(Command::Answer { prompt, answer });
    from
}

fn locked(size: u64, seed: u64) -> Resource {
    let mut f = Resource::new(size, seed);
    f.auth = Some(("ann".into(), "right".into()));
    f
}

/// Everything in the files with the stored logins, the backup included.
fn stored(r: &Rig) -> Vec<Vec<u8>> {
    all_files(&r.data())
        .into_iter()
        .filter(|(p, _)| p.to_string_lossy().contains("secrets"))
        .map(|(_, b)| b)
        .collect()
}

fn use_proxy(r: &Rig, proxy: &TestServer) {
    r.settings(|s| {
        s.proxy = ProxyMode::Http {
            host: "127.0.0.1".into(),
            port: proxy.port(),
        }
    });
}

#[test]
fn wrong_then_right() {
    let r = Rig::new();
    r.server.set("/a", locked(50_000, 1));
    let id = r.add(r.item("/a", "a.bin"));
    let (p, _) = r.prompt(0, id);
    let from = answer(&r, p, creds("ann", "wrong"));
    let (p, _) = r.prompt(from, id);
    assert!(stored(&r).is_empty(), "a rejected login was stored");
    let from = answer(&r, p, creds("ann", "right"));
    r.complete(from, id);
    r.check("a.bin", 1, 50_000);
    // For exactly this scheme, host and port.
    let all = stored(&r).concat();
    let text = String::from_utf8_lossy(&all);
    assert!(text.contains(&format!("site:http://127.0.0.1:{}\"", r.server.port())));
    assert!(!text.contains("https:"));
    r.close();
    r.open();
    let id = r.add(r.item("/a", "b.bin"));
    r.complete(0, id);
}

#[test]
fn wrong_over_a_good_one() {
    let r = Rig::new();
    r.server.set("/a", locked(50_000, 1));
    let id = r.add(r.item("/a", "a.bin"));
    let (p, _) = r.prompt(0, id);
    let from = answer(&r, p, creds("ann", "right"));
    r.complete(from, id);
    let before = stored(&r);
    assert!(!before.is_empty());

    // For a while the server wants something else.
    let set = |pw: &str| {
        let auth = Some(("ann".into(), pw.into()));
        r.server.edit("/a", |f| f.auth = auth);
    };
    set("other");
    let id = r.add(r.item("/a", "b.bin"));
    let (p, _) = r.prompt(0, id);
    let from = answer(&r, p, creds("ann", "wrong"));
    r.prompt(from, id);
    assert_eq!(stored(&r), before);
    set("right");
    // The good one is still in use, before and after a restart.
    let c = r.add(r.item("/a", "c.bin"));
    r.complete(0, c);
    r.close();
    r.open();
    let d = r.add(r.item("/a", "d.bin"));
    r.complete(0, d);
    let from = r.mark();
    r.send(Command::Resume(vec![id]));
    r.complete(from, id);
}

#[test]
fn stopped_or_deleted_before_acceptance() {
    let r = Rig::new();
    r.server.set("/a", locked(50_000, 1));
    for delete in [false, true] {
        let id = r.add(r.item("/a", "a.bin"));
        let (p, _) = r.prompt(0, id);
        // Neither accepted nor rejected: the server is busy.
        r.server
            .edit("/a", |f| f.errors = vec![(503, Some(60)); 9].into());
        let from = answer(&r, p, creds("ann", "right"));
        r.wait_status(from, id, |s| matches!(s, Status::WaitingRetry { .. }));
        if delete {
            r.send(Command::Delete {
                ids: vec![id],
                files: DeleteFiles::TempOnly,
            });
            r.wait(from, |e| matches!(e, Event::Removed(_)).then_some(()));
        } else {
            r.stop(id);
        }
        r.server.edit("/a", |f| f.errors.clear());
        let from = r.mark();
        if !delete {
            r.send(Command::Resume(vec![id]));
            r.prompt(from, id);
        }
        let other = r.add(r.item("/a", "x.bin"));
        r.prompt(from, other);
        assert!(stored(&r).is_empty());
    }
}

#[test]
fn proxy_login() {
    let r = Rig::new();
    let proxy = TestServer::start().unwrap();
    proxy.enable_proxy(Some(("bob".into(), "right".into())));
    r.server.set("/a", Resource::new(50_000, 1));
    use_proxy(&r, &proxy);
    let id = r.add(r.item("/a", "a.bin"));
    let (p, _) = r.prompt(0, id);
    let from = answer(&r, p, creds("bob", "wrong"));
    let (p, _) = r.prompt(from, id);
    assert!(stored(&r).is_empty(), "a rejected login was stored");
    let from = answer(&r, p, creds("bob", "right"));
    r.complete(from, id);
    let before = stored(&r);
    assert!(!before.is_empty());

    proxy.enable_proxy(Some(("bob".into(), "other".into())));
    let id = r.add(r.item("/a", "b.bin"));
    let (p, _) = r.prompt(0, id);
    let from = answer(&r, p, creds("bob", "wrong"));
    r.prompt(from, id);
    r.stop(id);
    assert_eq!(stored(&r), before);
    proxy.enable_proxy(Some(("bob".into(), "right".into())));
    r.close();
    r.open();
    let id = r.add(r.item("/a", "c.bin"));
    r.complete(0, id);
}

#[test]
fn proxy_login_stopped_before_acceptance() {
    let r = Rig::new();
    let proxy = TestServer::start().unwrap();
    proxy.enable_proxy(Some(("bob".into(), "right".into())));
    r.server.set("/a", Resource::new(50_000, 1));
    use_proxy(&r, &proxy);
    let id = r.add(r.item("/a", "a.bin"));
    let (p, _) = r.prompt(0, id);
    // The proxy is gone just then: nobody has judged the login.
    let port = proxy.port();
    drop(proxy);
    let from = answer(&r, p, creds("bob", "right"));
    r.wait_status(from, id, |s| matches!(s, Status::Failed(_)));
    let proxy = TestServer::on_port(port).unwrap();
    proxy.enable_proxy(Some(("bob".into(), "right".into())));
    let from = r.mark();
    r.send(Command::Resume(vec![id]));
    r.prompt(from, id);
    assert!(stored(&r).is_empty());
}

/// The site answers the login with a redirect, which may as well lead to a login page. The
/// download goes on with it, but it is not remembered.
#[test]
fn a_redirect_is_not_acceptance() {
    let r = Rig::new();
    let other = TestServer::start().unwrap();
    other.set("/x", {
        let mut f = Resource::new(400_000, 1);
        f.throttle = Some(200_000);
        f
    });
    let mut f = Resource::redirect(302, other.url("/x"));
    f.auth = Some(("ann".into(), "right".into()));
    r.server.set("/a", f);
    let id = r.add(r.item("/a", "a.bin"));
    let (p, _) = r.prompt(0, id);
    answer(&r, p, creds("ann", "right"));
    r.until("data", || r.downloaded(id) > 100_000);
    r.stop(id);
    assert!(stored(&r).is_empty());
    let from = r.mark();
    r.send(Command::Resume(vec![id]));
    r.complete(from, id);
    r.check("a.bin", 1, 400_000);
    assert!(stored(&r).is_empty());
    assert!(other.log().iter().all(|l| l.authorization.is_none()));
}

/// Whatever a proxy sent on must not have the proxy's login in it.
fn never_seen(r: &Rig) {
    let log = r.server.log();
    assert!(log.iter().all(|l| l.proxy_authorization.is_none()));
}

/// Many proxies allow CONNECT to port 443 only.
#[test]
fn proxy_without_tunnels_for_http() {
    let r = Rig::new();
    let proxy = TestServer::start().unwrap();
    proxy.enable_proxy(Some(("bob".into(), "right".into())));
    proxy.refuse_tunnels();
    let mut f = locked(MB, 1);
    f.throttle = Some(250_000);
    r.server.set("/f", f);
    r.server.set("/a", Resource::redirect(302, "/f?x=%20y"));
    use_proxy(&r, &proxy);
    let mut a = r.item("/a", "a.bin");
    a.request.credentials = Some(creds("ann", "right"));
    let id = r.add(a);
    let (p, kind) = r.prompt(0, id);
    assert!(matches!(kind, PromptKind::AuthRequired { proxy: true, .. }));
    assert!(r.server.log().is_empty());
    let from = answer(&r, p, creds("bob", "right"));
    r.complete(from, id);
    r.check("a.bin", 1, MB);
    let (whole, tunnels) = proxy.proxied();
    assert!(whole >= 4 && tunnels == 0, "{whole} {tunnels}");
    assert!(r.server.log().iter().any(|l| l.path == "/f?x=%20y"));
    never_seen(&r);
}

#[test]
fn https_still_goes_through_a_tunnel() {
    let r = Rig::new();
    let proxy = TestServer::start().unwrap();
    proxy.enable_proxy(Some(("bob".into(), "right".into())));
    let https = r.server.url("/x").replace("http:", "https:");
    r.server.set("/a", Resource::redirect(302, https));
    use_proxy(&r, &proxy);
    let secret = |value| Command::SetSecret {
        slot: SecretSlot::Proxy,
        value,
    };
    r.send(secret(Some(creds("bob", "right"))));
    // The server has no TLS, so this cannot work out.
    assert!(r.probe(r.item("/a", "").request).is_err());
    assert_eq!(proxy.proxied(), (1, 1));
    let log = proxy.log();
    assert!(log.iter().all(|l| l.proxy_authorization.is_some()));
    assert_eq!(log[1].method, "CONNECT");
    never_seen(&r);
}

/// The proxy cannot reach the site: worth trying again, and no proof of the login.
#[test]
fn error_made_by_the_proxy() {
    let r = Rig::new();
    let proxy = TestServer::start().unwrap();
    proxy.enable_proxy(Some(("bob".into(), "right".into())));
    use_proxy(&r, &proxy);
    let site = TestServer::start().unwrap();
    let port = site.port();
    let mut a = r.item("/a", "a.bin");
    a.request.url = site.url("/a");
    drop(site);
    let id = r.add(a);
    let (p, _) = r.prompt(0, id);
    let from = answer(&r, p, creds("bob", "right"));
    assert_eq!(r.failed(from, id), EngineError::Http { status: 502 });
    assert!(proxy.log().len() > 2, "tried again");
    assert!(stored(&r).is_empty());
    let site = TestServer::on_port(port).unwrap();
    site.set("/a", Resource::new(5000, 1));
    let from = r.mark();
    r.send(Command::Resume(vec![id]));
    let (p, _) = r.prompt(from, id);
    let from = answer(&r, p, creds("bob", "right"));
    r.complete(from, id);
    assert!(!stored(&r).is_empty());
}

const DIGEST: Ask = Ask::Digest {
    qop: true,
    basic: false,
    uses: 0,
    stale: true,
};

/// Throttled, so that several connections are worth it.
fn digest(ask: Ask) -> Resource {
    let mut f = locked(4 * MB, 1);
    f.throttle = Some(400_000);
    f.ask = ask;
    f
}

fn with_login(r: &Rig, path: &str, file: &str, password: &str) -> DownloadId {
    let mut a = r.item(path, file);
    a.request.credentials = Some(creds("ann", password));
    r.add(a)
}

/// What the server was sent as logins.
fn sent(s: &TestServer) -> Vec<String> {
    let log = s.log().into_iter();
    log.filter_map(|l| l.authorization).collect()
}

fn part(login: &str, key: &str) -> String {
    let at = login.split(", ").find_map(|p| p.strip_prefix(key));
    at.unwrap_or("").to_string()
}

fn no_basic(s: &TestServer) {
    let all = sent(s);
    assert!(all.iter().all(|a| a.starts_with("Digest ")), "{all:?}");
}

#[test]
fn digest_over_several_connections() {
    let r = Rig::new();
    r.server.set("/a%20b", digest(DIGEST));
    let id = with_login(&r, "/a%20b?x=%22y%22&z", "a.bin", "right");
    r.complete(0, id);
    r.check("a.bin", 1, 4 * MB);
    no_basic(&r.server);
    let all = sent(&r.server);
    assert!(all.len() >= 4, "{}", all.len());
    assert!(all.iter().all(|a| part(a, "nonce=") == "\"n0\""));
    let mut counts: Vec<_> = all.iter().map(|a| part(a, "nc=")).collect();
    counts.sort();
    let expected: Vec<_> = (1..=all.len()).map(|n| format!("{n:08x}")).collect();
    assert_eq!(counts, expected);
    // Asked once, for all connections.
    assert_eq!(r.server.log().len(), all.len() + 1);
}

/// The old form, together with Basic: the password itself is never sent.
#[test]
fn digest_is_preferred_to_basic() {
    for qop in [true, false] {
        let r = Rig::new();
        let ask = Ask::Digest {
            qop,
            basic: true,
            uses: 0,
            stale: true,
        };
        r.server.set("/a", digest(ask));
        let id = r.add(r.item("/a", "a.bin"));
        let (p, kind) = r.prompt(0, id);
        assert!(
            matches!(&kind, PromptKind::AuthRequired { realm: Some(x), .. } if x == "test \"realm\""),
            "{kind:?}"
        );
        let from = answer(&r, p, creds("ann", "right"));
        r.complete(from, id);
        r.check("a.bin", 1, 4 * MB);
        // The stored login after a restart, when nothing is known about the site.
        r.close();
        r.open();
        let id = r.add(r.item("/a", "b.bin"));
        r.complete(0, id);
        assert!(!sent(&r.server).is_empty());
        no_basic(&r.server);
    }
}

#[test]
fn digest_with_a_wrong_password() {
    let r = Rig::new();
    r.server.set("/a", digest(DIGEST));
    let id = with_login(&r, "/a", "a.bin", "wrong");
    let (p, _) = r.prompt(0, id);
    assert!(r.server.log().len() <= 3, "{:?}", r.server.log());
    let from = answer(&r, p, creds("ann", "wrong too"));
    let (p, _) = r.prompt(from, id);
    assert!(r.server.log().len() <= 6, "{:?}", r.server.log());
    assert!(stored(&r).is_empty());
    let from = answer(&r, p, creds("ann", "right"));
    r.complete(from, id);
    r.check("a.bin", 1, 4 * MB);
    no_basic(&r.server);
}

/// The server wants a new nonce again and again. Not every server says that this is the reason.
#[test]
fn digest_with_short_lived_nonces() {
    for stale in [true, false] {
        let r = Rig::new();
        let ask = Ask::Digest {
            qop: true,
            basic: false,
            uses: 3,
            stale,
        };
        r.server.set("/a", digest(ask));
        let id = with_login(&r, "/a", "a.bin", "right");
        r.complete(0, id);
        r.check("a.bin", 1, 4 * MB);
        let id = with_login(&r, "/a", "b.bin", "right");
        r.complete(0, id);
        let mut nonces: Vec<_> = sent(&r.server).iter().map(|a| part(a, "nonce=")).collect();
        nonces.sort();
        nonces.dedup();
        assert!(nonces.len() > 1, "{nonces:?}");
        no_basic(&r.server);
    }
}

/// A question that we cannot answer is no reason to send the password.
#[test]
fn unsupported_digest_gets_no_password() {
    let r = Rig::new();
    let only_int = "Digest realm=\"r\", nonce=\"n\", qop=\"auth-int\"";
    r.server.set("/a", digest(Ask::Other(only_int)));
    let id = with_login(&r, "/a", "a.bin", "right");
    assert_eq!(r.failed(0, id), EngineError::AuthRequired);
    assert_eq!(sent(&r.server), Vec::<String>::new());
}

/// Basic costs one more request for a site, not one for each connection or download.
#[test]
fn basic_is_asked_for_once() {
    let r = Rig::new();
    r.server.set("/a", digest(Ask::Basic));
    for file in ["a.bin", "b.bin"] {
        let from = r.mark();
        let id = with_login(&r, "/a", file, "right");
        r.complete(from, id);
    }
    let log = r.server.log();
    assert!(log.len() >= 7, "{}", log.len());
    assert_eq!(sent(&r.server).len() + 1, log.len());
}

/// Some sites turn away those who are not logged in with "too many requests".
#[test]
fn too_busy_for_strangers() {
    for status in [429, 503] {
        let r = Rig::new();
        let mut f = locked(50_000, 1);
        f.errors = vec![(status, Some(600))].into();
        r.server.set("/a", f);
        let id = with_login(&r, "/a", "a.bin", "right");
        r.complete(0, id);
        assert!(r.server.log()[1].authorization.is_some());
    }
}
