//! Connection pools for configured upstreams. Never use these for arbitrary
//! download URLs. The same instance serves listing, peer and Vertex requests.
use moepie_core::catalog::{ClientFuture, DirectClient, FetchError, Outbound};
use moepie_core::providers::ProviderTls;
use moepie_protocol::vendor;
use reqwest::{Client, ClientBuilder, Method, Proxy, Request, Response, Url, header};
use std::collections::HashMap;
use std::{
    collections::VecDeque,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::{Instant, timeout};

#[path = "outbound_plugins.rs"]
mod plugins;
#[path = "system_proxy.rs"]
mod system_proxy;

#[cfg(test)]
#[path = "../../../tests/unit-rust/tests/live_outbound/policy.rs"]
mod tests;

/// Host inputs are captured together. A system proxy supplied by the host
/// comes after explicit settings and the standard environment variables.
#[derive(Default)]
pub struct Proxies {
    pub http: String,
    pub https: String,
    pub all: String,
    pub no_proxy: String,
    pub system: String,
    pub bypass: Vec<String>,
}
impl Proxies {
    pub fn from_environment() -> Self {
        fn read(name: &str) -> String {
            [name.into(), name.to_ascii_lowercase()]
                .into_iter()
                .filter_map(|s| std::env::var(s).ok())
                .map(|s| s.trim().to_owned())
                .find(|s| !s.is_empty())
                .unwrap_or_default()
        }
        Self {
            http: read("HTTP_PROXY"),
            https: read("HTTPS_PROXY"),
            all: read("ALL_PROXY"),
            no_proxy: read("NO_PROXY"),
            ..Default::default()
        }
    }
    fn environment(&self, url: &Url, name: &str) -> Option<&str> {
        let env = if url.scheme() == "https" {
            &self.https
        } else {
            &self.http
        };
        let skip = |all| {
            self.no_proxy
                .split(',')
                .any(|s| excluded(name, url.port_or_known_default(), s, all))
        };
        if !env.is_empty() && !skip(false) {
            return Some(env);
        }
        if !self.all.is_empty() && !skip(true) {
            return Some(&self.all);
        }
        None
    }
}
fn excluded(name: &str, port: Option<u16>, raw: &str, all: bool) -> bool {
    let entry = raw.trim().to_lowercase();
    if entry == "*" {
        return true;
    }
    let mut host = entry.as_str();
    if let Some((ip, bits)) = host.split_once('/')
        && !all
    {
        return network(name, ip, bits);
    }
    if let Some((h, p)) = host.rsplit_once(':')
        && (!h.contains(':') || h.ends_with(']'))
        && let Ok(n) = p.parse::<u16>()
    {
        if !all && port != Some(n) {
            return false;
        }
        host = h;
    }
    let name = name.trim_end_matches('.');
    let host = host.trim_matches(['[', ']']).trim_start_matches('*');
    let domain = host.trim_start_matches('.');
    !domain.is_empty()
        && ((name == domain && (all || !host.starts_with('.')))
            || name
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.')))
}
fn network(name: &str, ip: &str, bits: &str) -> bool {
    let Ok(n) = bits.parse::<u32>() else {
        return false;
    };
    match (name.parse::<IpAddr>(), ip.parse::<IpAddr>()) {
        (Ok(IpAddr::V4(a)), Ok(IpAddr::V4(b))) => {
            n <= 32 && (u32::from(a) ^ u32::from(b)).leading_zeros() >= n
        }
        (Ok(IpAddr::V6(a)), Ok(IpAddr::V6(b))) => {
            n <= 128 && (u128::from(a) ^ u128::from(b)).leading_zeros() >= n
        }
        _ => false,
    }
}
fn lan(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v) => {
            v.is_loopback()
                || v.is_private()
                || v.is_link_local()
                || matches!(v.octets(), [100, 64..=127, _, _])
        }
        IpAddr::V6(v) => v.is_loopback() || v.is_unique_local() || v.is_unicast_link_local(),
    }
}

// Budget two health policies each for 64 active origin/proxy pairs.
const LIMIT: usize = 128;

