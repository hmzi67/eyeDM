//! Files from an FTP server.
mod common;
use common::*;
use dm_api::*;
use dm_testserver::{Cut, FtpServer};

const MB: u64 = 1 << 20;

fn start() -> (Rig, FtpServer) {
    let ftp = FtpServer::start().unwrap();
    ftp.file("pub/a b.bin", 3 * MB, 7);
    (Rig::new(), ftp)
}

fn item(r: &Rig, url: String, name: &str) -> AddDownload {
    let mut a = r.item("/", name);
    a.request.url = url;
    a
}

fn get(r: &Rig, ftp: &FtpServer, name: &str) -> DownloadId {
    r.add(item(r, ftp.url("pub/a%20b.bin"), name))
}

/// The commands sent with this verb, without it.
fn sent(ftp: &FtpServer, verb: &str) -> Vec<String> {
    let log = ftp.log().into_iter();
    log.filter_map(|l| Some(l.strip_prefix(verb)?.trim().to_string()))
        .collect()
}

#[test]
fn several_connections() {
    let (r, ftp) = start();
    ftp.options(|o| o.throttle = Some(300_000));
    let id = get(&r, &ftp, "a.bin");
    r.complete(0, id);
    r.check("a.bin", 7, 3 * MB);
    assert!(ftp.peak() >= 3, "{}", ftp.peak());
    assert!(sent(&ftp, "RETR").iter().all(|f| f == "pub/a b.bin"));
    assert_eq!(sent(&ftp, "USER")[0], "anonymous");
    let p = r
        .probe(item(&r, ftp.url("pub/a%20b.bin"), "").request)
        .unwrap();
    assert_eq!(p.file_name, "a b.bin");
    assert_eq!((p.size, p.resumable), (Some(3 * MB), true));
}

/// Also with the engine closed in between, or without the date as a sign of a change.
#[test]
fn stop_and_resume() {
    for (restart, no_mdtm) in [(false, false), (true, false), (true, true)] {
        let (r, ftp) = start();
        ftp.options(|o| {
            o.throttle = Some(300_000);
            o.no_mdtm = no_mdtm;
        });
        let id = get(&r, &ftp, "a.bin");
        r.until("data", || r.downloaded(id) > 200_000);
        r.stop(id);
        let have = r.downloaded(id);
        assert!(have < 3 * MB);
        ftp.options(|o| o.throttle = None);
        ftp.clear_log();
        if restart {
            r.close();
            r.open();
        }
        let from = r.mark();
        r.send(Command::Resume(vec![id]));
        r.complete(from, id);
        r.check("a.bin", 7, 3 * MB);
        assert!(sent(&ftp, "REST").iter().any(|n| n.len() > 5));
    }
}

/// The file is another one now.
#[test]
fn changed_in_between() {
    // Of another size, only with another date, or only with other data.
    for (size, no_mdtm) in [(3 * MB + 1, false), (3 * MB, false), (3 * MB, true)] {
        let (r, ftp) = start();
        ftp.options(|o| {
            o.throttle = Some(300_000);
            o.no_mdtm = no_mdtm;
        });
        let id = get(&r, &ftp, "a.bin");
        r.until("data", || r.downloaded(id) > 200_000);
        r.stop(id);
        ftp.file("pub/a b.bin", size, 8);
        let from = r.mark();
        r.send(Command::Resume(vec![id]));
        if no_mdtm {
            // Seen in the data itself: all of it anew, and no mixture.
            r.complete(from, id);
            r.check("a.bin", 8, size);
            continue;
        }
        let (_, kind) = r.prompt(from, id);
        assert!(matches!(kind, PromptKind::RemoteChanged { .. }), "{kind:?}");
    }
}

#[test]
fn logins() {
    let (r, ftp) = start();
    ftp.options(|o| o.login = Some(("ann".into(), "right pw".into())));
    let id = get(&r, &ftp, "a.bin");
    let (p, kind) = r.prompt(0, id);
    let host = format!("127.0.0.1:{}", ftp.port());
    assert!(
        matches!(&kind, PromptKind::AuthRequired { host: h, proxy: false, .. } if *h == host),
        "{kind:?}"
    );
    let answer = |prompt, pw: &str| {
        let from = r.mark();
        let value = creds("ann", pw);
        let answer = Answer::Credentials {
            value,
            remember: true,
        };
        r.send(Command::Answer { prompt, answer });
        from
    };
    let from = answer(p, "wrong");
    let (p, _) = r.prompt(from, id);
    let from = answer(p, "right pw");
    r.complete(from, id);
    r.check("a.bin", 7, 3 * MB);
    // Remembered.
    let id = get(&r, &ftp, "b.bin");
    r.complete(0, id);
    // From the address.
    let (r, _) = (Rig::new(), r);
    let url = ftp.url("pub/a%20b.bin");
    let id = r.add(item(&r, url.replace("//", "//ann:right%20pw@"), "c.bin"));
    r.complete(0, id);
    assert!(!r.info(id).url.contains("ann"));
}

