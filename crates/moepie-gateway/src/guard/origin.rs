//! Parse the authority without URL repair, DNS lookups or browser-style
//! numeric host conversions. The wire value is echoed only for listed origins.
use super::{Error, single};
use axum::http::{HeaderMap, HeaderValue, Method, Uri};
use std::net::{IpAddr, Ipv6Addr};

#[derive(PartialEq, Eq)]
struct Host {
    name: String,
    dotted: bool,
    port: Option<u16>,
}
impl Host {
    fn parse(raw: &str) -> Option<Self> {
        let (name, tail) = if let Some(ip) = raw.strip_prefix('[') {
            let (ip, tail) = ip.split_once(']')?;
            (
                IpAddr::V6(ip.parse::<Ipv6Addr>().ok()?)
                    .to_canonical()
                    .to_string(),
                tail,
            )
        } else {
            let (name, tail) = raw.split_at(raw.find(':').unwrap_or(raw.len()));
            let name = name.strip_suffix('.').unwrap_or(name);
            if name.len() > 253 || !name.split('.').all(dns_label) {
                return None;
            }
            (name.to_ascii_lowercase(), tail)
        };
        let port = if tail.is_empty() {
            None
        } else {
            let digits = tail.strip_prefix(':')?;
            if !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some(digits.parse::<u16>().ok()?)
        };
        let dotted = raw.strip_suffix(tail).is_some_and(|v| v.ends_with('.'));
        Some(Self { name, dotted, port })
    }
    fn own(&self, names: &[String]) -> bool {
        let name = self.name.as_str();
        if name.ends_with(".localhost") {
            return false;
        }
        name == "localhost"
            || name.parse::<IpAddr>().is_ok()
            || [
                "host.docker.internal",
                "gateway.docker.internal",
                "host.containers.internal",
                "host.orb.internal",
            ]
            .contains(&name)
            || names
                .iter()
                .any(|n| n.strip_suffix('.').unwrap_or(n).eq_ignore_ascii_case(name))
    }
}
fn dns_label(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

#[derive(PartialEq, Eq)]
pub struct Origin {
    scheme: String,
    host: Host,
}
impl Origin {
    pub fn configured(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let origin = Self::parse(raw.strip_suffix('/').unwrap_or(raw))?;
        let id = &origin.host.name;
        let valid = match origin.scheme.as_str() {
            "http" | "https" => true,
            "chrome-extension" => id.len() == 32 && id.bytes().all(|b| (b'a'..=b'p').contains(&b)),
            "moz-extension" | "safari-web-extension" => {
                id.len() == 36
                    && id.bytes().enumerate().all(|(i, b)| {
                        if matches!(i, 8 | 13 | 18 | 23) {
                            b == b'-'
                        } else {
                            b.is_ascii_hexdigit()
                        }
                    })
            }
            _ => false,
        };
        (valid && (origin.web() || (!origin.host.dotted && origin.host.port.is_none())))
            .then_some(origin)
    }
    fn parse(raw: &str) -> Option<Self> {
        let (scheme, host) = raw.split_once("://")?;
        if !scheme.as_bytes().first()?.is_ascii_alphabetic()
            || !scheme
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
        {
            return None;
        }
        let scheme = scheme.to_ascii_lowercase();
        let parsed = Host::parse(host).or_else(|| {
            // Desktop schemes can use non-DNS authorities such as `.` and
            // `local_ui`. Keep the web parser and configured origins strict.
            if matches!(scheme.as_str(), "http" | "https") {
                return None;
            }
            let (name, port) = match host.split_once(':') {
                Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => {
                    (name, Some(port.parse().ok()?))
                }
                _ => (host, None),
            };
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'~'))
            {
                return None;
            }
            Some(Host {
                name: name.to_ascii_lowercase(),
                dotted: name.ends_with('.'),
                port,
            })
        })?;
        let mut origin = Self {
            scheme,
            host: parsed,
        };
        if origin.web() && origin.host.port == Some(origin.default_port()) {
            origin.host.port = None;
        }
        Some(origin)
    }
    fn web(&self) -> bool {
        matches!(self.scheme.as_str(), "http" | "https")
    }
    fn default_port(&self) -> u16 {
        if self.scheme == "https" { 443 } else { 80 }
    }
    fn allowed(&self, target: &Host, windows: bool) -> Access {
        let name = self.host.name.as_str();
        if !self.web()
            || !self.host.dotted
                && (name == "localhost" || name.parse::<IpAddr>().is_ok_and(|a| a.is_loopback()))
        {
            return Access::Free;
        }
        if name.ends_with(".localhost") {
            return if windows && matches!(name, "tauri.localhost" | "wails.localhost") {
                Access::Free
            } else {
                Access::Key
            };
        }
        let default = self.default_port();
        if name == target.name
            && self.host.dotted == target.dotted
            && self.host.port.unwrap_or(default) == target.port.unwrap_or(default)
        {
            Access::Free
        } else {
            Access::Foreign
        }
    }
}

