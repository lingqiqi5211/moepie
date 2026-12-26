//! No automatic redirects or environment proxies. Each HTTPS hop is resolved
//! once and pinned to its checked addresses for the lifetime of the request.
use reqwest::{Client, StatusCode, Url, redirect};
use serde_json::Value;
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{net::lookup_host, time::timeout};

const MAX: usize = 1 << 20;
type Reply<'a> = std::pin::Pin<Box<dyn Future<Output = Option<reqwest::Response>> + Send + 'a>>;
type SendRequest = dyn for<'a> Fn(Url, &'a [IpAddr]) -> Reply<'a> + Send + Sync;
pub(super) struct Transport(pub(super) Box<SendRequest>);
impl Default for Transport {
    fn default() -> Self {
        Self(Box::new(|url, own| Box::pin(Self::request(url, own))))
    }
}
pub(super) fn external(ip: IpAddr, own: &[IpAddr]) -> bool {
    let ip = ip.to_canonical();
    if ip.is_loopback()
        || ip.is_multicast()
        || ip.is_unspecified()
        || own.iter().any(|v| v.to_canonical() == ip)
    {
        return false;
    }
    match ip {
        IpAddr::V4(v) => {
            !v.is_private()
                && !v.is_link_local()
                && !v.is_documentation()
                && !matches!(
                    v.octets(),
                    [0 | 240..=255, ..]
                        | [100, 64..=127, ..]
                        | [192, 0, 0, _]
                        | [192, 88, 99, _]
                        | [198, 18..=19, ..]
                )
        }
        IpAddr::V6(v) => {
            matches!(v.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    v.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..]
                )
        }
    }
}
pub(super) fn safe_answers(addresses: &[SocketAddr], own: &[IpAddr]) -> bool {
    // Initial publication may precede interface enumeration. Never assume an
    // address is remote until the listener supplies its network snapshot.
    !own.is_empty() && !addresses.is_empty() && addresses.iter().all(|a| external(a.ip(), own))
}
impl Transport {
    pub(super) async fn get(&self, raw: &str, own: &[IpAddr]) -> Option<Value> {
        timeout(
            Duration::from_secs(10),
            self.document(Url::parse(raw).ok()?, own),
        )
        .await
        .ok()?
    }
    async fn document(&self, mut url: Url, own: &[IpAddr]) -> Option<Value> {
        for _ in 0..10 {
            if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
                return None;
            }
            let mut response = (self.0)(url.clone(), own).await?;
            match response.status() {
                StatusCode::OK => {
                    let mut bytes = Vec::new();
                    while let Some(chunk) = response.chunk().await.ok()? {
                        if chunk.len() > MAX - bytes.len() {
                            return None;
                        }
                        bytes.extend_from_slice(&chunk);
                    }
                    return serde_json::from_slice(&bytes).ok();
                }
                StatusCode::MOVED_PERMANENTLY
                | StatusCode::FOUND
                | StatusCode::SEE_OTHER
                | StatusCode::TEMPORARY_REDIRECT
                | StatusCode::PERMANENT_REDIRECT => {
                    url = url
                        .join(response.headers().get("location")?.to_str().ok()?)
                        .ok()?;
                }
                _ => return None,
            }
        }
        None
    }
    async fn request(url: Url, own: &[IpAddr]) -> Option<reqwest::Response> {
        let builder = Client::builder()
            .redirect(redirect::Policy::none())
            .no_proxy();
        let port = url.port_or_known_default()?;
        let builder = if let Some(domain) = url.domain() {
            let name = domain.trim_end_matches('.');
            if !name.contains('.') || name.ends_with(".localhost") || name.ends_with(".local") {
                return None;
            }
            let addresses: Vec<SocketAddr> = lookup_host((domain, port)).await.ok()?.collect();
            if !safe_answers(&addresses, own) {
                return None;
            }
            builder.resolve_to_addrs(domain, &addresses)
        } else {
            let ip = url.host_str()?.trim_matches(['[', ']']).parse().ok()?;
            if !safe_answers(&[SocketAddr::new(ip, port)], own) {
                return None;
            }
            builder
        };
        builder.build().ok()?.get(url).send().await.ok()
    }
}
