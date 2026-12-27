//! Immutable routing inputs. Mutable cooldowns, affinity and reservations live outside.

use std::sync::Arc;

use crate::plan::{Directory, Readings};
use futures_util::future::BoxFuture;
use moepie_core::{
    catalog::{self, tariff::PriceBook},
    clock::{Clock, SystemClock, TimeZone, Timestamp},
    providers::{GatewayConfig, Provider},
    routes::groups,
};

pub use moepie_core::gateway_settings::GatewaySettings;

pub struct Generation {
    pub settings: Arc<GatewaySettings>,
    pub serial: u64,
    pub providers: Arc<moepie_core::providers::ProviderSet>,
    pub catalog: Arc<catalog::Snapshot>,
    pub groups: Arc<groups::Snapshot>,
    pub prices: Arc<dyn moepie_core::pricing::PriceLookup>,
}

pub trait Live: Send + Sync {
    /// Pin one generation for the request, or one per WebSocket turn.
    fn current(&self) -> Arc<Generation>;
}

pub enum NetworkError {
    Timeout,
    Unreachable,
    Connect,
    Proxy,
    Redirect(u16),
}
pub trait Network: Send + Sync {
    /// Snapshot only, without waiting for a system proxy refresh.
    fn oidc_proxy(&self, _url: &reqwest::Url) -> Result<Option<reqwest::Url>, NetworkError> {
        Ok(None)
    }
    /// Select a proxy without resolving the target locally. Direct OIDC
    /// connections validate and pin their own DNS answers.
    fn oidc_proxy_ready<'a>(
        &'a self,
        url: &'a reqwest::Url,
    ) -> BoxFuture<'a, Result<Option<reqwest::Url>, NetworkError>> {
        Box::pin(async move { self.oidc_proxy(url) })
    }
    /// Upgrade with this generation's HTTP policy. The global proxy also
    /// partitions the listener's idle connections across settings changes.
    fn upgrades(&self) -> Option<(&dyn catalog::Outbound, &str)> {
        None
    }
    fn has_interface(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { true })
    }
    fn reaches<'a>(&'a self, host: &'a str, port: u16) -> BoxFuture<'a, bool> {
        Box::pin(async move { tokio::net::TcpStream::connect((host, port)).await.is_ok() })
    }
    fn send_until<'a>(
        &'a self,
        request: reqwest::Request,
        proxy: Option<&'a str>,
        deadline: tokio::time::Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>>;
    fn send_for<'a>(
        &'a self,
        request: reqwest::Request,
        proxy: Option<&'a str>,
        _tls: moepie_core::providers::ProviderTls<'a>,
        deadline: tokio::time::Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>> {
        self.send_until(request, proxy, deadline)
    }
    fn retire(&self, url: &reqwest::Url, proxy: Option<&str>);
}

/// Pin network policy and directory together, once per HTTP or socket turn.
pub struct Frame {
    pub generation: Arc<Generation>,
    pub directory: Directory,
    pub network: Option<Arc<dyn Network>>,
    pub signatures: Option<Arc<moepie_core::fs_store::Signatures>>,
}
impl Frame {
    pub fn new(generation: Arc<Generation>, network: Option<Arc<dyn Network>>) -> Self {
        Self {
            directory: Directory::new(&generation),
            generation,
            network,
            signatures: None,
        }
    }
    pub fn explicit(config: GatewayConfig) -> Self {
        let settings = Arc::new(GatewaySettings::default());
        let providers = Arc::new(config.providers);
        let now = SystemClock.now();
        let prefs = &settings.preferences;
        let (catalog, metadata) = catalog::Snapshot::build_shared(
            &providers,
            prefs,
            Default::default(),
            &Default::default(),
            now,
        )
        .expect("validated explicit providers");
        let catalog = Arc::new(catalog);
        let prices = Arc::new(PriceBook::new(
            metadata.clone(),
            &providers,
            prefs,
            &catalog,
            TimeZone::system(),
        ));
        let groups = Arc::new(groups::Snapshot::build(
            groups::Inputs {
                providers: providers.clone(),
                catalog: catalog.clone(),
                metadata,
                preferences: Arc::new(prefs.clone()),
                now,
                defaults: settings.group_defaults(),
            },
            Default::default(),
        ));
        let mut frame = Self::new(
            Arc::new(Generation {
                serial: 1,
                providers,
                catalog,
                groups,
                prices,
                settings,
            }),
            None,
        );
        frame.signatures = config.signatures;
        frame
    }
}

/// The account host refreshes near-cap readings here before planning.
pub trait Accounts: Send + Sync {
    fn readings<'a>(
        &'a self,
        generation: &'a Generation,
        now: Timestamp,
    ) -> BoxFuture<'a, Option<Readings>>;
    /// A known sealed checkpoint restricts retries even across compatible logins.
    /// Resolve this once outside the scheduler lock.
    fn checkpoint(&self, _body: &[u8]) -> bool {
        false
    }
    /// Consult precomputed backend evidence here. This callback runs under
    /// the routing locks and must not parse the request or perform I/O.
    fn eligible(&self, _body: &[u8], _candidate: &crate::plan::Candidate) -> bool {
        true
    }
    /// Existing host-supplied HTTP endpoints (including remote gateways).
    fn provider(&self, _candidate: &crate::plan::Candidate) -> Option<Provider> {
        None
    }
    /// Per-login levels for the vendor's model ID, from the host's local snapshot.
    /// None means the account has not published a list for this model.
    fn levels(&self, _candidate: &crate::plan::Candidate, _model: &str) -> Option<Vec<String>> {
        None
    }
    /// Resolve or refresh only the admitted login, never the entire pool.
    fn login<'a>(
        &'a self,
        _candidate: &'a crate::plan::Candidate,
        _now: Timestamp,
    ) -> BoxFuture<'a, Result<crate::codex::host::Login, crate::codex::host::Refresh>> {
        Box::pin(async { Err(crate::codex::host::Refresh::Unavailable) })
    }
    fn limits(&self, _key: &str, _limits: Vec<moepie_core::allowance::Limit>) {}
    fn signed_in(&self) -> &str {
        ""
    }
    fn catalog(
        &self,
        _key: &str,
        _headers: &axum::http::HeaderMap,
        _query: &str,
    ) -> crate::codex::host::Catalog {
        Default::default()
    }
    fn evidence(&self) -> Option<&dyn crate::codex::host::Evidence> {
        None
    }
}