pub(super) fn browser(h: &HeaderMap) -> bool {
    h.contains_key("origin")
        || h.keys().any(|k| k.as_str().starts_with("sec-fetch-"))
        || h.get("user-agent")
            .is_some_and(|v| v.as_bytes().starts_with(b"Mozilla/"))
}

enum Access {
    Free,
    Foreign,
    Key,
    Listed(HeaderValue),
}
pub(super) struct Check {
    pub rebound: bool,
    access: Access,
}
impl Check {
    pub fn inspect(uri: &Uri, headers: &HeaderMap, policy: &super::Policy) -> Result<Self, Error> {
        let target = single(headers, "host")?
            .and_then(Host::parse)
            .ok_or(Error::Forbidden)?;
        if let Some(authority) = uri.authority()
            && Host::parse(authority.as_str()).as_ref() != Some(&target)
        {
            return Err(Error::Forbidden);
        }
        let access = match single(headers, "origin")? {
            None | Some("file://") => Access::Free,
            Some("null") => Access::Key,
            Some(raw) => {
                let origin = Origin::parse(raw).ok_or(Error::Forbidden)?;
                if policy.origins.contains(&origin) {
                    Access::Listed(headers["origin"].clone())
                } else {
                    origin.allowed(&target, policy.windows)
                }
            }
        };
        Ok(Self {
            // WebSocket clients can omit Origin. Validate the handshake host
            // even when the usual browser headers are absent.
            rebound: (browser(headers) || headers.contains_key("upgrade"))
                && !target.own(&policy.hosts),
            access,
        })
    }
    pub fn cors(self, method: &Method, headers: &HeaderMap, keyed: bool) -> Result<Cors, Error> {
        match self.access {
            Access::Foreign => Err(Error::Forbidden),
            Access::Key if !keyed => Err(Error::Forbidden),
            Access::Listed(origin) => Cors::listed(origin, method, headers, keyed),
            _ => Ok(Cors::default()),
        }
    }
}

#[derive(Default)]
#[doc(hidden)]
pub struct Cors {
    pub headers: HeaderMap,
    pub preflight: bool,
    pub needs_key: bool,
}
impl Cors {
    fn listed(
        origin: HeaderValue,
        method: &Method,
        h: &HeaderMap,
        keyed: bool,
    ) -> Result<Self, Error> {
        let mut headers = HeaderMap::new();
        headers.insert("access-control-allow-origin", origin);
        headers.insert(
            "access-control-expose-headers",
            HeaderValue::from_static("X-Magpie-Session"),
        );
        headers.insert("vary", HeaderValue::from_static("Origin"));
        let preflight = method == Method::OPTIONS
            && single(h, "access-control-request-method")?.is_some_and(|v| !v.is_empty());
        if preflight {
            headers.insert(
                "access-control-allow-methods",
                HeaderValue::from_static("GET, POST, OPTIONS"),
            );
            headers.insert("access-control-max-age", HeaderValue::from_static("600"));
            if single(h, "access-control-request-private-network")? == Some("true") {
                headers.insert(
                    "access-control-allow-private-network",
                    HeaderValue::from_static("true"),
                );
            }
            let asked = single(h, "access-control-request-headers")?
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|s| {
                    !s.is_empty()
                        && s.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                })
                .collect::<Vec<_>>()
                .join(", ");
            if !asked.is_empty() {
                headers.insert(
                    "access-control-allow-headers",
                    HeaderValue::try_from(asked).map_err(|_| Error::Forbidden)?,
                );
            }
        }
        Ok(Self {
            headers,
            preflight,
            needs_key: !keyed && !preflight,
        })
    }
}