/// Keyed by origin, effective proxy, certificate checks and HTTP/2 health. Eviction
/// drops just the cache's handle.
#[derive(Default)]
pub struct Clients {
    fixed_endpoints: bool,
    global: String,
    proxies: Proxies,
    system: Option<system_proxy::Monitor>,
    pool: Mutex<VecDeque<(Route, Arc<DirectClient>)>>,
    // Host only, no credentials. Entries expire after a minute. At 256
    // distinct names the next insertion starts a fresh cache.
    local: Mutex<HashMap<String, (Instant, bool)>>,
}

#[derive(PartialEq)]
struct Route {
    origin: String,
    proxy: Option<Url>,
    health: Health,
    unchecked: bool,
}

#[derive(PartialEq)]
enum Health {
    Http1,
    Normal,
    Upload,
}

impl Route {
    fn for_body(mut self, request: &Request) -> Self {
        // A PING queued behind a slow upload can time out on a healthy link.
        // reqwest cannot detect write progress or safely replay a lost POST.
        if self.health == Health::Normal
            && request.body().is_some_and(|body| {
                let length = body.as_bytes().map(<[u8]>::len).or_else(|| {
                    request
                        .headers()
                        .get(header::CONTENT_LENGTH)?
                        .to_str()
                        .ok()?
                        .parse()
                        .ok()
                });
                // 512 KiB at 2 KiB/s takes 256 s, below the 300 s ping interval.
                length.is_none_or(|n| n >= 512 * 1024)
            })
        {
            self.health = Health::Upload;
        }
        self
    }

    fn with_tls(mut self, url: &Url, tls: ProviderTls<'_>) -> Self {
        self.unchecked = tls.skips_verification(url);
        self
    }

    fn builder(&self) -> Result<ClientBuilder, FetchError> {
        // reqwest shares the TLS config with HTTPS proxies. The exemption
        // belongs exclusively to the upstream endpoint.
        if self.unchecked && self.proxy.as_ref().is_some_and(|p| p.scheme() == "https") {
            return Err(FetchError::Denied);
        }
        let mut b = Client::builder()
            .danger_accept_invalid_certs(self.unchecked)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(8)
            .tcp_keepalive(Duration::from_secs(15))
            .tcp_keepalive_interval(Duration::from_secs(2))
            .tcp_keepalive_retries(3)
            .pool_idle_timeout(Duration::from_secs(90))
            .connect_timeout(Duration::from_secs(10));
        // reqwest has one fixed ping interval. Use Go's repeat interval to
        // avoid too_many_pings on long, healthy gRPC responses.
        b = match self.health {
            Health::Http1 => b.http1_only(),
            Health::Normal => b
                .http2_keep_alive_interval(Duration::from_secs(300))
                .http2_keep_alive_timeout(Duration::from_secs(10))
                .http2_keep_alive_while_idle(false),
            Health::Upload => b,
        };
        if let Some(proxy) = &self.proxy {
            b = b.proxy(Proxy::all(proxy.clone()).map_err(|_| FetchError::Invalid)?);
        }
        Ok(b)
    }
}

