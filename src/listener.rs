//! Accepts connections and limits them: a single device on the home network must not cripple
//! the service with open connections, not even under many addresses. The call to prayer shares
//! the file descriptors with them (`LimitNOFILE` in pidash.service).
//!
//! Every connection starts as a guest and stays one until a request on it is authenticated
//! ([`Line::trust`]). When the guest slots are full, the oldest guest from the address with the
//! most guests gives way: newcomers always get in, and nobody displaces an authenticated one.
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, Request};
use axum::middleware::Next;
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use parking_lot::Mutex;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Sleep;

use crate::request::client_ip;

/// A wall display holds about 15 connections.
const PER_IP: usize = 100;
/// For all devices on the home network together.
const LAN: usize = 900;
/// At most this many of them without authentication.
const GUESTS: usize = 500;
/// Separate share for programs on the device itself (update, scripts).
const LOOPBACK: usize = 100;
/// Time allowed until the head of a request has arrived completely.
const HEAD: Duration = Duration::from_secs(20);

#[derive(Default)]
struct Table {
    last: u64,
    /// Sorted by age.
    lines: BTreeMap<u64, Entry>,
}

struct Entry {
    ip: IpAddr,
    guest: bool,
    line: Arc<Line>,
}

type Open = Arc<Mutex<Table>>;

/// State of a connection, visible to the request.
pub(crate) struct Line {
    id: u64,
    open: Open,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// This many requests have arrived completely.
    heads: u64,
    /// One is being answered right now.
    busy: bool,
    /// Had to make room.
    gone: bool,
    waker: Option<Waker>,
}

impl Line {
    /// Valid credentials arrived on this connection: it no longer gives way to any guest.
    pub(crate) fn trust(&self) {
        if let Some(e) = self.open.lock().lines.get_mut(&self.id) {
            e.guest = false;
        }
    }

    fn kick(&self) {
        let mut s = self.state.lock();
        s.gone = true;
        if let Some(w) = s.waker.take() {
            w.wake();
        }
    }
}

impl Table {
    /// Evicts the oldest guest from the address with the most guests.
    fn evict(&mut self) -> bool {
        let guests = || self.lines.iter().filter(|(_, e)| e.guest);
        let mut count: HashMap<IpAddr, usize> = HashMap::new();
        guests().for_each(|(_, e)| *count.entry(e.ip).or_default() += 1);
        let most = count.values().max().copied();
        let id = guests().find(|(_, e)| count.get(&e.ip).copied() == most);
        let Some(id) = id.map(|(id, _)| *id) else {
            return false;
        };
        if let Some(e) = self.lines.remove(&id) {
            e.line.kick();
        }
        true
    }
}

/// `None` = no room left.
fn enter(open: &Open, ip: IpAddr) -> Option<Arc<Line>> {
    let own = ip.to_canonical().is_loopback();
    let ip = match own {
        true => IpAddr::from([127, 0, 0, 1]),
        false => client_ip(ip),
    };
    let mut t = open.lock();
    let same = t.lines.values().filter(|e| e.ip == ip).count();
    if same >= if own { LOOPBACK } else { PER_IP } {
        return None;
    }
    if !own {
        let lan = |e: &&Entry| !e.ip.is_loopback();
        let all = t.lines.values().filter(lan).count();
        let guests = t.lines.values().filter(|e| e.guest).count();
        if (guests >= GUESTS || all >= LAN) && !t.evict() {
            return None;
        }
    }
    t.last += 1;
    let id = t.last;
    let line = Arc::new(Line {
        id,
        open: open.clone(),
        state: Mutex::default(),
    });
    let entry = Entry {
        ip,
        guest: !own,
        line: line.clone(),
    };
    t.lines.insert(id, entry);
    Some(line)
}

pub(crate) struct Limited {
    tcp: TcpListener,
    open: Open,
}

impl Limited {
    pub(crate) fn new(tcp: TcpListener) -> Self {
        Self {
            tcp,
            open: Open::default(),
        }
    }
}

impl Listener for Limited {
    type Io = Conn;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Conn, SocketAddr) {
        loop {
            // Reports and retries errors itself.
            let (tcp, addr) = Listener::accept(&mut self.tcp).await;
            if let Some(line) = enter(&self.open, addr.ip()) {
                return (Conn::new(tcp, line), addr);
            }
            tracing::debug!(ip = %addr.ip(), "too many connections, rejected");
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.tcp.local_addr()
    }
}

pub(crate) struct Conn {
    tcp: TcpStream,
    line: Arc<Line>,
    /// Runs until the head of request number `seen + 1` has arrived: from connecting, later
    /// from the first byte of the next request.
    head: Option<Pin<Box<Sleep>>>,
    seen: u64,
}

impl Conn {
    fn new(tcp: TcpStream, line: Arc<Line>) -> Self {
        Self {
            tcp,
            line,
            head: Some(Box::pin(tokio::time::sleep(HEAD))),
            seen: 0,
        }
    }

