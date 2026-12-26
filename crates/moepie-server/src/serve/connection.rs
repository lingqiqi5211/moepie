//! One accepted connection. The accept loop registers it before it takes the
//! next one, so a stop knows of every connection, read from or not.
use crate::tls::{Admitted, Tls};
use axum::{
    Router,
    body::{Body, Bytes, HttpBody},
    extract::ConnectInfo,
    http::{HeaderValue, Request, Response, StatusCode, header::CONNECTION},
};
use hyper::{
    body::{Frame, Incoming, SizeHint},
    server::conn::http1,
    service::{Service, service_fn},
};
use hyper_util::{rt::TokioIo, service::TowerToHyperService};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    sync::{Notify, watch},
    time::{Instant, sleep_until},
};

/// Time for one request's headers, and for silence between two requests.
const HEADERS: Duration = Duration::from_secs(30);
const IDLE: Duration = Duration::from_secs(5 * 60);

/// Facts of the socket, never of a header. The accept loop puts them into the
/// extensions of every request, for the guard. IPv4 addresses are never mapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    pub peer: SocketAddr,
    pub local: SocketAddr,
    pub tls: bool,
}
impl Connection {
    pub(super) fn of(stream: &TcpStream) -> io::Result<Self> {
        let plain = |at: SocketAddr| SocketAddr::new(at.ip().to_canonical(), at.port());
        Ok(Self {
            peer: plain(stream.peer_addr()?),
            local: plain(stream.local_addr()?),
            tls: false,
        })
    }
}

/// Loopback, or this computer calling one of its own addresses, which never
/// leaves the machine.
pub fn from_here(peer: IpAddr, local: IpAddr) -> bool {
    peer.is_loopback() || peer == local
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Stage {
    Open,
    /// Finish the request at hand, then close.
    Closing,
    Cut,
}

/// Shared by every listener. Each connection holds a receiver of the stage
/// until it ends. An upgraded one leaves, and `Sockets` counts it from there.
pub(super) struct Hub {
    app: Router,
    stage: watch::Sender<Stage>,
    /// No connection is accepted any more, so replies close theirs.
    leaving: AtomicBool,
}
impl Hub {
    pub fn new(app: Router) -> Self {
        Self {
            app,
            stage: watch::channel(Stage::Open).0,
            leaving: false.into(),
        }
    }
    pub fn leave(&self) {
        self.leaving.store(true, Ordering::Relaxed);
    }
    pub fn enter(&self, stage: Stage) {
        self.stage.send_replace(stage);
    }
    /// Resolves once every connection has ended.
    pub async fn empty(&self) {
        self.stage.closed().await;
    }
    pub fn start(self: &Arc<Self>, stream: TcpStream, facts: Connection, tls: Option<Arc<Tls>>) {
        let stage = self.stage.subscribe();
        tokio::spawn(run(self.clone(), stream, facts, tls, stage));
    }
}

async fn run(
    hub: Arc<Hub>,
    stream: TcpStream,
    mut facts: Connection,
    tls: Option<Arc<Tls>>,
    mut stage: watch::Receiver<Stage>,
) {
    let admitted = match &tls {
        None => Some(Admitted::Plain(stream)),
        Some(tls) => {
            let here = from_here(facts.peer.ip(), facts.local.ip());
            tokio::select! {
                biased;
                _ = stage.wait_for(|s| *s >= Stage::Closing) => None,
                ready = tls.admit(stream, here) => ready,
            }
        }
    };
    match admitted {
        Some(Admitted::Plain(io)) => http(&hub, io, facts, stage).await,
        Some(Admitted::Secure(io)) => {
            facts.tls = true;
            http(&hub, io, facts, stage).await;
        }
        None => (),
    }
}

async fn http<I>(hub: &Arc<Hub>, io: I, facts: Connection, mut stage: watch::Receiver<Stage>)
where
    I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let pulse = Arc::new(Pulse::new());
    let service = service_fn(|request| answer(hub.clone(), pulse.clone(), facts, request));
    let io = TokioIo::new(Watched {
        io,
        pulse: pulse.clone(),
    });
    let connection = http1::Builder::new()
        .serve_connection(io, service)
        .with_upgrades();
    tokio::pin!(connection);
    let expired = pulse.expired();
    tokio::pin!(expired);
    let mut closing = false;
    loop {
        let next = if closing { Stage::Cut } else { Stage::Closing };
        tokio::select! {
            biased;
            _ = connection.as_mut() => return,
            () = &mut expired => return,
            _ = stage.wait_for(|s| *s >= next) => {
                // Nobody waits for an answer on a connection that sent nothing.
                if closing || pulse.silent() {
                    return;
                }
                closing = true;
                connection.as_mut().graceful_shutdown();
            }
        }
    }
}

