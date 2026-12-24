//! The links of a page (the site grabber).
mod common;
use common::*;
use dm_api::*;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

/// Answers each request with `reply`.
fn serve(reply: &'static str) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let mut c = c.unwrap();
            let lines = BufReader::new(c.try_clone().unwrap()).lines();
            lines
                .take_while(|l| !l.as_ref().unwrap().is_empty())
                .count();
            let _ = c.write_all(reply.as_bytes());
        }
    });
    format!("http://127.0.0.1:{port}/dir/page")
}

fn read(r: &Rig, url: String) -> Result<PageLinks, EngineError> {
    let from = r.mark();
    let request = RequestSpec {
        url,
        ..Default::default()
    };
    r.send(Command::ReadPage {
        req: RequestId(77),
        request,
    });
    r.wait(from, |e| match e {
        Event::PageRead { req, result } if req.0 == 77 => Some(result.clone()),
        _ => None,
    })
}

#[test]
fn page_with_links() {
    let r = Rig::new();
    let url = serve(
        "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n<title>T</title><a href=a.zip>One</a><img src=/b.png>",
    );
    let p = read(&r, url.clone()).unwrap();
    assert_eq!(p.title, "T");
    let got: Vec<&str> = p.links.iter().map(|l| l.file_name.as_str()).collect();
    assert_eq!(got, ["a.zip", "b.png"]);
    assert_eq!(p.links[0].url, url.replace("page", "a.zip"));
    assert!(p.links.iter().all(|l| !l.elsewhere));
}

#[test]
fn pages_without_an_answer() {
    let r = Rig::new();
    let url = serve("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    assert_eq!(read(&r, url), Err(EngineError::Http { status: 404 }));
    assert_eq!(
        read(&r, "file:///etc/hosts".into()),
        Err(EngineError::UnsupportedScheme)
    );
}

#[test]
fn only_pages_of_the_web() {
    let e = read(&Rig::new(), "ftp://127.0.0.1:1/x".into()).unwrap_err();
    assert_eq!(e, EngineError::UnsupportedScheme);
}
