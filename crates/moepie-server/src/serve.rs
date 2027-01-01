//! The life of the listeners: open, move, hand over, drain. What is served is
//! a `Router` given from outside.
mod accept;
mod connection;
#[cfg(unix)]
mod limits;
#[cfg(unix)]
pub use limits::raise_file_limit;

pub use connection::{Connection, from_here};

use crate::{
    handover::Inherited,
    listen::{self, Problem},
    tls::Tls,
    wsl::Look,
};
use accept::{Accepting, Beside, Door};
use axum::Router;
use connection::{Hub, Stage};
use moepie_core::providers::GatewayConfig;
use moepie_gateway::Sockets;
use reqwest::{Client, redirect};
use std::{
    future::Future,
    io,
    net::{SocketAddr, TcpListener},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{Mutex, Notify, watch},
    time::{Instant, timeout, timeout_at},
};

/// The end of a gateway that nothing serves the port after.
const SHORT_DRAIN: Duration = Duration::from_secs(2);
/// The longest stream an agent has been seen to keep.
const HANDOVER_DRAIN: Duration = Duration::from_secs(15 * 60);
/// A connection taken before the handover has this long to send its next
/// request. The one after it dials the next gateway.
const NEXT_REQUEST: Duration = Duration::from_secs(5);

pub struct Options {
    /// Tried in order (`listen::Place::addresses`).
    pub addresses: Vec<SocketAddr>,
    pub sockets: Sockets,
    pub tls: Option<Arc<Tls>>,
    pub inherited: Option<Inherited>,
    pub wsl: Option<Look>,
    /// Another process may take the port while this one still has it. Both
    /// have to ask for it (Unix only), and the end waits as after a handover.
    pub beside: bool,
}
impl Options {
    pub fn new(addresses: Vec<SocketAddr>, sockets: Sockets) -> Self {
        Self {
            addresses,
            sockets,
            tls: None,
            inherited: None,
            wsl: None,
            beside: false,
        }
    }
}

enum Main {
    Open(Accepting),
    HandedOver,
    Stopped,
}
struct Shared {
    hub: Arc<Hub>,
    tls: Option<Arc<Tls>>,
    beside: bool,
    main: Mutex<Main>,
    at: watch::Sender<Option<SocketAddr>>,
    look: Arc<Notify>,
    /// Neither a new address nor the one before it could be opened.
    lost: watch::Sender<Option<Problem>>,
}
impl Shared {
    fn open(&self, addresses: &[SocketAddr]) -> Result<Accepting, Problem> {
        self.start(listen::bind(addresses, self.beside)?)
    }
    fn start(&self, listener: TcpListener) -> Result<Accepting, Problem> {
        Accepting::start(listener, Door::Main(self.tls.clone()), self.hub.clone())
            .map_err(|e| Problem::Failed(e.to_string()))
    }

    async fn relisten(&self, addresses: &[SocketAddr]) -> Result<SocketAddr, Problem> {
        let mut main = self.main.lock().await;
        let Main::Open(old) = &*main else {
            return Err(Problem::Stopping);
        };
        let was = old.at;
        if listen::same(was, addresses) {
            return Ok(was);
        }
        // Take another port first. One that can't be had changes nothing.
        let mut opened = None;
        if addresses.iter().all(|at| at.port() != was.port()) {
            opened = Some(self.open(addresses)?);
        }
        // On the same port the old one has to go first.
        if let Main::Open(old) = std::mem::replace(&mut *main, Main::Stopped) {
            old.close().await;
        }
        let (now, result) = match opened.map_or_else(|| self.open(addresses), Ok) {
            Ok(new) => (new, Ok(())),
            Err(problem) => match self.open(&[was]) {
                Ok(back) => (back, Err(problem)),
                Err(_) => {
                    let lost = Problem::Lost(Box::new(problem));
                    self.at.send_replace(None);
                    self.lost.send_replace(Some(lost.clone()));
                    return Err(lost);
                }
            },
        };
        let at = now.at;
        *main = Main::Open(now);
        self.at.send_replace(Some(at));
        result.map(|()| at)
    }