impl Clients {
    /// The explicit CLI configuration permits only the supplied URLs, with no proxies.
    pub(crate) fn fixed_endpoints() -> Self {
        Self {
            fixed_endpoints: true,
            ..Self::default()
        }
    }
    pub(super) fn global_proxy(&self) -> &str {
        &self.global
    }
    pub fn new(global: &str) -> Self {
        let mut clients = Self::with_proxies(global, Proxies::from_environment());
        if clients.global.is_empty() {
            clients.system = system_proxy::Monitor::automatic();
        }
        clients
    }
    pub fn with_proxies(global: &str, proxies: Proxies) -> Self {
        Self {
            global: global.trim().into(),
            proxies,
            ..Self::default()
        }
    }
    /// After a region refusal, retire idle handles. Requests holding clones can finish.
    pub fn retire(&self, url: &Url, choice: Option<&str>) -> Result<(), FetchError> {
        let route = self.route(url, choice)?;
        self.pool.lock().unwrap().retain(|(key, _)| {
            key.origin != route.origin || (key.proxy.is_some() && key.proxy != route.proxy)
        });
        Ok(())
    }
    fn route(&self, url: &Url, choice: Option<&str>) -> Result<Route, FetchError> {
        let selection = self.selection(url, choice, &[])?;
        Self::route_for(url, self.selected(selection)?)
    }
    fn route_for(url: &Url, proxy: Option<Url>) -> Result<Route, FetchError> {
        Ok(Route {
            origin: url.origin().ascii_serialization(),
            proxy: proxy.map(checked_proxy).transpose()?,
            unchecked: false,
            health: if url.domain().is_some_and(vendor::chatgpt) && url.port().is_none() {
                Health::Http1
            } else {
                Health::Normal
            },
        })
    }
    async fn resolved(&self, url: &Url, choice: Option<&str>) -> Result<Route, FetchError> {
        self.resolve_with(
            url,
            choice,
            tokio::net::lookup_host((url.domain().unwrap_or_default(), 0)),
        )
        .await
    }
    async fn resolve_with<I>(
        &self,
        url: &Url,
        choice: Option<&str>,
        lookup: impl Future<Output = std::io::Result<I>>,
    ) -> Result<Route, FetchError>
    where
        I: Iterator<Item = std::net::SocketAddr>,
    {
        let mut proxy = self.pending_proxy(url, choice).await?;
        if choice.is_none_or(|s| s.trim().is_empty())
            && proxy
                .as_ref()
                .is_some_and(|p| !matches!(p.scheme(), "socks5" | "socks5h"))
            && let Some(name) = url.domain()
            && self.on_lan(name, lookup).await
        {
            proxy = None;
        }
        Self::route_for(url, proxy)
    }
    // Parse before LAN bypass. Check the scheme and host only if used.
    async fn pending_proxy(
        &self,
        url: &Url,
        choice: Option<&str>,
    ) -> Result<Option<Url>, FetchError> {
        let selection = self.selection(url, choice, &[])?;
        if let (Some(system), Selection::System(_)) = (&self.system, &selection) {
            system.ready().await;
        }
        self.selected(selection)
    }
    /// OIDC owns destination DNS and validates its answers before dialing.
    pub(super) async fn issuer_proxy(&self, url: &Url) -> Result<Option<Url>, FetchError> {
        self.child_proxy(url, None).await
    }

    pub(super) async fn child_proxy(
        &self,
        url: &Url,
        choice: Option<&str>,
    ) -> Result<Option<Url>, FetchError> {
        self.pending_proxy(url, choice)
            .await?
            .map(checked_proxy)
            .transpose()
    }
    /// For callers that need to supply their own TLS trust roots. Ordinary
    /// requests should use send to reuse connections and apply redirect rules.
    pub async fn builder_for(
        &self,
        request: &Request,
        choice: Option<&str>,
    ) -> Result<ClientBuilder, FetchError> {
        self.resolved(request.url(), choice)
            .await?
            .for_body(request)
            .builder()
    }
    /// Snapshot only. A stale system cache schedules a background refresh.
    /// For trusted dispatch only. A proxy URL may contain credentials.
    pub fn proxy(
        &self,
        url: &Url,
        choice: Option<&str>,
        resolved: &[IpAddr],
    ) -> Result<Option<Url>, FetchError> {
        self.selected(self.selection(url, choice, resolved)?)?
            .map(checked_proxy)
            .transpose()
    }
    fn selected(&self, selection: Selection<'_>) -> Result<Option<Url>, FetchError> {
        match selection {
            Selection::Fixed(proxy) => Ok(proxy),
            Selection::System(name) => {
                if let Some(system) = &self.system {
                    return system.current(name);
                }
                if self.proxies.system.is_empty()
                    || system_proxy::bypassed(name, &self.proxies.bypass)
                {
                    return Ok(None);
                }
                proxy_url(&self.proxies.system).map(Some)
            }
        }
    }

