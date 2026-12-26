//! The addresses offered to other machines.
use super::{Place, interfaces::Interface, join};
use reqwest::Url;
use std::{
    net::{IpAddr, Ipv4Addr},
    path::Path,
};
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
#[error("ignoring MAGPIE_PUBLIC_URL, expected a plain HTTP or HTTPS address with a host")]
pub struct Invalid;

pub fn scheme(tls: bool) -> &'static str {
    if tls { "https" } else { "http" }
}

/// MAGPIE_PUBLIC_URL with a scheme and without trailing slashes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicUrl {
    url: String,
    host: String,
}
impl PublicUrl {
    /// A caller treats an invalid value as unset and reports it once.
    pub fn parse(value: &str, tls: bool) -> Result<Option<Self>, Invalid> {
        let value = value.trim();
        if value.is_empty() {
            return Ok(None);
        }
        let trimmed = value.trim_end_matches('/');
        let url = if value.contains("://") {
            trimmed.to_owned()
        } else {
            format!("{}://{trimmed}", scheme(tls))
        };
        // The URL parser drops an empty user name and repairs other mistakes.
        let authority = url.split('/').nth(2).ok_or(Invalid)?;
        if authority.is_empty()
            || authority.contains(['@', '\\'])
            || url.contains(|c: char| c.is_whitespace())
        {
            return Err(Invalid);
        }
        let parsed = Url::parse(&url).map_err(|_| Invalid)?;
        let plain = matches!(parsed.scheme(), "http" | "https")
            && parsed.query().is_none()
            && parsed.fragment().is_none();
        let host = parsed.host_str().filter(|_| plain).ok_or(Invalid)?;
        let host = host.trim_matches(['[', ']']).to_owned();
        Ok(Some(Self { url, host }))
    }
    pub fn as_str(&self) -> &str {
        &self.url
    }
    pub fn host(&self) -> &str {
        &self.host
    }
}

/// Carrier-grade NAT, which Tailscale uses.
fn carrier(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && b & 0xc0 == 64
}
/// 198.18.0.0/15. Proxies take it for TUN interfaces and fake DNS answers.
fn fake(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 198 && b & 0xfe == 18
}

/// An address any computer online may reach.
pub fn public(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => {
            !(ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_loopback()
                || ip.is_multicast()
                || ip.is_link_local()
                || ip.is_private()
                || carrier(ip)
                || fake(ip))
        }
        IpAddr::V6(ip) => {
            !(ip.is_unspecified()
                || ip.is_loopback()
                || ip.is_multicast()
                || ip.is_unicast_link_local()
                || ip.is_unique_local())
        }
    }
}

/// IPv4 addresses other machines can reach, those of a home or office network
/// first and public ones last. Within each kind keep the system's order.
pub fn hosts(interfaces: &[Interface]) -> Vec<Ipv4Addr> {
    let mut found: Vec<_> = interfaces
        .iter()
        .filter(|i| i.up && !i.loopback)
        .flat_map(|i| &i.addresses)
        .filter_map(|n| match n.address.to_canonical() {
            IpAddr::V4(ip) => Some(ip),
            IpAddr::V6(_) => None,
        })
        .filter(|ip| !ip.is_loopback() && !ip.is_link_local() && !fake(*ip))
        .collect();
    found.sort_by_key(|&ip| match ip {
        ip if ip.is_private() => 0,
        ip if public(ip.into()) => 2,
        _ => 1,
    });
    found
}

/// The base URLs other machines reach the gateway at. Behind a proxy on
/// loopback only MAGPIE_PUBLIC_URL can say.
pub fn urls(
    place: &Place,
    public: Option<&PublicUrl>,
    interfaces: &[Interface],
    tls: bool,
) -> Vec<String> {
    if let Some(public) = public {
        return vec![public.url.clone()];
    }
    let base = |host: &str| format!("{}://{}", scheme(tls), join(host, place.port));
    if place.pinned {
        if place.on_loopback() {
            return vec![];
        }
        return vec![base(&place.host)];
    }
    let hosts = hosts(interfaces);
    hosts.iter().map(|ip| base(&ip.to_string())).collect()
}

/// Whether the system under `root` is a container's, by the marker file of
/// Docker or Podman, or by the control group of its first process. The address
/// it finds for itself can't be reached from other machines.
pub fn in_container(root: &Path) -> bool {
    if [".dockerenv", "run/.containerenv"]
        .iter()
        .any(|file| root.join(file).exists())
    {
        return true;
    }
    let Ok(Some(group)) = moepie_core::fs_store::read(&root.join("proc/1/cgroup")) else {
        return false;
    };
    let group = String::from_utf8_lossy(&group);
    ["docker", "containerd", "kubepods", "libpod", "lxc"]
        .iter()
        .any(|runtime| group.contains(runtime))
}