async fn answer(
    hub: Arc<Hub>,
    pulse: Arc<Pulse>,
    facts: Connection,
    mut request: Request<Incoming>,
) -> Result<Response<Answer>, std::convert::Infallible> {
    let answering = Answering::new(pulse);
    request.extensions_mut().insert(ConnectInfo(facts.peer));
    request.extensions_mut().insert(facts);
    let app = TowerToHyperService::new(hub.app.clone());
    let mut response = app.call(request).await?;
    // The client's next request then dials whoever serves the port after this.
    if hub.leaving.load(Ordering::Relaxed) && response.status() != StatusCode::SWITCHING_PROTOCOLS {
        let close = HeaderValue::from_static("close");
        response.headers_mut().insert(CONNECTION, close);
    }
    Ok(response.map(|body| Answer {
        body,
        _answering: answering,
    }))
}

/// The body of a reply, over once it is dropped.
struct Answer {
    body: Body,
    _answering: Answering,
}
impl HttpBody for Answer {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

#[derive(Clone, Copy)]
enum Beat {
    /// Nothing has arrived yet.
    Silent(Instant),
    Headers(Instant),
    /// The handler and the reply have their own limits.
    Answering,
    Idle(Instant),
}
/// What a connection is doing, and until when it may. hyper can only time the
/// headers, and counts the silence between two requests as part of them.
struct Pulse {
    beat: Mutex<Beat>,
    sooner: Notify,
}
impl Pulse {
    fn new() -> Self {
        Self {
            beat: Beat::Silent(Instant::now() + HEADERS).into(),
            sooner: Notify::new(),
        }
    }
    fn set(&self, beat: Beat) {
        *self.beat.lock().unwrap() = beat;
        self.sooner.notify_one();
    }
    fn silent(&self) -> bool {
        matches!(*self.beat.lock().unwrap(), Beat::Silent(_))
    }
    fn read(&self) {
        let mut beat = self.beat.lock().unwrap();
        match *beat {
            Beat::Silent(until) => *beat = Beat::Headers(until),
            Beat::Idle(_) => {
                *beat = Beat::Headers(Instant::now() + HEADERS);
                self.sooner.notify_one();
            }
            Beat::Headers(_) | Beat::Answering => (),
        }
    }
    /// The end of a long reply may still be on its way to a slow client.
    fn wrote(&self) {
        let mut beat = self.beat.lock().unwrap();
        if let Beat::Idle(until) = &mut *beat {
            *until = Instant::now() + IDLE;
        }
    }
    fn until(&self) -> Option<Instant> {
        match *self.beat.lock().unwrap() {
            Beat::Silent(at) | Beat::Headers(at) | Beat::Idle(at) => Some(at),
            Beat::Answering => None,
        }
    }
    async fn expired(&self) {
        loop {
            let Some(at) = self.until() else {
                self.sooner.notified().await;
                continue;
            };
            tokio::select! {
                () = sleep_until(at) => {
                    if self.until().is_some_and(|at| at <= Instant::now()) {
                        return;
                    }
                }
                () = self.sooner.notified() => (),
            }
        }
    }
}

struct Answering(Arc<Pulse>);
impl Answering {
    fn new(pulse: Arc<Pulse>) -> Self {
        pulse.set(Beat::Answering);
        Self(pulse)
    }
}
impl Drop for Answering {
    fn drop(&mut self) {
        self.0.set(Beat::Idle(Instant::now() + IDLE));
    }
}

struct Watched<I> {
    io: I,
    pulse: Arc<Pulse>,
}
impl<I: AsyncRead + Unpin> AsyncRead for Watched<I> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.io).poll_read(cx, buf))?;
        if buf.filled().len() > before {
            self.pulse.read();
        }
        Poll::Ready(Ok(()))
    }
}
impl<I: AsyncWrite + Unpin> AsyncWrite for Watched<I> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let sent = ready!(Pin::new(&mut self.io).poll_write(cx, data))?;
        self.pulse.wrote();
        Poll::Ready(Ok(sent))
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let sent = ready!(Pin::new(&mut self.io).poll_write_vectored(cx, data))?;
        self.pulse.wrote();
        Poll::Ready(Ok(sent))
    }
    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}