    fn selection<'a>(
        &self,
        url: &'a Url,
        choice: Option<&str>,
        resolved: &[IpAddr],
    ) -> Result<Selection<'a>, FetchError> {
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(FetchError::Denied);
        }
        let name = url.host_str().unwrap().trim_matches(['[', ']']);
        let ip = name.parse::<IpAddr>().ok();
        let hostname = name.trim_end_matches('.');
        if hostname == "localhost"
            || hostname.ends_with(".localhost")
            || ip.is_some_and(|v| v.to_canonical().is_loopback())
        {
            return Ok(Selection::Fixed(None));
        }
        let own = choice.map(str::trim).filter(|s| !s.is_empty());
        let bypass = own.is_none()
            && (hostname.ends_with(".local")
                || ip.is_some_and(lan)
                || (!resolved.is_empty() && resolved.iter().copied().all(lan)));
        let raw = if let Some(own) = own {
            own
        } else if !self.global.is_empty() {
            &self.global
        } else if bypass {
            return Ok(Selection::Fixed(None));
        } else if let Some(env) = self.proxies.environment(url, name) {
            env
        } else {
            return Ok(Selection::System(name));
        };
        if raw == "direct" {
            return Ok(Selection::Fixed(None));
        }
        // A malformed global URL blocks even LAN traffic. Only check whether
        // the proxy is usable when the request will actually go through it.
        let proxy = proxy_url(raw)?;
        if bypass {
            return Ok(Selection::Fixed(None));
        }
        Ok(Selection::Fixed(Some(proxy)))
    }
}

enum Selection<'a> {
    Fixed(Option<Url>),
    System(&'a str),
}

fn parse_proxy(raw: &str) -> Result<Url, FetchError> {
    checked_proxy(proxy_url(raw)?)
}

fn proxy_url(raw: &str) -> Result<Url, FetchError> {
    // URL parsing strips embedded tabs and newlines. An invalid saved
    // proxy must fail instead of sending credentials to a different host.
    if raw.chars().any(char::is_control) {
        return Err(FetchError::Invalid);
    }
    let address = if raw.contains("://") {
        raw.to_owned()
    } else {
        format!("http://{raw}")
    };
    Url::parse(&address).map_err(|_| FetchError::Invalid)
}

fn checked_proxy(mut proxy: Url) -> Result<Url, FetchError> {
    // Go treats both spellings as proxy-side DNS. reqwest resolves the
    // shorter spelling locally, even if the vendor is only visible abroad.
    if proxy.scheme() == "socks5" {
        proxy
            .set_scheme("socks5h")
            .map_err(|_| FetchError::Invalid)?;
    }
    if proxy.host().is_none() || !matches!(proxy.scheme(), "http" | "https" | "socks5" | "socks5h")
    {
        return Err(FetchError::Invalid);
    }
    Ok(proxy)
}

impl Clients {
    /// Use for outbound calls which can inherit the system or global proxy.
    pub async fn for_target(&self, url: &Url, choice: Option<&str>) -> Result<Client, FetchError> {
        self.for_request(url, choice)
            .await
            .map(DirectClient::into_client)
    }
    async fn on_lan<I>(&self, name: &str, lookup: impl Future<Output = std::io::Result<I>>) -> bool
    where
        I: Iterator<Item = std::net::SocketAddr>,
    {
        if let Some((at, local)) = self.local.lock().unwrap().get(name).copied()
            && at.elapsed() < Duration::from_secs(60)
        {
            return local;
        }
        let local = match timeout(Duration::from_millis(400), lookup).await {
            Ok(Ok(mut ips)) => ips
                .next()
                .is_some_and(|first| lan(first.ip()) && ips.all(|a| lan(a.ip()))),
            _ => false,
        };
        let mut cache = self.local.lock().unwrap();
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(name.to_owned(), (Instant::now(), local));
        local
    }
    /// Snapshot only. Use for_target for a fresh inherited system setting.
    pub fn get(&self, url: &Url, choice: Option<&str>) -> Result<Client, FetchError> {
        self.shared(url, choice).map(DirectClient::into_client)
    }
}

/// Failures deliberately carry no request, proxy, Location or response body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    Policy,
    Network,
    Connect,
    Proxy,
    Timeout,
    Redirect(u16),
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Policy => f.write_str("upstream destination or proxy rejected"),
            Self::Network | Self::Connect | Self::Proxy => {
                f.write_str("upstream connection failed")
            }
            Self::Timeout => f.write_str("upstream request timed out"),
            Self::Redirect(code) => write!(f, "upstream redirect rejected (HTTP {code})"),
        }
    }
}
impl std::error::Error for SendError {}

