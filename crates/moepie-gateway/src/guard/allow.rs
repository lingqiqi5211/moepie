//! Connection policy. Nothing here interprets a forwarded address as a peer.
use axum::http::HeaderMap;
use moepie_core::fs_store::{self, Access, FileLock};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use std::{io, net::IpAddr, path::Path, time::Duration};
use tokio::time::Instant;

#[derive(Clone, Copy)]
struct Network {
    address: IpAddr,
    bits: u32,
}
impl Network {
    fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let (host, prefix) = match value.split_once('/') {
            Some((host, prefix)) if prefix.bytes().all(|b| b.is_ascii_digit()) => {
                (host, Some(prefix.parse::<u32>().ok()?))
            }
            _ => (
                value
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .unwrap_or(value),
                None,
            ),
        };
        let ip = host.parse::<IpAddr>().ok()?;
        let width = if ip.is_ipv4() { 32 } else { 128 };
        let mut bits = prefix.unwrap_or(width);
        if bits > width {
            return None;
        }
        let address = ip.to_canonical();
        if address != ip {
            bits = bits.checked_sub(96)?;
        }
        Some(Self { address, bits })
    }
    fn contains(self, ip: IpAddr) -> bool {
        match (self.address, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(a)) => {
                (net.to_bits() ^ a.to_bits()).leading_zeros() >= self.bits
            }
            (IpAddr::V6(net), IpAddr::V6(a)) => {
                (net.to_bits() ^ a.to_bits()).leading_zeros() >= self.bits
            }
            _ => false,
        }
    }
}

#[derive(Clone, Default)]
pub struct Allow {
    open: bool,
    networks: Vec<Network>,
    previous: Option<Vec<Network>>,
}
impl Allow {
    /// None means there is no last-known-good settings snapshot. A nonempty
    /// override takes precedence. Even an all-invalid list stays restrictive.
    pub fn new(saved: Option<&[String]>, env: &str) -> Self {
        let env = env.trim();
        let networks = if env.is_empty() {
            saved
                .unwrap_or_default()
                .iter()
                .filter_map(|s| Network::parse(s))
                .collect()
        } else {
            env.split([',', ';', ' ', '\t', '\n'])
                .filter_map(Network::parse)
                .collect()
        };
        Self {
            open: env.is_empty() && saved.is_some_and(<[String]>::is_empty),
            networks,
            previous: None,
        }
    }
    /// Both lists must admit the connection until the new bind succeeds.
    pub fn restrict(&mut self, old: &Self) {
        if self.open {
            self.clone_from(old);
        } else if !old.open {
            self.previous = Some(old.networks.clone());
        }
    }
    pub fn permits(&self, peer: IpAddr, own: &[IpAddr]) -> bool {
        let ip = peer.to_canonical();
        !ip.is_unspecified()
            && !ip.is_multicast()
            && (self.open
                || ip.is_loopback()
                || self.networks.iter().any(|n| n.contains(ip))
                    && self
                        .previous
                        .as_ref()
                        .is_none_or(|list| list.iter().any(|n| n.contains(ip)))
                || own.contains(&ip))
    }
    pub(super) fn unrestricted(&self) -> bool {
        self.open
    }
}

/// Failure clears the address exception and starts the retry interval.
#[derive(Clone, Debug, Default)]
pub struct Interfaces {
    at: Option<Instant>,
    addresses: std::sync::Arc<[IpAddr]>,
    truncated: bool,
}
impl Interfaces {
    pub fn due(&self, now: Instant) -> bool {
        self.at
            .and_then(|at| now.checked_duration_since(at))
            .is_none_or(|age| age >= Duration::from_secs(1))
    }
    pub fn contains(&self, ip: IpAddr) -> bool {
        self.addresses.contains(&ip.to_canonical())
    }
    /// An incomplete list can grant a known local peer an exception, but
    /// cannot prove that a different address belongs to another machine.
    pub fn outbound(self) -> std::sync::Arc<[IpAddr]> {
        if self.truncated {
            Default::default()
        } else {
            self.addresses
        }
    }
    pub fn refresh(
        &mut self,
        now: Instant,
        read: impl FnOnce() -> io::Result<Vec<IpAddr>>,
    ) -> &[IpAddr] {
        if self.due(now) {
            let addresses = read().unwrap_or_default();
            self.truncated = addresses.len() > 256;
            self.addresses = addresses
                .into_iter()
                .take(256)
                .map(|a| a.to_canonical())
                .collect();
            self.at = Some(now);
        }
        &self.addresses
    }
}

