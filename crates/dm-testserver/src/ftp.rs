//! A small FTP server that misbehaves on request. Loopback only, like the rest.
use crate::{fill, lock};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Cut transfers short.
#[derive(Clone, Copy, Debug)]
pub struct Cut {
    pub after: u64,
    /// This many times.
    pub times: u32,
    /// What the server then says about the transfer; 226 is a lie.
    pub reply: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct FtpOptions {
    /// Otherwise everyone may come in.
    pub login: Option<(String, String)>,
    pub no_size: bool,
    pub no_mdtm: bool,
    pub no_rest: bool,
    pub no_epsv: bool,
    /// Name another machine in the answer to PASV.
    pub lying_pasv: bool,
    /// Beyond this 421 is all that a connection gets.
    pub max_connections: Option<usize>,
    /// Bytes per second for each connection.
    pub throttle: Option<u64>,
    pub cut: Option<Cut>,
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    options: Mutex<FtpOptions>,
    /// Size and seed, by the name as it is sent.
    files: Mutex<HashMap<String, (u64, u64)>>,
    log: Mutex<Vec<String>>,
    /// Connections now, and at most so far.
    active: Mutex<(usize, usize)>,
}

pub struct FtpServer {
    shared: Arc<Shared>,
    addr: SocketAddr,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FtpServer {
    pub fn start() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let thread = std::thread::spawn(move || {
            for c in listener.incoming() {
                if s.stop.load(Ordering::Acquire) {
                    break;
                }
                let Ok(c) = c else { continue };
                let s = s.clone();
                std::thread::spawn(move || {
                    {
                        let mut a = lock(&s.active);
                        a.0 += 1;
                        a.1 = a.1.max(a.0);
                    }
                    let _ = serve(&s, c);
                    lock(&s.active).0 -= 1;
                });
            }
        });
        Ok(FtpServer {
            shared,
            addr,
            thread: Some(thread),
        })
    }
    pub fn port(&self) -> u16 {
        self.addr.port()
    }
    pub fn url(&self, path: &str) -> String {
        format!("ftp://{}/{path}", self.addr)
    }
    pub fn file(&self, name: &str, size: u64, seed: u64) {
        lock(&self.shared.files).insert(name.into(), (size, seed));
    }
    pub fn options(&self, f: impl FnOnce(&mut FtpOptions)) {
        f(&mut lock(&self.shared.options));
    }
    /// All commands so far.
    pub fn log(&self) -> Vec<String> {
        lock(&self.shared.log).clone()
    }
    pub fn clear_log(&self) {
        lock(&self.shared.log).clear();
    }
    /// Most connections at a time.
    pub fn peak(&self) -> usize {
        lock(&self.shared.active).1
    }
}

impl Drop for FtpServer {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        // Wakes the accept call.
        let _ = TcpStream::connect(self.addr);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn serve(s: &Shared, mut c: TcpStream) -> io::Result<()> {
    c.set_nodelay(true)?;
    c.set_read_timeout(Some(Duration::from_secs(30)))?;
    let most = lock(&s.options).max_connections;
    if most.is_some_and(|m| lock(&s.active).0 > m) {
        return write!(c, "421 Too many connections\r\n");
    }
    write!(
        c,
        "220-Welcome\r\n 220 is not the end\r\n220 Test server\r\n"
    )?;
    let mut lines = BufReader::new(c.try_clone()?);
    let (mut user, mut inside, mut start) = (String::new(), false, 0);
    let mut data: Option<TcpListener> = None;
    loop {
        let mut line = Vec::new();
        if lines.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let line = String::from_utf8_lossy(&line).trim_end().to_string();
        lock(&s.log).push(line.clone());
        let (verb, arg) = line.split_once(' ').unwrap_or((&line, ""));
        let o = lock(&s.options).clone();
        let file = lock(&s.files).get(arg).copied();
        let from = std::mem::take(&mut start);
        let answer = match verb {
            "USER" => {
                user = arg.into();
                "331 Password?".into()
            }
            "PASS" => {
                let sent = (user.clone(), arg.to_string());
                inside = o.login.as_ref().is_none_or(|l| *l == sent);
                match inside {
                    true => "230 Welcome".into(),
                    false => "530 Login incorrect".into(),
                }
            }
            _ if !inside => "530 Please log in".into(),
            "TYPE" => "200 Fine".into(),
            "SIZE" if !o.no_size => match file {
                Some((size, _)) => format!("213 {size}"),
                None => "550 No such file".into(),
            },
            "MDTM" if !o.no_mdtm => match file {
                // Another content, another date.
                Some((_, seed)) => format!("213 202001020304{:02}", seed % 60),
                None => "550 No such file".into(),
            },
            "REST" if !o.no_rest => {
                start = arg.parse().unwrap_or(0);
                "350 Go on".into()
            }
            "EPSV" | "PASV" if verb == "PASV" || !o.no_epsv => {
                let l = TcpListener::bind("127.0.0.1:0")?;
                let port = l.local_addr()?.port();
                data = Some(l);
                let host = if o.lying_pasv {
                    "10,9,8,7"
                } else {
                    "127,0,0,1"
                };
                match verb {
                    "EPSV" => format!("229 Extended Passive Mode (|||{port}|)"),
                    _ => format!("227 Passive Mode ({host},{},{})", port / 256, port % 256),
                }
            }
            "RETR" => match (file, data.take()) {
                (None, _) => "550 No such file".into(),
                (_, None) => "425 No data connection".into(),
                (Some(f), Some(l)) => {
                    write!(c, "150 Here it comes\r\n")?;
                    // The client has connected before it sent RETR.
                    transfer(s, l.accept()?.0, f, from, o.throttle)?.into()
                }
            },
            _ => "502 Not here".into(),
        };
        write!(c, "{answer}\r\n")?;
    }
}

/// Returns the final reply.
fn transfer(
    s: &Shared,
    mut to: TcpStream,
    (size, seed): (u64, u64),
    from: u64,
    throttle: Option<u64>,
) -> io::Result<&'static str> {
    let cut = lock(&s.options)
        .cut
        .filter(|c| c.times > 0 && size > from + c.after);
    let end = cut.map_or(size, |c| from + c.after);
    let (t0, mut at) = (Instant::now(), from);
    let mut buf = [0; 8192];
    while at < end {
        let n = (end - at).min(buf.len() as u64) as usize;
        fill(seed, at, &mut buf[..n]);
        to.write_all(&buf[..n])?;
        at += n as u64;
        if let Some(rate) = throttle {
            let due = Duration::from_secs_f64((at - from) as f64 / rate as f64);
            std::thread::sleep(due.saturating_sub(t0.elapsed()));
        }
    }
    if cut.is_some() {
        // Only a cut that was reached counts.
        if let Some(c) = &mut lock(&s.options).cut {
            c.times = c.times.saturating_sub(1);
        }
    }
    Ok(cut.map_or("226 Done", |c| c.reply))
}