/// Keep the method and headers for a possible bodyless redirect even when the
/// original upload is a stream and cannot be replayed for 307 or 308.
fn redirect_template(request: &Request) -> Request {
    let mut next = Request::new(request.method().clone(), request.url().clone());
    *next.headers_mut() = request.headers().clone();
    *next.version_mut() = request.version();
    next
}

fn follow(response: &Response, mut next: Request, hops: usize) -> Result<Request, SendError> {
    let code = response.status().as_u16();
    let denied = SendError::Redirect(code);
    if hops >= 9 || !matches!(code, 301 | 302 | 303 | 307 | 308) {
        return Err(denied);
    }
    let location = response
        .headers()
        .get(header::LOCATION)
        .and_then(|h| h.to_str().ok())
        .filter(|s| !s.is_empty())
        .ok_or(denied)?;
    let mut url = next.url().join(location).map_err(|_| denied)?;
    if url.origin() != next.url().origin() || !url.username().is_empty() || url.password().is_some()
    {
        return Err(denied);
    }
    url.set_fragment(None);
    *next.url_mut() = url;
    if matches!(code, 301..=303) {
        if next.method() != Method::HEAD {
            *next.method_mut() = Method::GET;
        }
        *next.body_mut() = None;
        for h in [
            header::CONTENT_ENCODING,
            header::CONTENT_LANGUAGE,
            header::CONTENT_LOCATION,
            header::CONTENT_TYPE,
            header::CONTENT_LENGTH,
            header::TRANSFER_ENCODING,
        ] {
            next.headers_mut().remove(h);
        }
    }
    Ok(next)
}

impl Clients {
    /// Ordinary vendor traffic only. Peer, catalog and token requests use the
    /// non-following client directly. No cross-origin redirect can reach it.
    pub async fn send(
        &self,
        request: Request,
        choice: Option<&str>,
    ) -> Result<Response, SendError> {
        self.send_inner(request, (choice, ProviderTls::default()), None, false)
            .await
    }

