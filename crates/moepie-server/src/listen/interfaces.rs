//! Reads the network interfaces of this computer. Blocking, never changes one.
use std::{
    io,
    net::IpAddr,
    sync::{Arc, mpsc},
};
use tokio::sync::oneshot;

/// One lazy OS thread per source. Enumeration may never return, so neither
/// stopping a server nor dropping the Tokio runtime can join this worker.
/// Cancelling an await keeps the same outstanding read for the next caller.
type Reply<T> = oneshot::Sender<io::Result<T>>;
pub(crate) struct Worker<T> {
    read: Arc<dyn Fn() -> io::Result<T> + Send + Sync>,
    sender: Option<mpsc::SyncSender<Reply<T>>>,
    pending: Option<oneshot::Receiver<io::Result<T>>>,
}
impl<T: Send + 'static> Worker<T> {
    pub fn new(read: Arc<dyn Fn() -> io::Result<T> + Send + Sync>) -> Self {
        Self {
            read,
            sender: None,
            pending: None,
        }
    }
    fn request(&mut self) -> io::Result<oneshot::Receiver<io::Result<T>>> {
        if self.sender.is_none() {
            let (tx, rx) = mpsc::sync_channel::<Reply<T>>(1);
            let read = self.read.clone();
            std::thread::Builder::new().spawn(move || {
                while let Ok(reply) = rx.recv() {
                    let _ = reply.send(read());
                }
            })?;
            self.sender = Some(tx);
        }
        let (send, receive) = oneshot::channel();
        if self.sender.as_ref().unwrap().try_send(send).is_err() {
            self.sender = None;
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        Ok(receive)
    }
    /// A previous timeout leaves one OS call in flight. Drain its reply before
    /// asking for a new snapshot so an expired address never gets a fresh TTL.
    pub async fn inspect_fresh(&mut self) -> io::Result<T> {
        if self.pending.is_some() {
            let _ = self.inspect().await;
        }
        self.inspect().await
    }
    pub async fn inspect(&mut self) -> io::Result<T> {
        if self.pending.is_none() {
            self.pending = Some(self.request()?);
        }
        let result = self.pending.as_mut().unwrap().await;
        self.pending = None;
        result.map_err(io::Error::other)?
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Interface {
    /// On Windows the name shown in Network Connections.
    pub name: String,
    pub up: bool,
    pub loopback: bool,
    pub addresses: Vec<Network>,
}

/// An address of this computer with the prefix length of its network.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Network {
    pub address: IpAddr,
    pub bits: u32,
}
impl Network {
    pub(crate) fn canonical(self) -> Self {
        let address = self.address.to_canonical();
        // A mapped IPv6 prefix includes the 96 bits before the IPv4 address.
        // A shorter one names no IPv4 network, so it covers the address only.
        let bits = if address == self.address {
            self.bits
        } else {
            self.bits.checked_sub(96).unwrap_or(32)
        };
        Self { address, bits }
    }
    pub fn contains(self, ip: IpAddr) -> bool {
        let network = self.canonical();
        let shared = match (network.address, ip.to_canonical()) {
            (IpAddr::V4(a), IpAddr::V4(b)) => (a.to_bits() ^ b.to_bits()).leading_zeros(),
            (IpAddr::V6(a), IpAddr::V6(b)) => (a.to_bits() ^ b.to_bits()).leading_zeros(),
            _ => return false,
        };
        shared >= network.bits
    }
}
impl std::fmt::Display for Network {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.address, self.bits)
    }
}

#[cfg(windows)]
pub fn read() -> io::Result<Vec<Interface>> {
    use ipconfig::{IfType, OperStatus};
    let adapters = ipconfig::get_adapters().map_err(io::Error::other)?;
    Ok(adapters
        .iter()
        .map(|adapter| Interface {
            name: adapter.friendly_name().into(),
            up: adapter.oper_status() == OperStatus::IfOperStatusUp,
            loopback: adapter.if_type() == IfType::SoftwareLoopback,
            addresses: adapter
                .ip_addresses()
                .iter()
                .map(|&ip| on_link(ip, adapter.prefixes()))
                .collect(),
        })
        .collect())
}