    /// Every connection taken so far is known to the hub when this returns.
    async fn stop_accepting(&self, end: Main) {
        let mut main = self.main.lock().await;
        if matches!(*main, Main::HandedOver) {
            return;
        }
        self.hub.leave();
        self.at.send_replace(None);
        if let Main::Open(old) = std::mem::replace(&mut *main, end) {
            old.close().await;
        }
    }
}

/// Controls the listeners while `Server::run` serves.
#[derive(Clone)]
pub struct Handle(Arc<Shared>);
impl Handle {
    /// None once the gateway takes no more connections.
    pub fn address(&self) -> Option<SocketAddr> {
        *self.0.at.borrow()
    }
    /// Moves to where the settings now say. Requests in flight finish where
    /// they are. On an error the gateway serves where it did, except for
    /// `Problem::Lost`, which also ends `Server::run`.
    pub async fn relisten(&self, addresses: Vec<SocketAddr>) -> Result<SocketAddr, Problem> {
        // On a task of its own: the request that asks may come through the
        // very listener it moves, and end halfway.
        let shared = self.0.clone();
        tokio::spawn(async move { shared.relisten(&addresses).await })
            .await
            .unwrap_or(Err(Problem::Stopping))
    }
    /// A copy of the listening socket, to give to the next gateway.
    pub async fn share_listener(&self) -> io::Result<TcpListener> {
        match &*self.0.main.lock().await {
            Main::Open(main) => main.share(),
            _ => Err(Problem::Stopping.into()),
        }
    }
    /// The next gateway serves on the copy and has said so. From here on it
    /// takes every connection. This one finishes what it has and ends when its
    /// shutdown is signalled.
    pub async fn hand_over(&self) {
        let shared = self.0.clone();
        let _ = tokio::spawn(async move { shared.stop_accepting(Main::HandedOver).await }).await;
    }
    /// Looks for WSL networks and vias now, after one was changed.
    pub fn look_for_wsl(&self) {
        self.0.look.notify_one();
    }
}

pub struct Server {
    shared: Arc<Shared>,
    sockets: Sockets,
    wsl: Option<Beside>,
}
impl Server {
    /// Serves `app` from here on. Load what it needs before.
    pub fn open(app: Router, options: Options) -> Result<Self, Problem> {
        let shared = Arc::new(Shared {
            hub: Arc::new(Hub::new(app)),
            tls: options.tls,
            beside: options.beside,
            main: Main::Stopped.into(),
            at: watch::channel(None).0,
            look: Arc::default(),
            lost: watch::channel(None).0,
        });
        let inherited = options
            .inherited
            .and_then(|i| i.matching(&options.addresses));
        let main = match inherited {
            Some(inherited) => {
                let main = shared.start(inherited.listener)?;
                tokio::task::spawn_blocking(inherited.ack);
                main
            }
            None => shared.open(&options.addresses)?,
        };
        shared.at.send_replace(Some(main.at));
        *shared.main.try_lock().expect("not shared yet") = Main::Open(main);
        let wsl = options.wsl.map(|look| {
            let main = shared.at.subscribe();
            Beside::start(look, main, shared.hub.clone(), shared.look.clone())
        });
        Ok(Self {
            shared,
            sockets: options.sockets,
            wsl,
        })
    }
    pub fn handle(&self) -> Handle {
        Handle(self.shared.clone())
    }

    /// Serves until `shutdown`, then answers what it took and runs `finish`:
    /// close upstream connections, stop the workers, then persist usage and rests.
    /// Each component bounds its own wait so a stall cannot skip the next save.
    pub async fn run(
        self,
        shutdown: impl Future<Output = ()>,
        finish: impl Future<Output = io::Result<()>>,
    ) -> io::Result<()> {
        let mut lost = self.shared.lost.subscribe();
        let lost = tokio::select! {
            biased;
            () = shutdown => None,
            Ok(problem) = lost.wait_for(Option::is_some) => problem.clone(),
        };
        self.drain().await;
        let finished = finish.await;
        lost.map_or(finished, |problem| Err(problem.into()))
    }

