//! Connection pools for configured upstreams. Never use these for arbitrary
//! download URLs. The same instance serves listing, peer and Vertex requests.
use moepie_core::catalog::{DirectClient, FetchError, Outbound};
use reqwest::{Client, ClientBuilder, Proxy, Url};
use std::{collections::VecDeque, sync::Mutex, time::Duration};

const LIMIT: usize = 32;

/// Keyed by origin and effective proxy. Eviction drops just the cache's handle.
#[derive(Default)]
pub struct Clients {
    global: String,
    pool: Mutex<VecDeque<(Route, DirectClient)>>,
}

#[derive(PartialEq)]
struct Route {
    origin: String,
    proxy: Option<Url>,
}

impl Route {
    fn builder(&self) -> Result<ClientBuilder, FetchError> {
        let mut b = Client::builder()
            .no_proxy()
            .pool_max_idle_per_host(8)
            .pool_idle_timeout(Duration::from_secs(90))
            .connect_timeout(Duration::from_secs(10));
        if let Some(proxy) = &self.proxy {
            b = b.proxy(Proxy::all(proxy.clone()).map_err(|_| FetchError::Invalid)?);
        }
        Ok(b)
    }
}

impl Clients {
    pub fn new(global: &str) -> Self {
        Self {
            global: global.trim().into(),
            ..Self::default()
        }
    }

    fn route(&self, url: &Url, choice: Option<&str>) -> Result<Route, FetchError> {
        if !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(FetchError::Denied);
        }
        let name = url.host_str().unwrap().trim_matches(['[', ']']);
        let local = name == "localhost"
            || name.ends_with(".localhost")
            || name
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.to_canonical().is_loopback());
        let raw = choice
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.global);
        let proxy = if local || matches!(raw, "" | "direct") {
            None
        } else {
            let address = if raw.contains("://") {
                raw.to_owned()
            } else {
                format!("http://{raw}")
            };
            Some(Url::parse(&address).map_err(|_| FetchError::Invalid)?)
        };
        Ok(Route {
            origin: url.origin().ascii_serialization(),
            proxy,
        })
    }

    pub fn get(&self, url: &Url, choice: Option<&str>) -> Result<Client, FetchError> {
        self.shared(url, choice).map(DirectClient::into_client)
    }
}

impl Outbound for Clients {
    fn client(&self, url: &Url, proxy: Option<&str>) -> Result<ClientBuilder, FetchError> {
        self.route(url, proxy)?.builder()
    }

    fn shared(&self, url: &Url, proxy: Option<&str>) -> Result<DirectClient, FetchError> {
        let route = self.route(url, proxy)?;
        let find = |pool: &VecDeque<(Route, DirectClient)>| {
            pool.iter()
                .find(|(key, _)| key == &route)
                .map(|(_, c)| c.clone())
        };
        if let Some(client) = find(&self.pool.lock().unwrap()) {
            return Ok(client);
        }
        let client = DirectClient::build(route.builder()?)?;
        let mut pool = self.pool.lock().unwrap();
        if let Some(other) = find(&pool) {
            return Ok(other);
        }
        if pool.len() == LIMIT {
            pool.pop_front();
        }
        pool.push_back((route, client.clone()));
        Ok(client)
    }
}