pub(super) fn forwarded(h: &HeaderMap) -> bool {
    h.keys().any(|name| {
        name.as_str().starts_with("x-forwarded-")
            || matches!(
                name.as_str(),
                "forwarded"
                    | "x-real-ip"
                    | "cf-connecting-ip"
                    | "true-client-ip"
                    | "tailscale-user-login"
            )
    })
}

/// Set by the accept loop from the connected socket, never from Host.
#[derive(Clone, Copy)]
pub struct Destination(pub IpAddr);

#[derive(Clone)]
pub struct WslKey(hmac::Tag);
fn comparator() -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, b"gateway WSL comparison v1")
}
impl WslKey {
    /// Explicit setup only, in a blocking worker. Never create a key on a request.
    pub fn provision(dir: &Path) -> io::Result<String> {
        use std::fmt::Write;
        let _lock = FileLock::take(&dir.join("wsl-key.lock"), Duration::from_secs(2))?;
        if let Some(key) = Self::read(dir)? {
            return Ok(key);
        }
        let mut random = [0; 24];
        SystemRandom::new()
            .fill(&mut random)
            .map_err(|_| io::Error::other("randomness unavailable"))?;
        let mut key = String::from("wsl-");
        for b in random {
            write!(key, "{b:02x}").expect("string output");
        }
        fs_store::write_atomic(
            &dir.join("wsl-key"),
            format!("{key}\n").as_bytes(),
            Access::Private,
        )?;
        Ok(key)
    }
    fn read(dir: &Path) -> io::Result<Option<String>> {
        let Some(data) = fs_store::read(&dir.join("wsl-key"))? else {
            return Ok(None);
        };
        let key = std::str::from_utf8(&data).unwrap_or_default().trim();
        if !key
            .strip_prefix("wsl-")
            .is_some_and(|s| s.len() == 48 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Some(key.to_owned()))
    }
    pub fn load(dir: &Path) -> io::Result<Option<Self>> {
        Ok(Self::read(dir)?.map(|key| Self(hmac::sign(&comparator(), key.as_bytes()))))
    }
    fn token<'a>(&self, value: &'a str) -> Option<&'a str> {
        let (key, rest) = value.split_at_checked(52)?;
        hmac::verify(&comparator(), key.as_bytes(), self.0.as_ref()).ok()?;
        if rest.is_empty() {
            return Some("");
        }
        rest.strip_prefix('-').and_then(super::caller::label)
    }
}

#[derive(Clone)]
pub struct Wsl {
    key: WslKey,
    interfaces: Vec<Network>,
    via: Vec<IpAddr>,
}
impl Wsl {
    pub fn new(key: WslKey, networks: &[&str], via: Vec<IpAddr>) -> Self {
        Self {
            key,
            interfaces: networks.iter().filter_map(|v| Network::parse(v)).collect(),
            via: via.into_iter().map(|addr| addr.to_canonical()).collect(),
        }
    }
    /// A failed scan may keep the previous network evidence, never an old key.
    pub fn rekey(&mut self, key: WslKey) {
        self.key = key;
    }
    pub(super) fn consume(
        &self,
        peer: IpAddr,
        dest: Destination,
        keys: &mut Vec<String>,
        bearer_jwt: &mut bool,
    ) -> Option<String> {
        let local = dest.0.to_canonical();
        if local.is_loopback() || local.is_unspecified() || peer.is_loopback() {
            return None;
        }
        let via = self.via.contains(&local);
        if !(via && local == peer
            || self
                .interfaces
                .iter()
                .any(|n| (via || n.address == local) && n.contains(peer)))
        {
            return None;
        }
        let mut hint = None;
        let mut slot = 0;
        keys.retain(|value| {
            slot += 1;
            let Some(agent) = self.key.token(value) else {
                return true;
            };
            *bearer_jwt &= slot != 1;
            if hint.is_none() || hint.as_deref() == Some("") {
                hint = Some(agent.to_owned());
            }
            false
        });
        hint
    }
}