/// Windows lists an address apart from the networks its adapter reaches. The
/// host itself, the broadcast address and multicast are in that list too.
pub fn on_link(address: IpAddr, prefixes: &[(IpAddr, u32)]) -> Network {
    let address = address.to_canonical();
    let whole = if address.is_ipv4() { 32 } else { 128 };
    let bits = prefixes
        .iter()
        .map(|&(address, bits)| Network { address, bits }.canonical())
        .filter(|net| (1..whole).contains(&net.bits) && net.contains(address))
        .map(|net| net.bits)
        .max()
        .unwrap_or(whole);
    Network { address, bits }
}

#[cfg(unix)]
pub fn read() -> io::Result<Vec<Interface>> {
    Ok(unix_interfaces(nix::ifaddrs::getifaddrs()?))
}

#[cfg(unix)]
fn unix_interfaces(
    entries: impl Iterator<Item = nix::ifaddrs::InterfaceAddress>,
) -> Vec<Interface> {
    use nix::net::if_::InterfaceFlags;
    let mut out: Vec<Interface> = Vec::new();
    for entry in entries {
        let Some(address) = entry.address.as_ref().and_then(ip) else {
            continue;
        };
        let bits = match entry.netmask.as_ref().and_then(ip) {
            Some(IpAddr::V4(mask)) => mask.to_bits().leading_ones(),
            Some(IpAddr::V6(mask)) => mask.to_bits().leading_ones(),
            None if address.is_ipv4() => 32,
            None => 128,
        };
        let network = Network { address, bits };
        match out.iter_mut().find(|i| i.name == entry.interface_name) {
            Some(interface) => interface.addresses.push(network),
            None => out.push(Interface {
                name: entry.interface_name,
                up: entry.flags.contains(InterfaceFlags::IFF_UP),
                loopback: entry.flags.contains(InterfaceFlags::IFF_LOOPBACK),
                addresses: vec![network],
            }),
        }
    }
    out
}

pub(crate) fn has_network() -> io::Result<bool> {
    #[cfg(windows)]
    let interfaces = read()?;
    #[cfg(unix)]
    let interfaces = for_probe(nix::ifaddrs::getifaddrs()?);
    Ok(connected(&interfaces))
}

#[cfg(unix)]
fn for_probe(entries: impl Iterator<Item = nix::ifaddrs::InterfaceAddress>) -> Vec<Interface> {
    // A configured address can outlive its link. The listener still needs
    // that address, but it is no evidence of connectivity for a failed dial.
    use nix::net::if_::InterfaceFlags;
    unix_interfaces(entries.filter(|entry| entry.flags.contains(InterfaceFlags::IFF_RUNNING)))
}

fn connected(interfaces: &[Interface]) -> bool {
    interfaces.iter().any(|i| {
        i.up && !i.loopback
            && i.addresses.iter().any(|a| {
                let ip = a.address.to_canonical();
                !ip.is_loopback()
                    && !ip.is_unspecified()
                    && !ip.is_multicast()
                    && match ip {
                        IpAddr::V4(v) => !v.is_link_local() && !v.is_broadcast(),
                        IpAddr::V6(v) => !v.is_unicast_link_local(),
                    }
            })
    })
}

#[cfg(unix)]
#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/live_outbound/connectivity.rs"]
mod connectivity;

#[cfg(unix)]
fn ip(address: &nix::sys::socket::SockaddrStorage) -> Option<IpAddr> {
    let v4 = address.as_sockaddr_in().map(|a| a.ip().into());
    v4.or_else(|| address.as_sockaddr_in6().map(|a| a.ip().into()))
}

/// Every address, for the guard's own-address rule and the WSL vias.
pub fn own(interfaces: &[Interface]) -> Vec<IpAddr> {
    interfaces
        .iter()
        .flat_map(|i| &i.addresses)
        .map(|n| n.address.to_canonical())
        .collect()
}
