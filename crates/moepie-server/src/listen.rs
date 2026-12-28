//! Where the gateway listens. Decisions are pure. Only `bind` opens a socket.
pub mod advertise;
pub mod interfaces;

use moepie_core::gateway_settings::GatewaySettings;
use socket2::{Domain, Protocol, Socket, Type};
use std::{
    io::{self, ErrorKind},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener},
};
use thiserror::Error;

const DEFAULT_PORT: u16 = 3425;
const LOOPBACK: &str = "127.0.0.1";

/// Every message is shown to the user as it is.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum Problem {
    #[error("MAGPIE_ADDR must be a host and port such as 127.0.0.1:3425")]
    Address,
    #[error("cannot find the address of {0}")]
    Unknown(String),
    #[error("port {0} is in use by another program, pick another one")]
    Taken(u16),
    #[error("the system does not allow port {0}, pick another one")]
    Refused(u16),
    #[error("{0} is not an address of this computer")]
    Elsewhere(IpAddr),
    #[error("cannot open the gateway's address: {0}")]
    Failed(String),
    #[error("{0}. The previous address could not be taken back either")]
    Lost(Box<Problem>),
    #[error("{0}. Cannot restore the previous listener settings: {1}")]
    Rollback(Box<Problem>, String),
    #[error("cannot change the listening address while a listener copy is in use")]
    Shared,
    #[error("the gateway is stopping")]
    Stopping,
}
impl Problem {
    fn new(at: SocketAddr, error: &io::Error) -> Self {
        match error.kind() {
            ErrorKind::AddrInUse => Self::Taken(at.port()),
            ErrorKind::PermissionDenied => Self::Refused(at.port()),
            ErrorKind::AddrNotAvailable => Self::Elsewhere(at.ip()),
            _ => Self::Failed(error.to_string()),
        }
    }
}
impl From<Problem> for io::Error {
    fn from(problem: Problem) -> Self {
        let kind = match &problem {
            Problem::Address | Problem::Unknown(_) => ErrorKind::InvalidInput,
            Problem::Taken(_) => ErrorKind::AddrInUse,
            Problem::Refused(_) => ErrorKind::PermissionDenied,
            Problem::Elsewhere(_) => ErrorKind::AddrNotAvailable,
            _ => ErrorKind::Other,
        };
        Self::new(kind, problem)
    }
}

