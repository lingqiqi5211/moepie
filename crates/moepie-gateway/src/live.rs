//! Immutable routing inputs. Mutable cooldowns, affinity and reservations live outside.

use std::{collections::HashSet, sync::Arc};

use crate::plan::{Account, Cap, Directory, Readings};
use futures_util::future::BoxFuture;
use moepie_core::accounts::{Account as Subscription, Mode, Snapshot, Store, claude};
use moepie_core::{
    access::Identity,
    catalog::{self, tariff::PriceBook},
    clock::{Clock, SystemClock, TimeZone, Timestamp},
    providers::{GatewayConfig, Provider, ProviderSettings},
    routes::groups,
};

pub use moepie_core::gateway_settings::GatewaySettings;

pub struct Generation {
    pub settings: Arc<GatewaySettings>,
    pub serial: u64,
    /// Pre-plugin providers also key the local account snapshot. Only a
    /// plugin-only publication can share this Arc with a previous generation.
    pub local_inputs: Arc<moepie_core::providers::ProviderSet>,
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
    /// Credentials whose authorization is bound to one exact URL cannot follow a redirect.
    fn send_fixed<'a>(
        &'a self,
        _request: reqwest::Request,
        _proxy: Option<&'a str>,
        _deadline: tokio::time::Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>> {
        Box::pin(async { Err(NetworkError::Unreachable) })
    }
    fn retire(&self, url: &reqwest::Url, proxy: Option<&str>);
}

/// Pin network policy and directory together, once per HTTP or socket turn.
pub struct Frame {
    pub generation: Arc<Generation>,
    pub directory: Directory,
    pub network: Option<Arc<dyn Network>>,
    pub plugins: Option<Arc<moepie_core::plugins::projection::Projection>>,
    #[doc(hidden)]
    pub claude_proxy: Option<Arc<dyn crate::claude_bridge::Proxy>>,
    pub subscriptions: Option<Arc<Subscriptions>>,
    pub signatures: Option<Arc<moepie_core::fs_store::Signatures>>,
}
impl Frame {
    /// Discovery needs the pinned directory and plugin seats, without any
    /// optional quota observations. Billing belongs only to planning.
    pub(crate) async fn account_readings(
        &self,
        source: Option<&dyn Accounts>,
        now: Timestamp,
    ) -> Option<Readings> {
        self.route_readings(source, now, ReadingScope::Directory)
            .await
    }

    pub(crate) async fn route_readings(
        &self,
        source: Option<&dyn Accounts>,
        now: Timestamp,
        scope: ReadingScope<'_>,
    ) -> Option<Readings> {
        let mut readings = if let Some(source) = source {
            let pending = source.route_readings(self, now, scope);
            tokio::time::timeout(std::time::Duration::from_secs(5), pending)
                .await
                .ok()??
        } else {
            self.subscription_readings(now)?
        };
        readings.plugin_max_accounts.clear();
        if let Some(directory) = &self.plugins {
            let mut plugin = self.plugin_readings();
            for id in directory.providers() {
                if let Some(max) = directory.max_accounts(id) {
                    readings.plugin_max_accounts.insert(id.to_owned(), max);
                }
                let unavailable = Arc::make_mut(&mut readings.unavailable_accounts);
                if plugin.unavailable_accounts.contains(id) {
                    unavailable.insert(id.to_owned());
                } else {
                    unavailable.remove(id);
                }
                // A plugin owns its complete pool, including an empty one. An
                // unrelated account source can never add a seat to that pool.
                readings.accounts.insert(
                    id.to_owned(),
                    plugin.accounts.remove(id).unwrap_or_default(),
                );
            }
            readings.caps.extend(plugin.caps);
        }
        Some(readings)
    }

    /// Read the pinned subscriptions before the host supplements them with quotas.
    pub fn subscription_readings(&self, now: Timestamp) -> Option<Readings> {
        match &self.subscriptions {
            Some(s) => s.read(&self.generation, now),
            None => Some(Readings::default()),
        }
    }

