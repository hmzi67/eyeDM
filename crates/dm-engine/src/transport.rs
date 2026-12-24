//! TCP connections that notice cancellation while waiting for data.
//!
//! ureq's own way (`Agent::shutdown`, which shuts the socket down from another thread)
//! does not wake a blocked read on Windows: the read ends only at its timeout. This
//! connector waits in short slices with `WSAPoll` (`poll` on macOS) instead and checks a flag in between.
use std::borrow::Cow;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
#[cfg(windows)]
use std::os::windows::io::AsRawSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, Either, LazyBuffers, NextTimeout, Transport,
};
use ureq::{Error, Timeout};
#[cfg(windows)]
use windows_sys::Win32::Networking::WinSock::{WSAPoll, POLLRDNORM, SOCKET, WSAPOLLFD};

const SLICE: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub struct TcpConnector {
    pub cancel: Arc<AtomicBool>,
}

fn cancelled(flag: &AtomicBool) -> Result<(), Error> {
    if flag.load(Ordering::Acquire) {
        return Err(io::Error::from(io::ErrorKind::ConnectionAborted).into());
    }
    Ok(())
}

impl<In: Transport> Connector<In> for TcpConnector {
    type Out = Either<In, TcpTransport>;

    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, Error> {
        if let Some(t) = chained {
            return Ok(Some(Either::A(t)));
        }
        open(details, &details.addrs, &self.cancel, None).map(|t| Some(Either::B(t)))
    }
}

/// Takes plain http:// requests straight to the proxy, which is told the whole address. Many
/// proxies refuse a tunnel (CONNECT) to anything but port 443. Must come before ureq's own
/// `ConnectProxyConnector`, to which it leaves https.
#[derive(Debug)]
pub struct PlainProxyConnector {
    pub cancel: Arc<AtomicBool>,
}

impl Connector for PlainProxyConnector {
    type Out = TcpTransport;

    fn connect(
        &self,
        details: &ConnectionDetails,
        _: Option<()>,
    ) -> Result<Option<TcpTransport>, Error> {
        let Some(proxy) = details.config.proxy().filter(|_| !details.needs_tls()) else {
            return Ok(None);
        };
        let host = details.uri.authority().ok_or(Error::HostNotFound)?;
        let (config, resolver) = (details.config, details.resolver);
        let addrs = resolver.resolve(proxy.uri(), config, details.timeout)?;
        let whole = format!("http://{host}");
        open(details, &addrs, &self.cancel, Some(whole)).map(Some)
    }
}

fn open(
    details: &ConnectionDetails,
    addrs: &[SocketAddr],
    cancel: &Arc<AtomicBool>,
    origin: Option<String>,
) -> Result<TcpTransport, Error> {
    let budget = details
        .timeout
        .not_zero()
        .map_or(Duration::from_secs(60), |d| *d);
    let c = details.config;
    Ok(TcpTransport {
        stream: dial(addrs, budget, cancel)?,
        cancel: cancel.clone(),
        buffers: LazyBuffers::new(c.input_buffer_size(), c.output_buffer_size()),
        origin,
    })
}

/// Connects to the first address that answers.
pub fn dial(
    addrs: &[SocketAddr],
    budget: Duration,
    cancel: &AtomicBool,
) -> Result<TcpStream, Error> {
    let t0 = Instant::now();
    let mut last = Error::ConnectionFailed;
    for (i, addr) in addrs.iter().enumerate() {
        cancelled(cancel)?;
        let left = budget.saturating_sub(t0.elapsed());
        if left.is_zero() {
            return Err(Error::Timeout(Timeout::Connect));
        }
        // Half of what is left, so one dead address does not use up everything.
        let share = if i + 1 == addrs.len() { left } else { left / 2 };
        match TcpStream::connect_timeout(addr, share.max(Duration::from_millis(10))) {
            Ok(stream) => {
                cancelled(cancel)?;
                stream.set_nodelay(true)?;
                return Ok(stream);
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                last = Error::Timeout(Timeout::Connect)
            }
            Err(e) => last = e.into(),
        }
    }
    Err(last)
}

/// Waits for data or the end of the connection. `false` if the time is up.
pub fn wait_input(
    s: &TcpStream,
    limit: Option<Duration>,
    cancel: &AtomicBool,
) -> Result<bool, Error> {
    let t0 = Instant::now();
    loop {
        cancelled(cancel)?;
        let left = limit.map_or(SLICE, |l| l.saturating_sub(t0.elapsed()));
        if left.is_zero() {
            return Ok(false);
        }
        if readable(s, left.min(SLICE))? {
            return Ok(true);
        }
    }
}

pub struct TcpTransport {
    stream: TcpStream,
    cancel: Arc<AtomicBool>,
    buffers: LazyBuffers,
    /// Still to be put before the path in the request line, for a proxy.
    origin: Option<String>,
}

impl std::fmt::Debug for TcpTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TcpTransport")
    }
}

/// Waits until the socket has data, was closed or failed. `false` if nothing happened.
#[cfg(windows)]
fn readable(s: &TcpStream, wait: Duration) -> io::Result<bool> {
    let mut p = WSAPOLLFD {
        fd: s.as_raw_socket() as SOCKET,
        events: POLLRDNORM,
        revents: 0,
    };
    // Rounded up, so a short rest is not a busy loop.
    let ms = wait.as_millis().min(1000) as i32 + 1;
    // SAFETY: one valid entry, and the socket stays open during the call.
    match unsafe { WSAPoll(&mut p, 1, ms) } {
        0 => Ok(false),
        n if n > 0 => Ok(true),
        _ => Err(io::Error::last_os_error()),
    }
}
#[cfg(not(windows))]
fn readable(s: &TcpStream, wait: Duration) -> io::Result<bool> {
    crate::winfs::wait_readable(std::os::fd::AsRawFd::as_raw_fd(s), wait)
}

impl Transport for TcpTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        &mut self.buffers
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), Error> {
        cancelled(&self.cancel)?;
        let timeout = timeout.for_write();
        // Requests are small and fit in the socket's buffer, so this hardly ever waits.
        self.stream
            .set_write_timeout(timeout.not_zero().map(|d| *d))?;
        let mut out = Cow::Borrowed(&self.buffers.output()[..amount]);
        if let Some(origin) = self.origin.take() {
            // ureq itself only writes the path.
            let rest = out.strip_prefix(b"GET ").ok_or(Error::ConnectionFailed)?;
            out = [b"GET ", origin.as_bytes(), rest].concat().into();
        }
        (&self.stream).write_all(&out).map_err(|e| match e.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Error::Timeout(timeout.reason),
            _ => e.into(),
        })
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, Error> {
        let timeout = timeout.for_read();
        if timeout.after.is_zero() {
            return Err(Error::Timeout(timeout.reason));
        }
        let limit = timeout.not_zero().map(|d| *d);
        if !wait_input(&self.stream, limit, &self.cancel)? {
            return Err(Error::Timeout(timeout.reason));
        }
        let n = loop {
            match (&self.stream).read(self.buffers.input_append_buf()) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                r => break r?,
            }
        };
        self.buffers.input_appended(n);
        Ok(n > 0)
    }

    fn is_open(&mut self) -> bool {
        // Connections are used once and never pooled.
        false
    }
}