#[test]
fn server_without_rest() {
    let (r, ftp) = start();
    ftp.options(|o| {
        o.no_rest = true;
        o.throttle = Some(1_000_000);
    });
    let id = get(&r, &ftp, "a.bin");
    r.complete(0, id);
    r.check("a.bin", 7, 3 * MB);
    assert_eq!(r.info(id).resumable, Some(false));
    assert_eq!(sent(&ftp, "RETR").len(), 1);
}

#[test]
fn server_that_knows_few_commands() {
    let (r, ftp) = start();
    ftp.options(|o| {
        o.no_size = true;
        o.no_mdtm = true;
        o.no_epsv = true;
    });
    let id = get(&r, &ftp, "a.bin");
    r.complete(0, id);
    r.check("a.bin", 7, 3 * MB);
    ftp.file("empty", 0, 1);
    ftp.options(|o| o.no_size = false);
    let id = r.add(item(&r, ftp.url("empty"), "e.bin"));
    r.complete(0, id);
    r.check("e.bin", 1, 0);
}

/// Whatever the server says about it, and whether or not it has told the size.
#[test]
fn a_short_transfer_is_not_complete() {
    for (no_size, reply) in [
        (false, "226 Done"),
        (false, "426 Aborted"),
        (true, "426 Aborted"),
    ] {
        let (r, ftp) = start();
        ftp.options(|o| {
            o.no_size = no_size;
            o.cut = Some(Cut {
                after: 100_000,
                times: 2,
                reply,
            });
        });
        let id = get(&r, &ftp, "a.bin");
        r.complete(0, id);
        r.check("a.bin", 7, 3 * MB);
        assert!(sent(&ftp, "RETR").len() >= 3);
    }
}

#[test]
fn the_address_in_pasv_is_ignored() {
    let (r, ftp) = start();
    ftp.options(|o| {
        o.no_epsv = true;
        o.lying_pasv = true;
    });
    let id = get(&r, &ftp, "a.bin");
    r.complete(0, id);
    r.check("a.bin", 7, 3 * MB);
    assert!(!sent(&ftp, "PASV").is_empty());
}

#[test]
fn few_connections_allowed() {
    let (r, ftp) = start();
    ftp.options(|o| {
        o.max_connections = Some(2);
        o.throttle = Some(300_000);
    });
    let id = get(&r, &ftp, "a.bin");
    r.complete(0, id);
    r.check("a.bin", 7, 3 * MB);
    assert!(ftp.peak() > 2 && ftp.log().len() < 60);
}

#[test]
fn what_is_refused() {
    let (r, ftp) = start();
    let refused = |path: &str| r.try_add(item(&r, ftp.url(path), "x.bin")).unwrap_err();
    for path in ["a%0D%0ADELE%20b", "a%0ab", "a%00b", "x?%0d%0aDELE%20b"] {
        assert_eq!(refused(path), EngineError::InvalidUrl, "{path}");
    }
    assert!(matches!(refused("pub/"), EngineError::InvalidInput(_)));
    let mut a = item(&r, ftp.url("x"), "x.bin");
    a.request.url = a.request.url.replace("//", "//ann%0d%0aDELE%20b:pw@");
    assert!(r.try_add(a).is_err());
    assert_eq!(ftp.log(), Vec::<String>::new());

    let id = r.add(item(&r, ftp.url("missing"), "x.bin"));
    assert_eq!(r.failed(0, id), EngineError::Http { status: 404 });

    // From a web site to an FTP server.
    ftp.clear_log();
    let to = dm_testserver::Resource::redirect(302, ftp.url("pub/a%20b.bin"));
    r.server.set("/a", to);
    let id = r.add(r.item("/a", "x.bin"));
    assert_eq!(r.failed(0, id), EngineError::UnsupportedScheme);

    // Not around the proxy.
    r.settings(|s| {
        s.proxy = ProxyMode::Http {
            host: "127.0.0.1".into(),
            port: r.server.port(),
        }
    });
    let id = get(&r, &ftp, "x.bin");
    assert!(matches!(r.failed(0, id), EngineError::InvalidInput(m) if m.contains("proxy")));
    assert_eq!(ftp.log(), Vec::<String>::new());
}

/// A page with a video is always on the web.
#[test]
fn videos_stay_on_the_web() {
    let (r, ftp) = start();
    let from = r.mark();
    r.send(Command::ProbeVideo {
        req: RequestId(77),
        page: VideoPage {
            url: ftp.url("pub/a%20b.bin"),
            streams: vec![],
            title: None,
            user_agent: None,
        },
    });
    let e = r.wait(from, |e| match e {
        Event::VideoProbed { result, .. } => Some(result.clone()),
        _ => None,
    });
    assert_eq!(e.unwrap_err(), EngineError::UnsupportedScheme);
    assert_eq!(ftp.log(), Vec::<String>::new());
}
