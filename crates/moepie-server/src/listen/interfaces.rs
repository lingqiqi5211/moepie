//! Reads the network interfaces of this computer. Blocking, never changes one.
use std::{io, net::IpAddr};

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
    pub fn contains(self, ip: IpAddr) -> bool {
        let shared = match (self.address.to_canonical(), ip.to_canonical()) {
            (IpAddr::V4(a), IpAddr::V4(b)) => (a.to_bits() ^ b.to_bits()).leading_zeros(),
            (IpAddr::V6(a), IpAddr::V6(b)) => (a.to_bits() ^ b.to_bits()).leading_zeros(),
            _ => return false,
        };
        shared >= self.bits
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
    let whole = if address.is_ipv4() { 32 } else { 128 };
    let bits = prefixes
        .iter()
        .filter(|&&(net, bits)| bits < whole && Network { address: net, bits }.contains(address))
        .map(|&(_, bits)| bits)
        .max()
        .unwrap_or(whole);
    Network { address, bits }
}

#[cfg(unix)]
pub fn read() -> io::Result<Vec<Interface>> {
    use nix::{ifaddrs::getifaddrs, net::if_::InterfaceFlags};
    let mut out: Vec<Interface> = Vec::new();
    for entry in getifaddrs()? {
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
    Ok(out)
}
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
