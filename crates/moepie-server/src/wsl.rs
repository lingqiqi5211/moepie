//! A WSL distro under NAT, the default, reaches Windows at the address Windows
//! has on the WSL network and not at 127.0.0.1. While the gateway listens on
//! loopback alone it also listens there. The guard decides who is answered.
//! Nothing here changes a network, a firewall or a distro.
use crate::listen::interfaces::{self, Interface, Network};
use moepie_core::fs_store;
use std::{
    collections::BTreeMap,
    io,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
};

/// What one look at this computer found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    /// Windows' own address on each WSL network.
    pub networks: Vec<Network>,
    /// Other addresses of Windows that a distro is pointed at because a
    /// firewall keeps it off the WSL network, and those being tried.
    pub vias: Vec<IpAddr>,
    pub own: Vec<IpAddr>,
}
impl Seen {
    pub fn new(interfaces: &[Interface], vias: Vec<IpAddr>) -> Self {
        Self {
            networks: networks(interfaces),
            vias,
            own: interfaces::own(interfaces),
        }
    }
}

/// Blocking. An error keeps what was seen before.
pub type Look = Arc<dyn Fn() -> io::Result<Seen> + Send + Sync>;

/// Reads this computer. `dir` is the data directory, which holds the vias.
/// None where there is no WSL.
pub fn system(dir: PathBuf) -> Option<Look> {
    cfg!(windows).then(|| -> Look {
        let last = Mutex::new(Vec::new());
        Arc::new(move || {
            let mut last = last.lock().unwrap();
            // A missing file clears the list. An unreadable one says nothing
            // about the interfaces or the last successfully read list.
            if let Ok(text) = fs_store::read(&dir.join("wsl-via")) {
                let vias = parse_vias(&String::from_utf8_lossy(&text.unwrap_or_default()));
                *last = vias.used.into_iter().chain(vias.trying).collect();
            }
            let all = last.clone();
            drop(last);
            Ok(Seen::new(&interfaces::read()?, all))
        })
    })
}

/// The adapters named "vEthernet (WSL)" or, with the Hyper-V firewall,
/// "vEthernet (WSL (Hyper-V firewall))". They exist while the WSL VM runs.
pub fn networks(interfaces: &[Interface]) -> Vec<Network> {
    interfaces
        .iter()
        .filter(|i| i.up && i.name.contains("(WSL"))
        .flat_map(|i| i.addresses.iter().copied().map(Network::canonical))
        .filter(|n| matches!(n.address, IpAddr::V4(ip) if !ip.is_link_local()))
        .collect()
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Vias {
    pub used: Vec<IpAddr>,
    /// Listened at while a distro is asked, never written to an agent.
    pub trying: Vec<IpAddr>,
}
/// One address a line, those being tried after "try ".
pub fn parse_vias(text: &str) -> Vias {
    let mut vias = Vias::default();
    for line in text.lines() {
        let line = line.trim();
        let (list, address) = match line.strip_prefix("try ") {
            Some(rest) => (&mut vias.trying, rest.trim()),
            None => (&mut vias.used, line),
        };
        if let Ok(ip) = address.parse::<IpAddr>().map(|ip| ip.to_canonical())
            && !ip.is_unspecified()
            && !list.contains(&ip)
        {
            list.push(ip);
        }
    }
    vias
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Network,
    /// On the local network too, so only some peers are let in.
    Via,
}

/// Where to listen beside `main`. Nothing once it is on every interface or on
/// an address of the user's choice.
pub fn wanted(main: Option<SocketAddr>, seen: &Seen) -> BTreeMap<SocketAddr, Kind> {
    let mut out = BTreeMap::new();
    let Some(main) = main
        .map(|at| SocketAddr::new(at.ip().to_canonical(), at.port()))
        .filter(|at| at.ip().is_loopback())
    else {
        return out;
    };
    for network in &seen.networks {
        out.insert(
            (network.address.to_canonical(), main.port()).into(),
            Kind::Network,
        );
    }
    for via in &seen.vias {
        let ip = via.to_canonical();
        let at = SocketAddr::new(ip, main.port());
        if at != main && seen.own.iter().any(|own| own.to_canonical() == ip) {
            out.entry(at).or_insert(Kind::Via);
        }
    }
    out
}

/// Windows gives a distro's connection to a via that same address as its
/// source. Anything else comes from the local network and is closed at once.
pub fn lets_in(peer: IpAddr, local: IpAddr, networks: &[Network]) -> bool {
    peer.to_canonical() == local.to_canonical() || networks.iter().any(|n| n.contains(peer))
}
