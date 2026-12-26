//! Accept loops. One serves the gateway's address. While that is on loopback,
//! others serve the addresses WSL distros reach Windows at.
use super::connection::{Connection, Hub};
use crate::{
    listen,
    listen::interfaces::Network,
    tls::Tls,
    wsl::{self, Kind, Look, Seen},
};
use std::{
    collections::{BTreeMap, HashSet},
    io::{self, ErrorKind},
    net::{SocketAddr, TcpListener as StdListener},
    sync::Arc,
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Notify, oneshot, watch},
    task::JoinHandle,
    time::sleep,
};

/// The WSL VM and its adapter come with the first distro and go with
/// `wsl --shutdown`, often to another address.
const LOOK: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub(super) enum Door {
    Main(Option<Arc<Tls>>),
    /// Plain HTTP even with TLS on: a distro is on this computer.
    Wsl,
    Via(watch::Receiver<Vec<Network>>),
}
impl Door {
    fn lets_in(&self, facts: &Connection) -> bool {
        match self {
            Self::Via(networks) => {
                wsl::lets_in(facts.peer.ip(), facts.local.ip(), &networks.borrow())
            }
            _ => true,
        }
    }
}

/// Stops when dropped. `close` also waits until the socket is released.
pub(super) struct Accepting {
    pub at: SocketAddr,
    listener: Arc<TcpListener>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}
impl Accepting {
    pub fn start(listener: StdListener, door: Door, hub: Arc<Hub>) -> io::Result<Self> {
        let listener = Arc::new(TcpListener::from_std(listener)?);
        let (stop, stopped) = oneshot::channel();
        Ok(Self {
            at: listener.local_addr()?,
            task: tokio::spawn(accept(listener.clone(), door, hub, stopped)),
            listener,
            stop,
        })
    }
    /// Another handle of the same socket. Connections go on arriving there
    /// after this one is closed.
    pub fn share(&self) -> io::Result<StdListener> {
        #[cfg(unix)]
        let copy = std::os::fd::AsFd::as_fd(&*self.listener).try_clone_to_owned()?;
        #[cfg(windows)]
        let copy =
            std::os::windows::io::AsSocket::as_socket(&*self.listener).try_clone_to_owned()?;
        Ok(copy.into())
    }
    /// Every connection taken is registered with the hub when this returns.
    pub async fn close(self) {
        drop(self.listener);
        drop(self.stop);
        let _ = self.task.await;
    }
}

async fn accept(
    listener: Arc<TcpListener>,
    door: Door,
    hub: Arc<Hub>,
    mut stopped: oneshot::Receiver<()>,
) {
    const PAUSES: [Duration; 2] = [Duration::from_millis(5), Duration::from_secs(1)];
    let mut pause = Duration::ZERO;
    loop {
        let taken = tokio::select! {
            biased;
            _ = &mut stopped => return,
            taken = listener.accept() => taken,
        };
        match taken {
            Ok((stream, _)) => {
                pause = Duration::ZERO;
                take(stream, &door, &hub);
            }
            // The client left before it was accepted.
            Err(e) if ended(&e) => (),
            Err(e) => {
                // Out of file descriptors and the like.
                if pause.is_zero() {
                    eprintln!("gateway: cannot accept a connection, trying again: {e}");
                }
                pause = (pause * 2).clamp(PAUSES[0], PAUSES[1]);
                tokio::select! {
                    _ = &mut stopped => return,
                    () = sleep(pause) => (),
                }
            }
        }
    }
}
fn ended(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::ConnectionAborted | ErrorKind::ConnectionReset | ErrorKind::ConnectionRefused
    )
}

fn take(stream: TcpStream, door: &Door, hub: &Arc<Hub>) {
    // An error means that the client has gone.
    let Ok(facts) = Connection::of(&stream) else {
        return;
    };
    if !door.lets_in(&facts) {
        return;
    }
    // Both as in 0.1.17. Keepalive ends connections whose client vanished.
    let _ = stream.set_nodelay(true);
    let probe = Duration::from_secs(15);
    let alive = socket2::TcpKeepalive::new()
        .with_time(probe)
        .with_interval(probe);
    let _ = socket2::SockRef::from(&stream).set_tcp_keepalive(&alive);
    let tls = match door {
        Door::Main(tls) => tls.clone(),
        Door::Wsl | Door::Via(_) => None,
    };
    hub.start(stream, facts, tls);
}

/// The listeners for WSL, opened and closed as its networks come and go.
pub(super) struct Beside {
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}
impl Beside {
    pub fn start(
        look: Look,
        main: watch::Receiver<Option<SocketAddr>>,
        hub: Arc<Hub>,
        nudge: Arc<Notify>,
    ) -> Self {
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(follow(look, main, hub, nudge, stopped));
        Self { stop, task }
    }
    pub async fn close(self) {
        drop(self.stop);
        let _ = self.task.await;
    }
}

// An OS query can hang indefinitely. Keep at most one in flight, outside
// Tokio's blocking pool so even runtime shutdown need not join it.
async fn inspect(look: Look) -> Option<Seen> {
    let (send, receive) = oneshot::channel();
    std::thread::Builder::new()
        .spawn(move || {
            let _ = send.send(look());
        })
        .ok()?;
    receive.await.ok()?.ok()
}

async fn follow(
    look: Look,
    mut main: watch::Receiver<Option<SocketAddr>>,
    hub: Arc<Hub>,
    nudge: Arc<Notify>,
    mut stopped: oneshot::Receiver<()>,
) {
    let (networks, peers) = watch::channel(Vec::new());
    let mut seen = Seen::default();
    let mut open = BTreeMap::new();
    let mut refused = HashSet::new();
    let mut ending = main.clone();
    loop {
        // Observe handover as well as shutdown, before starting a new look
        // and while waiting for one. Leave move notifications for `main`.
        let found = tokio::select! {
            biased;
            _ = &mut stopped => break,
            _ = ending.wait_for(Option::is_none) => break,
            found = inspect(look.clone()) => found,
        };
        if let Some(now) = found {
            networks.send_replace(now.networks.clone());
            seen = now;
        }
        let Some(at) = *main.borrow_and_update() else {
            break;
        };
        let wanted = wsl::wanted(Some(at), &seen);
        for (_, (_, gone)) in open.extract_if(.., |at, (kind, _)| wanted.get(at) != Some(kind)) {
            Accepting::close(gone).await;
        }
        refused.retain(|at| wanted.contains_key(at));
        for (at, kind) in wanted {
            if open.contains_key(&at) {
                continue;
            }
            let door = match kind {
                Kind::Network => Door::Wsl,
                Kind::Via => Door::Via(peers.clone()),
            };
            match open_beside(at, door, &hub) {
                Ok(listener) => {
                    refused.remove(&at);
                    open.insert(at, (kind, listener));
                }
                Err(e) if refused.insert(at) => {
                    eprintln!("gateway: cannot listen for WSL at {at}: {e}");
                }
                Err(_) => (),
            }
        }
        tokio::select! {
            biased;
            _ = &mut stopped => break,
            // Moved, or gone with its sender.
            changed = main.changed() => if changed.is_err() {
                break;
            },
            () = nudge.notified() => (),
            () = sleep(LOOK) => (),
        }
    }
    for (_, listener) in open.into_values() {
        listener.close().await;
    }
}
fn open_beside(at: SocketAddr, door: Door, hub: &Arc<Hub>) -> io::Result<Accepting> {
    Accepting::start(listen::bind(&[at], false)?, door, hub.clone())
}
