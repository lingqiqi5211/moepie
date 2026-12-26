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
    future::poll_fn,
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
    let peer = peer.to_canonical();
    peer.is_loopback() || peer == local.to_canonical()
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
    // hyper can take a last frame without another flush. Wait for `sooner`
    // before its first poll, so a change of the pulse always polls it again.
    if poll_fn(|cx| Poll::Ready(expired.as_mut().poll(cx).is_ready())).await {
        return;
    }
    let mut closing = false;
    loop {
        let next = if closing { Stage::Cut } else { Stage::Closing };
        tokio::select! {
            biased;
            _ = connection.as_mut() => return,
            () = &mut expired => return,
            _ = stage.wait_for(|s| *s >= next) => {
                if closing {
                    return;
                }
                closing = true;
                // Closes at once unless a request is on its way.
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

/// Dropping the body means hyper has taken the last frame. Its write buffer
/// and the transport may still have bytes to flush.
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
    Headers(Instant),
    /// The handler and the reply have their own limits.
    Answering,
    Flushing {
        read: bool,
    },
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
            beat: Beat::Headers(Instant::now() + HEADERS).into(),
            sooner: Notify::new(),
        }
    }
    fn set(&self, beat: Beat) {
        *self.beat.lock().unwrap() = beat;
        self.sooner.notify_one();
    }
    fn read(&self) {
        let mut beat = self.beat.lock().unwrap();
        match &mut *beat {
            Beat::Flushing { read } => *read = true,
            Beat::Idle(_) => {
                *beat = Beat::Headers(Instant::now() + HEADERS);
                self.sooner.notify_one();
            }
            Beat::Headers(_) | Beat::Answering => (),
        }
    }
    /// A flush between frames of a streaming body is not its end.
    fn flushed(&self) {
        let mut beat = self.beat.lock().unwrap();
        if let Beat::Flushing { read } = *beat {
            *beat = if read {
                Beat::Headers(Instant::now() + HEADERS)
            } else {
                Beat::Idle(Instant::now() + IDLE)
            };
            self.sooner.notify_one();
        }
    }
    fn until(&self) -> Option<Instant> {
        match *self.beat.lock().unwrap() {
            Beat::Headers(at) | Beat::Idle(at) => Some(at),
            Beat::Answering | Beat::Flushing { .. } => None,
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
        self.0.set(Beat::Flushing { read: false });
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/serving/flush.rs"]
mod flush;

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
        Pin::new(&mut self.io).poll_write(cx, data)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.io).poll_write_vectored(cx, data)
    }
    fn is_write_vectored(&self) -> bool {
        self.io.is_write_vectored()
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(Pin::new(&mut self.io).poll_flush(cx))?;
        self.pulse.flushed();
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}