/// The address the user chose. Sharing opens every interface, but never widens
/// a host that MAGPIE_ADDR names itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    host: String,
    port: u16,
    shared: bool,
    /// MAGPIE_ADDR names this host, rather than every interface.
    pinned: bool,
}
impl Place {
    /// `env` is MAGPIE_ADDR. Without readable settings nothing is shared.
    pub fn new(env: &str, settings: Option<&GatewaySettings>) -> Result<Self, Problem> {
        let shared = settings.is_some_and(|s| s.lan);
        if env.is_empty() {
            let port = settings
                .map(GatewaySettings::listen_port)
                .filter(|p| *p >= 1024)
                .unwrap_or(DEFAULT_PORT);
            return Ok(Self {
                host: LOOPBACK.into(),
                port,
                shared,
                pinned: false,
            });
        }
        let (host, port) = split(env).ok_or(Problem::Address)?;
        let ip = host.parse::<IpAddr>().ok().map(|ip| ip.to_canonical());
        Ok(Self {
            host: ip.map_or_else(|| host.into(), |ip| ip.to_string()),
            port,
            shared,
            pinned: !host.is_empty() && !ip.is_some_and(|ip| ip.is_unspecified()),
        })
    }
    pub(crate) fn host(&self) -> &str {
        &self.host
    }
    pub fn port(&self) -> u16 {
        self.port
    }
    fn ip(&self) -> Option<IpAddr> {
        self.host.parse().ok()
    }
    fn everywhere(&self) -> bool {
        self.host.is_empty() || self.ip().is_some_and(|ip| ip.is_unspecified())
    }
    fn on_loopback(&self) -> bool {
        self.host.eq_ignore_ascii_case("localhost") || self.ip().is_some_and(|ip| ip.is_loopback())
    }
    /// The guard answers other machines, always with a gateway key, while the
    /// gateway is shared or MAGPIE_ADDR already puts it on the network.
    pub fn serves_others(&self) -> bool {
        self.shared || !self.on_loopback()
    }
    /// The base URL that agents on this computer use.
    pub fn local_url(&self) -> String {
        format!("http://{}", self.local_address(self.port))
    }
    /// Keep an explicit hostname, but use the port assigned by the listener.
    pub(crate) fn local_address(&self, port: u16) -> String {
        let host = if self.everywhere() {
            LOOPBACK
        } else {
            &self.host
        };
        join(host, port)
    }
    /// Addresses to try in order. All interfaces means IPv6 and IPv4 on one
    /// socket, with IPv4 alone where the system has no IPv6.
    pub async fn addresses(&self) -> Result<Vec<SocketAddr>, Problem> {
        if self.everywhere() || self.shared && !self.pinned {
            return Ok(vec![
                (Ipv6Addr::UNSPECIFIED, self.port).into(),
                (Ipv4Addr::UNSPECIFIED, self.port).into(),
            ]);
        }
        if let Some(ip) = self.ip() {
            return Ok(vec![(ip, self.port).into()]);
        }
        let unknown = || Problem::Unknown(self.host.clone());
        let found = tokio::net::lookup_host((self.host.as_str(), self.port)).await;
        let mut found: Vec<_> = found.map_err(|_| unknown())?.collect();
        found.sort_by_key(SocketAddr::is_ipv6);
        if found.is_empty() {
            return Err(unknown());
        }
        Ok(found)
    }
}

/// Host and port, with the brackets of an IPv6 address removed.
fn split(value: &str) -> Option<(&str, u16)> {
    let (host, port) = value.rsplit_once(':')?;
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.strip_suffix(']')?,
        None if host.contains(':') => return None,
        None => host,
    };
    let clean = !host.contains(['[', ']', '/', '@']) && !host.contains(char::is_whitespace);
    (clean && port.bytes().all(|b| b.is_ascii_digit())).then_some(())?;
    Some((host, port.parse().ok()?))
}
fn join(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Whether a socket at `at` already serves one of the addresses asked for.
/// Every interface over IPv4 and over IPv6 count as the same place.
pub fn same(at: SocketAddr, wanted: &[SocketAddr]) -> bool {
    let ip = at.ip().to_canonical();
    wanted.iter().any(|w| {
        let other = w.ip().to_canonical();
        w.port() == at.port() && (other == ip || other.is_unspecified() && ip.is_unspecified())
    })
}

/// The first address the system can serve. A port in use is final, so that the
/// gateway never ends up on fewer interfaces than asked for. `beside` lets
/// another process take the same port while this one finishes (Unix only).
pub fn bind(addresses: &[SocketAddr], beside: bool) -> Result<TcpListener, Problem> {
    let mut problem = Problem::Address;
    for &at in addresses {
        match open(at, beside) {
            Ok(listener) => return Ok(listener),
            Err(e) => problem = Problem::new(at, &e),
        }
        if matches!(problem, Problem::Taken(_) | Problem::Refused(_)) {
            break;
        }
    }
    Err(problem)
}
fn open(at: SocketAddr, beside: bool) -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::for_address(at), Type::STREAM, Some(Protocol::TCP))?;
    if at.ip() == Ipv6Addr::UNSPECIFIED {
        socket.set_only_v6(false)?;
    }
    // Windows gives this option another meaning, sharing a port in use.
    #[cfg(unix)]
    {
        socket.set_reuse_address(true)?;
        socket.set_reuse_port(beside)?;
    }
    #[cfg(not(unix))]
    let _ = beside;
    socket.bind(&at.into())?;
    socket.listen(1024)?;
    socket.set_nonblocking(true)?;
    Ok(socket.into())
}