    /// Project only the seats published in this frame, without querying a host.
    pub(crate) fn plugin_readings(&self) -> Readings {
        let Some(directory) = &self.plugins else {
            return Readings::default();
        };
        let snapshot = directory.accounts();
        let mut readings = snapshot
            .map(|s| Subscriptions::project(s, &self.generation))
            .unwrap_or_default();
        readings.unavailable_accounts = Arc::new(
            directory
                .providers()
                .filter(|id| snapshot.is_none_or(|s| s.unavailable.contains(*id)))
                .map(str::to_owned)
                .collect(),
        );
        readings
    }
    pub fn new(generation: Arc<Generation>, network: Option<Arc<dyn Network>>) -> Self {
        Self {
            directory: Directory::new(&generation),
            generation,
            network,
            plugins: None,
            claude_proxy: None,
            subscriptions: None,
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
                local_inputs: providers.clone(),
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

pub(crate) fn claude_switch_only(provider: &ProviderSettings) -> bool {
    provider
        .accounts
        .get("switchOnly")
        .is_some_and(|v| v.get().trim() == "true")
}

/// One projection per pinned provider generation. Host readings (quota, busy
/// state and budgets) stay request-local, outside the account lock.
pub struct Subscriptions {
    store: Arc<dyn Store>,
    claude: Option<claude::Usage>,
    cached: std::sync::Mutex<Option<(Arc<Snapshot>, Readings)>>,
}

impl Subscriptions {
    pub fn new(store: Arc<dyn Store>) -> Self {
        Self {
            store,
            claude: None,
            cached: Default::default(),
        }
    }

    pub fn with_claude(mut self, usage: Option<claude::Usage>) -> Self {
        self.claude = usage;
        self
    }

    pub fn snapshot(
        &self,
        generation: &Generation,
        now: Timestamp,
    ) -> Result<Arc<Snapshot>, moepie_core::accounts::Error> {
        self.store.snapshot(&generation.local_inputs, now)
    }

    pub fn read(&self, generation: &Generation, now: Timestamp) -> Option<Readings> {
        Some(self.pinned(generation, now).0)
    }

    /// Start all supplementary observations from the same account snapshot.
    pub fn pinned(
        &self,
        generation: &Generation,
        now: Timestamp,
    ) -> (Readings, Option<Arc<Snapshot>>) {
        let Ok(snapshot) = self.snapshot(generation, now) else {
            let mut readings = Readings::default();
            for p in &generation.providers.providers {
                if p.account_only {
                    Arc::make_mut(&mut readings.unavailable_accounts).insert(p.id.clone());
                    readings.accounts.insert(p.id.clone(), Vec::new());
                }
            }
            return (readings, None);
        };
        let readings = self.read_snapshot(generation, snapshot.clone(), now);
        (readings, Some(snapshot))
    }

    pub fn read_snapshot(
        &self,
        generation: &Generation,
        snapshot: Arc<Snapshot>,
        now: Timestamp,
    ) -> Readings {
        let mut readings = self.pool(generation, &snapshot);
        // Replies can change usage without publishing another login snapshot.
        // Read samples after releasing the projection lock.
        if let Some(usage) = &self.claude {
            for (key, sample) in usage.readings(&snapshot) {
                let route = format!("{}@{}", key.provider, key.id.to_lowercase());
                readings.allowances.insert(route, sample.allowance(now));
            }
        }
        readings
    }

    fn pool(&self, generation: &Generation, snapshot: &Arc<Snapshot>) -> Readings {
        let mut cached = self
            .cached
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cached
            .as_ref()
            .is_none_or(|(old, _)| !Arc::ptr_eq(old, snapshot))
        {
            let rows = Self::project(snapshot, generation);
            *cached = Some((snapshot.clone(), rows));
        }
        let (snapshot, rows) = cached.as_ref().expect("snapshot projected above");
        Readings {
            accounts: rows.accounts.clone(),
            unavailable_accounts: snapshot.unavailable.clone(),
            caps: rows.caps.clone(),
            ..Default::default()
        }
    }

    /// Keep a signed-in channel in automatic groups while excluding it from
    /// model lookup when every participating login is reserved for its agent.
    pub fn kept_to_agent(p: &ProviderSettings, rows: &[Subscription]) -> bool {
        !rows.is_empty()
            && rows.iter().all(|row| {
                let l = &row.login;
                Self::effective_mode(p, row) == Mode::Switch
                    || (p.id == "antigravity" && l.agent == p.id && (!l.on || l.paused))
            })
    }

    /// The gateway and account listing use the same pinned provider and login.
    /// Codex switchOnly affects config writes. Claude follows the channel flag
    /// alone. Only Antigravity has per-login modes.
    pub fn effective_mode(p: &ProviderSettings, row: &Subscription) -> Mode {
        match (p.id.as_str(), row.login.agent.as_str()) {
            ("claude", "claude") if claude_switch_only(p) => Mode::Switch,
            ("antigravity", "antigravity") => row.mode,
            _ => Mode::Proxy,
        }
    }

    /// Eligibility before time, quota, model and access checks.
    pub fn enabled(p: &ProviderSettings, row: &Subscription) -> bool {
        row.login.enabled() && Self::effective_mode(p, row) != Mode::Switch
    }

    pub fn project(snapshot: &Snapshot, generation: &Generation) -> Readings {
        let mut out = Readings::default();
        for (provider, rows) in &snapshot.accounts {
            let pool = out.accounts.entry(provider.clone()).or_default();
            let channel = generation.providers.get(provider);
            for row in rows {
                let l = &row.login;
                pool.push(Account {
                    label: row.label.clone(),
                    test_off: (!l.on || l.paused)
                        && l.lapsed.is_none()
                        && channel.is_some_and(|p| Self::effective_mode(p, row) != Mode::Switch),
                    id: l.key.id.clone(),
                    agent: l.agent.clone(),
                    user: l.user.clone(),
                    plan: l.plan.clone(),
                    disabled: !channel.is_some_and(|p| Self::enabled(p, row)),
                    expires_ms: l.expires.map(|at| at.as_millisecond()),
                    models: row.models.clone(),
                    listed: l.listed.clone(),
                    weight: row.weight,
                });
                if row.caps.percent > 0 || !row.caps.windows.is_empty() {
                    out.caps.insert(
                        format!("{provider}@{}", l.key.id.to_lowercase()),
                        Cap {
                            percent: row.caps.percent,
                            windows: row.caps.windows.clone(),
                            ..Default::default()
                        },
                    );
                }
            }
        }
        out
    }
}

/// Only optional observations are scoped. The planner still needs all rows
/// to distinguish an unavailable account from one outside the caller's grant.
#[derive(Clone, Copy, Default)]
pub enum ReadingScope<'a> {
    /// Trusted callers of Accounts::frame_readings.
    #[default]
    All,
    Directory,
    /// Native dispatch needs local credit holds to decide between routing and
    /// relay. No account may start a usage request before turn admission.
    CodexPolicy,
    Route {
        providers: &'a HashSet<String>,
        identity: Option<&'a Identity>,
    },
}

impl<'a> ReadingScope<'a> {
    pub fn for_route(providers: &'a HashSet<String>, identity: Option<&'a Identity>) -> Self {
        Self::Route {
            providers,
            identity,
        }
    }

    pub fn wants(self, provider: &str) -> bool {
        match self {
            Self::All => true,
            Self::Directory => false,
            Self::CodexPolicy => provider == moepie_core::accounts::codex::ID,
            Self::Route {
                providers,
                identity,
            } => {
                providers.contains(provider)
                    && identity.is_none_or(|key| !key.blocks_provider(provider))
            }
        }
    }

    /// After wants() has selected a provider, filter the individual seats.
    pub fn allows_account(self, provider: &str, account: &str) -> bool {
        match self {
            Self::All => true,
            Self::Directory | Self::CodexPolicy => false,
            Self::Route { identity, .. } => {
                identity.is_none_or(|key| key.allows_account(provider, account))
            }
        }
    }
}

/// The account host refreshes near-cap readings here before planning.
pub trait Accounts: Send + Sync {
    fn readings<'a>(
        &'a self,
        generation: &'a Generation,
        now: Timestamp,
    ) -> BoxFuture<'a, Option<Readings>>;
    /// Trusted hosts can supplement the subscription projection pinned by the
    /// listener. Existing injected hosts still control their own readings.
    fn frame_readings<'a>(
        &'a self,
        frame: &'a Frame,
        now: Timestamp,
    ) -> BoxFuture<'a, Option<Readings>> {
        self.readings(&frame.generation, now)
    }
    /// Limit optional usage lookups to possible routes. The host must retain
    /// the full pinned account projection for authorization and accounting.
    fn route_readings<'a>(
        &'a self,
        frame: &'a Frame,
        now: Timestamp,
        _scope: ReadingScope<'a>,
    ) -> BoxFuture<'a, Option<Readings>> {
        self.frame_readings(frame, now)
    }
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
    /// Read cached evidence for a planned seat without checking out its login.
    fn codex_ultra(
        &self,
        _frame: &Frame,
        _candidate: &crate::plan::Candidate,
        _now: Timestamp,
    ) -> crate::codex::host::Ultra {
        crate::codex::host::Ultra::Unknown
    }
    /// Resolve or refresh only the admitted login, never the entire pool.
    fn login<'a>(
        &'a self,
        _candidate: &'a crate::plan::Candidate,
        _now: Timestamp,
    ) -> BoxFuture<'a, Result<crate::codex::host::Login, crate::codex::host::Refresh>> {
        Box::pin(async { Err(crate::codex::host::Refresh::Unavailable) })
    }
    fn sign<'a>(
        &'a self,
        _frame: &'a Frame,
        candidate: &'a crate::plan::Candidate,
        now: Timestamp,
        _test_off: bool,
    ) -> BoxFuture<'a, Result<crate::codex::host::Signed, crate::codex::host::Refresh>> {
        Box::pin(async move {
            self.login(candidate, now)
                .await
                .map(|login| crate::codex::host::Signed { login, codex: None })
        })
    }
    fn codex_reset_week<'a>(
        &'a self,
        _frame: &'a Frame,
        _candidate: &'a crate::plan::Candidate,
        _began: tokio::time::Instant,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }
    /// Recovery of a rejected attempt only prepares a future request.
    fn codex_unauthorized<'a>(
        &'a self,
        _checkout: &'a crate::codex::host::Checkout,
        _body: &'a [u8],
    ) -> BoxFuture<'a, bool> {
        Box::pin(async { false })
    }
    fn limits(&self, _key: &str, _limits: Vec<moepie_core::allowance::Limit>) {}
    fn codex_limits(
        &self,
        _checkout: &crate::codex::host::Checkout,
        _sent: tokio::time::Instant,
        _limits: Vec<moepie_core::allowance::Limit>,
    ) {
    }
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
