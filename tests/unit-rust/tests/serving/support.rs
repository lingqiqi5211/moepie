//! A small server and a client that shows what happens to its connection.
use axum::{
    Extension, Router,
    body::{Body, Bytes},
    extract::ConnectInfo,
    http::StatusCode,
    routing::get,
};
use futures_util::stream;
use moepie_gateway::Sockets;
use moepie_server::{
    listen::bind,
    serve::{Connection, Handle, Options, Server},
};
use std::{
    convert::Infallible,
    future::Future,
    io,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{mpsc, oneshot},
    task::JoinHandle,
    time::{pause, resume, sleep, timeout},
};

/// More than the socket buffers hold.
pub const LARGE: usize = 32 << 20;

/// For real time only. A paused clock would jump to this timer.
pub async fn within<T>(work: impl Future<Output = T>) -> T {
    timeout(Duration::from_secs(20), work)
        .await
        .expect("timed out")
}

/// Answers `/` with a name and `/facts` with the socket's facts. `/stream`
/// sends "first", then what the test sends.
#[derive(Clone)]
pub struct App {
    pub name: &'static str,
    pub answered: Arc<AtomicUsize>,
    streams: mpsc::UnboundedSender<mpsc::Sender<Bytes>>,
}
pub type Streams = mpsc::UnboundedReceiver<mpsc::Sender<Bytes>>;
impl App {
    pub fn new(name: &'static str) -> (Self, Streams) {
        let (streams, opened) = mpsc::unbounded_channel();
        let app = Self {
            name,
            answered: Arc::default(),
            streams,
        };
        (app, opened)
    }
    pub fn count(&self) -> usize {
        self.answered.load(Ordering::SeqCst)
    }
    pub fn router(&self) -> Router {
        let quick = self.clone();
        let streams = self.streams.clone();
        Router::new()
            .route(
                "/",
                get(async move || {
                    quick.answered.fetch_add(1, Ordering::SeqCst);
                    quick.name
                }),
            )
            .route("/facts", get(facts))
            .route("/large", get(async || Bytes::from(vec![b'x'; LARGE])))
            .route(
                "/upgrade",
                get(async || (StatusCode::SWITCHING_PROTOCOLS, [("connection", "upgrade")])),
            )
            .route(
                "/stream",
                get(async move || {
                    let (send, receive) = mpsc::channel(1);
                    send.send(Bytes::from_static(b"first")).await.unwrap();
                    streams.send(send).unwrap();
                    Body::from_stream(stream::unfold(receive, async |mut rest| {
                        let part = rest.recv().await?;
                        Some((Ok::<_, Infallible>(part), rest))
                    }))
                }),
            )
    }
}
async fn facts(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(facts): Extension<Connection>,
) -> String {
    assert_eq!(peer, facts.peer);
    format!("{} {} {}", facts.peer, facts.local, facts.tls)
}

/// A server with the two things that end it.
pub struct Running {
    pub handle: Handle,
    pub at: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    pub end: JoinHandle<io::Result<()>>,
    /// What had been seen when `finish` ran.
    pub finished: Arc<Mutex<Option<usize>>>,
}
pub fn loopback() -> Vec<SocketAddr> {
    vec!["127.0.0.1:0".parse().unwrap()]
}
/// An address that nothing listens on now. It lies below the ports that systems
/// hand out by themselves, or another test could be given it before its use.
pub fn free() -> SocketAddr {
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let first = std::process::id() as u16 % 10_000;
    (0..200)
        .map(|_| 20_000 + (first + NEXT.fetch_add(1, Ordering::SeqCst)) % 10_000)
        .map(|port| SocketAddr::new([127, 0, 0, 1].into(), port))
        .find(|at| bind(&[*at], false).is_ok())
        .expect("no port free at all")
}
pub fn options() -> Options {
    Options::new(loopback(), Sockets::default())
}
/// Loopback at a port that the other addresses used here can have as well.
/// Whatever else runs may hold a port at one of them alone, and for long.
pub fn shared() -> SocketAddr {
    let all = || {
        let first = bind(&loopback(), false).unwrap();
        let at = first.local_addr().unwrap();
        let free = |last| {
            bind(
                &[SocketAddr::new([127, 0, 0, last].into(), at.port())],
                false,
            )
        };
        [2, 4, 5, 6]
            .map(free)
            .iter()
            .all(Result::is_ok)
            .then_some(at)
    };
    (0..50).find_map(|_| all()).expect("no port free at all")
}
/// The same port on the other address.
pub fn beside(at: SocketAddr) -> SocketAddr {
    SocketAddr::new([127, 0, 0, 2].into(), at.port())
}
pub fn shared_options() -> Options {
    Options::new(vec![shared()], Sockets::default())
}
impl Running {
    pub fn start(app: &App, options: Options) -> Self {
        let server = Server::open(app.router(), options).unwrap();
        Self::run(server, app.answered.clone())
    }
    pub fn run(server: Server, answered: Arc<AtomicUsize>) -> Self {
        let handle = server.handle();
        let at = handle.address().unwrap();
        let (stop, stopped) = oneshot::channel::<()>();
        let finished = Arc::new(Mutex::new(None));
        let note = finished.clone();
        let end = tokio::spawn(server.run(
            async move {
                let _ = stopped.await;
            },
            async move {
                *note.lock().unwrap() = Some(answered.load(Ordering::SeqCst));
                Ok(())
            },
        ));
        Self {
            handle,
            at,
            stop: Some(stop),
            end,
            finished,
        }
    }
    pub fn stop(&mut self) {
        self.stop.take();
    }
    pub async fn ended(&mut self) -> io::Result<()> {
        (&mut self.end).await.unwrap()
    }
}