    fn gone(&self) -> io::Result<()> {
        match self.line.state.lock().gone {
            true => Err(io::ErrorKind::ConnectionAborted.into()),
            false => Ok(()),
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.line.open.lock().lines.remove(&self.line.id);
    }
}

impl AsyncRead for Conn {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let (heads, busy) = {
            let mut s = self.line.state.lock();
            if s.gone {
                return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
            }
            s.waker = Some(cx.waker().clone());
            (s.heads, s.busy)
        };
        if heads != self.seen {
            self.seen = heads;
            self.head = None;
        }
        let read = Pin::new(&mut self.tcp).poll_read(cx, buf);
        if read.is_ready() && !busy && self.head.is_none() {
            self.head = Some(Box::pin(tokio::time::sleep(HEAD)));
        }
        // Trickling bytes does not extend this deadline.
        if let Some(t) = &mut self.head {
            if t.as_mut().poll(cx).is_ready() {
                return Poll::Ready(Err(io::ErrorKind::TimedOut.into()));
            }
        }
        read
    }
}

impl AsyncWrite for Conn {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.gone()?;
        Pin::new(&mut self.tcp).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.gone()?;
        Pin::new(&mut self.tcp).poll_write_vectored(cx, bufs)
    }
    fn is_write_vectored(&self) -> bool {
        self.tcp.is_write_vectored()
    }
}

/// The peer; [`track`] turns it into what all other code reads.
#[derive(Clone)]
pub(crate) struct Peer(SocketAddr, Arc<Line>);

impl Connected<IncomingStream<'_, Limited>> for Peer {
    fn connect_info(s: IncomingStream<'_, Limited>) -> Self {
        Self(*s.remote_addr(), s.io().line.clone())
    }
}