    /// 5d-5 supplies one absolute deadline across DNS and same-origin hops.
    /// No deadline is imposed on the response stream. A failure before headers
    /// evicts only this handle, even if another attempt already replaced it.
    pub async fn send_until(
        &self,
        request: Request,
        choice: Option<&str>,
        deadline: Instant,
    ) -> Result<Response, SendError> {
        self.send_inner(
            request,
            (choice, ProviderTls::default()),
            Some(deadline),
            false,
        )
        .await
    }
    pub(super) async fn send_inner(
        &self,
        mut request: Request,
        (choice, tls): (Option<&str>, ProviderTls<'_>),
        deadline: Option<Instant>,
        fixed: bool,
    ) -> Result<Response, SendError> {
        let started = Instant::now();
        // The gateway strips inbound trails and sets one only on a checked
        // peer request. Return the original response just like send_remote.
        let peer = deadline.is_some() && request.headers().contains_key("x-moepie-trail");
        let budget = request.timeout().copied();
        let can_replay = request.body().is_none_or(|body| body.as_bytes().is_some());
        let mut hops = 0;
        loop {
            let route = before_headers(deadline, self.resolved(request.url(), choice))
                .await?
                .map_err(|_| SendError::Policy)?;
            let proxied = route.proxy.is_some();
            let handle = self
                .cached(route.with_tls(request.url(), tls).for_body(&request))
                .map_err(|_| SendError::Policy)?;
            let client = handle.as_ref().clone().into_client();
            if let Some(limit) = budget {
                *request.timeout_mut() = Some(
                    limit
                        .checked_sub(started.elapsed())
                        .ok_or(SendError::Timeout)?,
                );
            }
            let next = request
                .try_clone()
                .unwrap_or_else(|| redirect_template(&request));
            let response = match before_headers(deadline, client.execute(request)).await {
                Ok(Ok(response)) => response,
                failure => {
                    self.pool
                        .lock()
                        .unwrap()
                        .retain(|(_, current)| !Arc::ptr_eq(current, &handle));
                    return Err(match failure {
                        // A connector timeout also reports is_timeout(). Only
                        // the routed path attributes failures to a proxy.
                        Ok(Err(err)) if deadline.is_some() && err.is_connect() => {
                            if proxied {
                                SendError::Proxy
                            } else {
                                SendError::Connect
                            }
                        }
                        Ok(Err(err)) if !err.is_timeout() => SendError::Network,
                        _ => SendError::Timeout,
                    });
                }
            };
            let code = response.status().as_u16();
            if fixed && response.status().is_redirection() {
                return Err(SendError::Redirect(code));
            }
            if peer || !matches!(code, 301 | 302 | 303 | 307 | 308) {
                return Ok(response);
            }
            if self.fixed_endpoints || (!can_replay && matches!(code, 307 | 308)) {
                return Err(SendError::Redirect(code));
            }
            request = follow(&response, next, hops)?;
            hops += 1;
        }
    }
}

async fn before_headers<T>(
    deadline: Option<Instant>,
    op: impl Future<Output = T>,
) -> Result<T, SendError> {
    let Some(at) = deadline else {
        return Ok(op.await);
    };
    if Instant::now() >= at {
        return Err(SendError::Timeout);
    }
    tokio::time::timeout_at(at, op)
        .await
        .map_err(|_| SendError::Timeout)
}

impl Outbound for Clients {
    fn execute_for<'a>(
        &'a self,
        request: Request,
        proxy: Option<&'a str>,
        tls: ProviderTls<'a>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<Response, FetchError>> + Send + 'a>> {
        Box::pin(async move {
            let url = request.url();
            let route = self.resolved(url, proxy).await?.with_tls(url, tls);
            self.cached(route)?
                .as_ref()
                .clone()
                .into_client()
                .execute(request)
                .await
                .map_err(|_| FetchError::Network)
        })
    }

    fn client(&self, url: &Url, proxy: Option<&str>) -> Result<ClientBuilder, FetchError> {
        self.route(url, proxy)?.builder()
    }

    fn for_upgrade<'a>(&'a self, url: &'a Url, choice: Option<&'a str>) -> ClientFuture<'a> {
        Box::pin(async move {
            let mut route = self.resolved(url, choice).await?;
            route.health = Health::Http1;
            Ok(self.cached(route)?.as_ref().clone())
        })
    }

    fn for_request<'a>(&'a self, url: &'a Url, choice: Option<&'a str>) -> ClientFuture<'a> {
        Box::pin(async move {
            Ok(self
                .cached(self.resolved(url, choice).await?)?
                .as_ref()
                .clone())
        })
    }
    fn shared(&self, url: &Url, proxy: Option<&str>) -> Result<DirectClient, FetchError> {
        Ok(self.cached(self.route(url, proxy)?)?.as_ref().clone())
    }
}

impl Clients {
    fn cached(&self, route: Route) -> Result<Arc<DirectClient>, FetchError> {
        self.cached_with(route, |route| DirectClient::build(route.builder()?))
    }

    fn cached_with(
        &self,
        route: Route,
        build: impl FnOnce(&Route) -> Result<DirectClient, FetchError>,
    ) -> Result<Arc<DirectClient>, FetchError> {
        let find = |pool: &mut VecDeque<(Route, Arc<DirectClient>)>| {
            let index = pool.iter().rposition(|(key, _)| key == &route)?;
            let entry = pool.remove(index)?;
            let client = entry.1.clone();
            pool.push_back(entry);
            Some(client)
        };
        if let Some(client) = find(&mut self.pool.lock().unwrap()) {
            return Ok(client);
        }
        // Build outside the lock and reuse a concurrent winner on re-entry.
        let client = Arc::new(build(&route)?);
        let mut pool = self.pool.lock().unwrap();
        if let Some(other) = find(&mut pool) {
            return Ok(other);
        }
        if pool.len() == LIMIT {
            pool.pop_front();
        }
        pool.push_back((route, client.clone()));
        Ok(client)
    }
}