#[derive(Debug)]
pub struct Reply {
    pub status: u16,
    pub head: String,
    pub body: String,
}
impl Reply {
    pub fn closes(&self) -> bool {
        self.head.contains("connection: close")
    }
}
/// One connection, written to and read from by hand.
pub struct Client {
    pub io: TcpStream,
    seen: Vec<u8>,
}
impl Client {
    pub async fn to(at: SocketAddr) -> Self {
        Self::on(TcpStream::connect(at).await.unwrap())
    }
    pub fn on(io: TcpStream) -> Self {
        Self { io, seen: vec![] }
    }
    pub async fn send(&mut self, text: &str) {
        self.io.write_all(text.as_bytes()).await.unwrap();
    }
    pub async fn ask(&mut self, path: &str) {
        let head = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n");
        self.send(&head).await;
    }
    pub async fn get(&mut self, path: &str) -> Reply {
        self.ask(path).await;
        self.reply().await
    }
    /// Until `mark` has arrived. Returns everything up to and including it.
    pub async fn until(&mut self, mark: &str) -> String {
        loop {
            let text = String::from_utf8_lossy(&self.seen).into_owned();
            if let Some(at) = text.find(mark) {
                self.seen.drain(..at + mark.len());
                return text[..at + mark.len()].to_owned();
            }
            let mut part = [0; 4096];
            let n = self.io.read(&mut part).await.expect("connection cut");
            assert!(n > 0, "closed before {mark:?}, after {text:?}");
            self.seen.extend_from_slice(&part[..n]);
        }
    }
    pub async fn reply(&mut self) -> Reply {
        let head = self.until("\r\n\r\n").await.to_ascii_lowercase();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        let length: usize = head
            .split("content-length: ")
            .nth(1)
            .map_or(0, |rest| rest.lines().next().unwrap().parse().unwrap());
        while self.seen.len() < length {
            let mut part = [0; 4096];
            let n = self.io.read(&mut part).await.unwrap();
            assert!(n > 0, "reply cut");
            self.seen.extend_from_slice(&part[..n]);
        }
        let body = self.seen.drain(..length).collect();
        Reply {
            status,
            head,
            body: String::from_utf8(body).unwrap(),
        }
    }
    pub async fn take(&mut self, length: usize) {
        while self.seen.len() < length {
            assert!(self.io.read_buf(&mut self.seen).await.unwrap() > 0, "cut");
        }
        self.seen.drain(..length);
    }
    /// Everything until the server closes, whether cleanly or not.
    pub async fn rest(&mut self) -> String {
        while self.io.read_buf(&mut self.seen).await.is_ok_and(|n| n > 0) {}
        String::from_utf8(std::mem::take(&mut self.seen)).unwrap()
    }
}

/// The server closes the connection `seconds` from now. The clock is paused
/// only between two looks at the socket. A paused one would run ahead while a
/// close is still on its way to the client.
pub async fn closes_after(client: &mut Client, seconds: u64) {
    // What the client just sent can take some milliseconds to arrive, on WSL
    // even on loopback. The clock must not run ahead of that either.
    sleep(Duration::from_millis(200)).await;
    skip(seconds - 2).await;
    let early = timeout(Duration::from_millis(50), client.rest()).await;
    assert!(early.is_err(), "closed before {seconds} seconds");
    skip(3).await;
    // In real time, and less than any deadline that is too late.
    let closed = timeout(Duration::from_secs(5), client.rest()).await;
    assert!(closed.is_ok(), "open after {seconds} seconds");
}
pub async fn skip(seconds: u64) {
    pause();
    sleep(Duration::from_secs(seconds)).await;
    resume();
}

pub async fn quick(at: SocketAddr) -> String {
    let reply = Client::to(at).await.get("/").await;
    assert_eq!(reply.status, 200);
    reply.body
}
pub async fn refused(at: SocketAddr) -> bool {
    TcpStream::connect(at).await.is_err()
}
