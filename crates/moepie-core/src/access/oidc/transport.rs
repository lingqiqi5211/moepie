//! Re-evaluate each HTTPS hop against the configured issuer. Direct requests
//! pin DNS answers. For proxy requests the proxy resolves the destination.
use reqwest::{Client, StatusCode, Url, redirect};
use serde_json::Value;
use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use tokio::{net::lookup_host, time::timeout};

const MAX: usize = 1 << 20;
type Reply<'a> = std::pin::Pin<Box<dyn Future<Output = Option<reqwest::Response>> + Send + 'a>>;
pub(super) type ProxyLookup<'a> = dyn Fn(&Url) -> Result<Option<Url>, super::Error> + Sync + 'a;
type ProxyReply<'a> =
    std::pin::Pin<Box<dyn Future<Output = Result<Option<Url>, super::Error>> + Send + 'a>>;
pub(super) type AsyncProxyLookup<'a> = dyn Fn(Url) -> ProxyReply<'a> + Sync + 'a;
pub(super) struct Access<'a> {
    pub issuer: Url,
    pub own: &'a [IpAddr],
    pub proxy: &'a AsyncProxyLookup<'a>,
}
impl Access<'_> {
    fn configured(&self, url: &Url) -> bool {
        url.origin() == self.issuer.origin()
    }
    pub(super) fn permits(&self, url: &Url, addresses: &[SocketAddr]) -> bool {
        !addresses.is_empty() && (self.configured(url) || safe_answers(addresses, self.own))
    }
}
type SendRequest = dyn for<'a, 'b> Fn(Url, &'a Access<'b>, Option<Url>) -> Reply<'a> + Send + Sync;
pub(super) struct Transport(pub(super) Box<SendRequest>);
impl Default for Transport {
    fn default() -> Self {
        Self(Box::new(|url, access, proxy| {
            Box::pin(Self::request(url, access, proxy))
        }))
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
                    [0 | 240..=255, ..] | [100, 64..=127, ..] | [192, 0, 0, _] | [192, 88, 99, _]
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
    pub(super) async fn get(&self, raw: &str, access: &Access<'_>) -> Option<Value> {
        timeout(
            Duration::from_secs(10),
            self.document(Url::parse(raw).ok()?, access),
        )
        .await
        .ok()?
    }
    async fn document(&self, mut url: Url, access: &Access<'_>) -> Option<Value> {
        for _ in 0..10 {
            if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
                return None;
            }
            url.set_fragment(None);
            let proxy = Self::proxy(&url, access).await?;
            let mut response = (self.0)(url.clone(), access, proxy).await?;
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
    async fn proxy(url: &Url, access: &Access<'_>) -> Option<Option<Url>> {
        let port = url.port_or_known_default()?;
        // A proxy can resolve names, but must never receive a disallowed literal or local name.
        if let Some(domain) = url.domain() {
            let name = domain.trim_end_matches('.');
            if !access.configured(url)
                && (!name.contains('.') || name.ends_with(".localhost") || name.ends_with(".local"))
            {
                return None;
            }
        } else {
            let ip = url.host_str()?.trim_matches(['[', ']']).parse().ok()?;
            if !access.permits(url, &[SocketAddr::new(ip, port)]) {
                return None;
            }
        }
        (access.proxy)(url.clone()).await.ok()
    }
    async fn request(
        url: Url,
        access: &Access<'_>,
        proxy: Option<Url>,
    ) -> Option<reqwest::Response> {
        let builder = Client::builder()
            .redirect(redirect::Policy::none())
            .no_proxy();
        let port = url.port_or_known_default()?;
        let builder = if let Some(proxy) = proxy {
            builder.proxy(reqwest::Proxy::all(proxy).ok()?)
        } else if let Some(domain) = url.domain() {
            let addresses: Vec<SocketAddr> = lookup_host((domain, port)).await.ok()?.collect();
            if !access.permits(&url, &addresses) {
                return None;
            }
            builder.resolve_to_addrs(domain, &addresses)
        } else {
            builder
        };
        builder.build().ok()?.get(url).send().await.ok()
    }
}