/// Must be the outermost layer: login and rate limit read `ConnectInfo<SocketAddr>`, and
/// reaching this point shows that the head of the request is complete.
pub(crate) async fn track(
    ConnectInfo(Peer(addr, line)): ConnectInfo<Peer>,
    mut req: Request,
    next: Next,
) -> Response {
    /// Also when the response is aborted.
    struct Busy(Arc<Line>);
    impl Drop for Busy {
        fn drop(&mut self) {
            self.0.state.lock().busy = false;
        }
    }
    {
        let mut s = line.state.lock();
        s.heads += 1;
        s.busy = true;
    }
    let _busy = Busy(line.clone());
    req.extensions_mut().insert(ConnectInfo(addr));
    req.extensions_mut().insert(line);
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use axum::{Extension, Router};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::Instant;

    fn ip(a: u8, b: u8) -> IpAddr {
        [10, 0, a, b].into()
    }

    fn gone(l: &Line) -> bool {
        l.state.lock().gone
    }

    /// Like the end of the connection.
    fn leave(l: &Line) {
        l.open.lock().lines.remove(&l.id);
    }

    #[test]
    fn limit_per_address_and_separate_share_for_the_device() {
        let open = Open::default();
        let held: Vec<_> = std::iter::from_fn(|| enter(&open, ip(0, 1))).collect();
        assert_eq!(held.len(), PER_IP);
        assert!(enter(&open, ip(0, 2)).is_some(), "others are not affected");
        leave(&held[0]);
        assert!(enter(&open, ip(0, 1)).is_some(), "free again");
        // Any device can give itself as many IPv6 addresses as it likes, but not a /64.
        let v6 = |n: u16| IpAddr::from([0xfd00, 0, 0, 0, 0, 0, 0, n]);
        let same = (0..200).filter(|n| enter(&open, v6(*n)).is_some());
        assert_eq!(same.count(), PER_IP);
        let own = |n| enter(&open, [127, 0, 0, n].into()).is_some();
        assert_eq!((0..=255).filter(|n| own(*n)).count(), LOOPBACK);
    }

    /// A device with many addresses takes all slots. Newcomers still get in, and whoever is
    /// authenticated stays.
    #[test]
    fn many_addresses_only_displace_themselves() {
        let open = Open::default();
        let owner = enter(&open, ip(9, 1)).unwrap();
        owner.trust();
        let guest = enter(&open, ip(9, 2)).unwrap();
        let mut evil = Vec::new();
        for a in 0..2 {
            for b in 0..125 {
                evil.extend((0..PER_IP / 10).map(|_| enter(&open, ip(a, b)).unwrap()));
            }
        }
        let left = evil.iter().filter(|l| !gone(l)).count();
        assert!(left <= GUESTS, "{left}");
        assert!(!gone(&owner) && !gone(&guest));
        assert!(enter(&open, ip(9, 3)).is_some());
        assert!(enter(&open, [127, 0, 0, 1].into()).is_some());
        assert!(open.lock().lines.len() <= GUESTS + 2);
    }

    #[test]
    fn authenticated_connections_respect_the_limit_too() {
        let open = Open::default();
        let mut n = 0;
        while let Some(l) = enter(&open, ip(1, (n / 50) as u8)) {
            l.trust();
            n += 1;
        }
        assert_eq!(n, LAN);
        assert!(enter(&open, [127, 0, 0, 1].into()).is_some());
    }

    async fn serve() -> (SocketAddr, Open) {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let to = tcp.local_addr().unwrap();
        let addr = |ConnectInfo(a): ConnectInfo<SocketAddr>| async move { a.ip().to_string() };
        let slow = || async {
            tokio::time::sleep(HEAD * 3).await;
            "late"
        };
        let trust = |Extension(l): Extension<Arc<Line>>| async move { l.trust() };
        let app = Router::new()
            .route("/", get(addr))
            .route("/slow", get(slow))
            .route("/trust", get(trust))
            .layer(axum::middleware::from_fn(track));
        let make = app.into_make_service_with_connect_info::<Peer>();
        let limited = Limited::new(tcp);
        let open = limited.open.clone();
        tokio::spawn(async move { axum::serve(limited, make).await });
        (to, open)
    }

    /// Sends `head` and reads until the server hangs up.
    async fn ask(to: SocketAddr, head: &str) -> String {
        let mut c = TcpStream::connect(to).await.unwrap();
        c.write_all(head.as_bytes()).await.unwrap();
        let mut got = String::new();
        let _ = c.read_to_string(&mut got).await;
        got
    }

    // The paused clock jumps ahead as soon as everyone is waiting.
    #[tokio::test(start_paused = true)]
    async fn silent_clients_are_dropped_and_the_address_is_passed_on() {
        let (to, _) = serve().await;
        let last = "Host: x\r\nConnection: close\r\n\r\n";
        let got = ask(to, &format!("GET / HTTP/1.1\r\n{last}")).await;
        assert!(got.ends_with("127.0.0.1"), "{got}");
        let got = ask(to, &format!("GET /slow HTTP/1.1\r\n{last}")).await;
        assert!(got.ends_with("late"), "responses may take long: {got}");
        assert_eq!(ask(to, "").await, "");
    }

    /// An unfinished head does not hold its slot, not even by trickling bytes or after a
    /// complete first request.
    #[tokio::test(start_paused = true)]
    async fn incomplete_head_is_dropped() {
        let (to, open) = serve().await;
        let held = || open.lock().lines.len();
        for first in ["", "GET / HTTP/1.1\r\nHost: x\r\n\r\n"] {
            let mut c = TcpStream::connect(to).await.unwrap();
            c.write_all(first.as_bytes()).await.unwrap();
            if !first.is_empty() {
                let mut b = [0; 512];
                assert!(c.read(&mut b).await.unwrap() > 0);
            }
            // Accepted without the clock jumping.
            while held() == 0 {
                tokio::task::yield_now().await;
            }
            let start = Instant::now();
            c.write_all(b"GET /healthz HTTP/1.1\r\n").await.unwrap();
            // Measured by the slot, not the client: if another test is just starting a
            // program, the child holds a copy of the socket open until its `exec`, and the
            // paused clock runs on for minutes meanwhile.
            while held() == 1 && start.elapsed() < HEAD * 3 {
                let _ = c.write_all(b"X: 1\r\n").await;
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            let took = start.elapsed();
            assert!(took >= HEAD, "{first:?}: too early, {took:?}");
            assert!(took < HEAD + Duration::from_secs(5), "{first:?}: {took:?}");
            // The server really hung up; otherwise this would never end.
            let _ = c.read_to_end(&mut Vec::new()).await;
        }
    }

    #[tokio::test]
    async fn displaced_connection_ends_at_once_authenticated_one_stays() {
        let (to, open) = serve().await;
        let mut guest = TcpStream::connect(to).await.unwrap();
        let mut owner = TcpStream::connect(to).await.unwrap();
        for (c, path) in [(&mut guest, "/"), (&mut owner, "/trust")] {
            let head = format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n");
            c.write_all(head.as_bytes()).await.unwrap();
            assert!(c.read(&mut [0; 512]).await.unwrap() > 0);
        }
        // Everything comes from loopback here; the test above checks the rule behind it.
        {
            let mut t = open.lock();
            let trusted = t.lines.values().filter(|e| !e.guest).count();
            assert_eq!(trusted, 2, "the device itself is never a guest");
            t.lines.values_mut().next().unwrap().guest = true;
            assert!(t.evict() && !t.evict());
        }
        let mut b = [0; 8];
        let end = tokio::time::timeout(Duration::from_secs(5), guest.read(&mut b));
        assert_eq!(end.await.expect("ends at once").unwrap_or(0), 0);
        owner
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        assert!(owner.read(&mut [0; 512]).await.unwrap() > 0);
    }
}