    async fn drain(self) {
        let Self {
            shared,
            sockets,
            wsl,
        } = self;
        let now = Instant::now();
        shared.stop_accepting(Main::Stopped).await;
        if let Some(wsl) = wsl {
            wsl.close().await;
        }
        let hub = &shared.hub;
        let over = shared.beside || matches!(*shared.main.lock().await, Main::HandedOver);
        let end = now + if over { HANDOVER_DRAIN } else { SHORT_DRAIN };
        if over {
            // The next request of a client may be on its way on a connection
            // that looks idle. Closing now would cut it.
            let _ = timeout(NEXT_REQUEST, hub.empty()).await;
        }
        sockets.drain();
        hub.enter(Stage::Closing);
        let done = || async { tokio::join!(hub.empty(), sockets.empty()) };
        if timeout_at(end, done()).await.is_err() {
            sockets.abort();
            hub.enter(Stage::Cut);
            // Let the requests cut off here release what they hold.
            let _ = timeout(Duration::from_secs(1), done()).await;
        }
    }
}

pub const DEFAULT_ADDR: &str = "127.0.0.1:3425";

/// The CLI address parser and the healthcheck stay local.
pub fn local_addr(value: &str) -> io::Result<SocketAddr> {
    value
        .parse::<SocketAddr>()
        .ok()
        .filter(|a| a.ip().is_loopback())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "MAGPIE_ADDR must be a loopback IP and port",
            )
        })
}

pub async fn serve(
    addr: SocketAddr,
    config: Option<PathBuf>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let catalog = match config {
        Some(path) => tokio::task::spawn_blocking(move || GatewayConfig::load(&path))
            .await?
            .map_err(io::Error::other)?,
        None => GatewayConfig::default(),
    };
    let server = crate::assembly::GatewayServer::explicit(addr, catalog).await?;
    if let Some(at) = server.control().address() {
        moepie_core::termsafe::diagnostic(format_args!("gateway listening on http://{at}"));
    }
    server.run(shutdown).await
}

pub async fn healthcheck(addr: SocketAddr) -> io::Result<()> {
    gateway_pid(addr).await.map(drop)
}

/// A local discovery reply can identify the process for read-only diagnostics.
/// A reported PID is never authority to stop a process.
pub async fn gateway_pid(addr: SocketAddr) -> io::Result<Option<u32>> {
    if !addr.ip().is_loopback() {
        return Err(io::Error::other("no healthy gateway at MAGPIE_ADDR"));
    }
    query_pid(addr).await
}

/// Unlike healthcheck, a pinned service may only listen on a LAN interface.
/// Require that exact address on this machine, never just its subnet.
pub fn service_address(
    addr: SocketAddr,
    interfaces: &[crate::listen::interfaces::Interface],
) -> bool {
    addr.ip().is_loopback()
        || interfaces.iter().any(|i| {
            i.up && i
                .addresses
                .iter()
                .any(|n| n.address.to_canonical() == addr.ip())
        })
}

pub async fn service_pid(addr: SocketAddr) -> io::Result<Option<u32>> {
    if !addr.ip().is_loopback() && !service_address(addr, &crate::listen::interfaces::read()?) {
        return Err(io::Error::other("Not an address of this computer"));
    }
    query_pid(addr).await
}

async fn query_pid(addr: SocketAddr) -> io::Result<Option<u32>> {
    let failed = || io::Error::other("no healthy gateway at MAGPIE_ADDR");
    let mut reply = Client::builder()
        .local_address(addr.ip())
        .no_proxy()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|_| failed())?
        .get(format!("http://{addr}/"))
        .send()
        .await
        .map_err(|_| failed())?;
    if reply.status() != 200 {
        return Err(failed());
    }
    let mut bytes = Vec::new();
    while let Some(part) = reply.chunk().await.map_err(|_| failed())? {
        if bytes.len() + part.len() > 4096 {
            return Err(failed());
        }
        bytes.extend_from_slice(&part);
    }
    let info: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| failed())?;
    if info["name"] != "magpie" {
        return Err(failed());
    }
    Ok(info["pid"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0))
}
