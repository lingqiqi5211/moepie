//! Assemble off the request path. The lock protects exactly one Arc swap.
use crate::outbound::Clients;
use moepie_core::{
    accounts::{
        Discovery, Library, Store, antigravity,
        claude::{self, Cli, Location},
        codex::{self, Codex, View},
        gemini,
    },
    catalog::{self, tariff::PriceBook},
    clock::{Clock, TimeZone, Timestamp},
    gateway_settings::{GatewaySettings, Inputs, Problem, Version},
    providers::{
        ProviderSet,
        vertex::{CredentialPaths, VertexClient},
    },
    routes::groups,
};
use moepie_gateway::live::{Generation, Live, Subscriptions};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

/// A standalone reader for an already assembled generation.
pub struct Published(Arc<Generation>);
impl Published {
    pub fn new(initial: Generation) -> Self {
        Self(Arc::new(initial))
    }
}
impl Live for Published {
    fn current(&self) -> Arc<Generation> {
        self.0.clone()
    }
}

pub struct Connections {
    pub clients: Arc<Clients>,
    pub vertex: VertexClient,
}
impl Connections {
    fn select(proxy: &str, clock: &Arc<dyn Clock>, old: Option<&Frame>) -> Arc<Self> {
        match old {
            Some(frame) if frame.generation.settings.proxy == proxy => frame.connections.clone(),
            _ => Arc::new(Self::new(proxy, clock.clone())),
        }
    }

    fn new(proxy: &str, clock: Arc<dyn Clock>) -> Self {
        let clients = Arc::new(Clients::new(proxy));
        let vertex = VertexClient::new(clients.clone(), CredentialPaths::from_environment())
            .with_clock(clock);
        Self { clients, vertex }
    }
}

/// Pin this once to get the generation and the matching outbound policy, even
/// when an administrator changes the global proxy halfway through a turn.
pub struct Frame {
    pub generation: Arc<Generation>,
    pub accounts: Option<Arc<Library>>,
    local_views: LocalViews,
    pub(crate) claude_virtual: bool,
    pub(crate) codex_virtual: bool,
    pub(crate) antigravity_virtual: bool,
    pub(crate) gemini_virtual: bool,
    pub(crate) plugins: crate::plugins::View,
    account_problem: Option<Discovery>,
    account_deadline: Option<Timestamp>,
    account_changes: Option<tokio::sync::watch::Receiver<()>>,
    pub connections: Arc<Connections>,
    pub skipped: Vec<usize>,
    pub(crate) db: Arc<catalog::Metadata>,
    pub(crate) fetched: Option<Timestamp>,
    pub(crate) has_labs: bool,
    pub(crate) listing_problem: bool,
    pub(crate) metadata_problem: bool,
    version: Version,
}
impl Frame {
    fn report_accounts(&self, previous: Option<Discovery>) {
        if previous == self.account_problem {
            return;
        }
        let message = match self.account_problem {
            Some(Discovery::Stale) => "data unreadable, using previous accounts",
            Some(Discovery::Recovered) => "data unreadable, using backup",
            Some(Discovery::SettingsUnavailable) => {
                "discovery settings unreadable, discovery suspended"
            }
            Some(_) => "account data unavailable for one or more providers",
            None => "account access restored or discovery disabled",
        };
        eprintln!("gateway: subscription {message}");
    }

    fn accounts_changed(&self, now: Timestamp) -> bool {
        self.account_deadline.is_some_and(|at| now >= at)
            || self
                .account_changes
                .as_ref()
                .is_some_and(|rx| rx.has_changed().unwrap_or(true))
            || self
                .accounts
                .as_ref()
                .is_some_and(|a| a.disk_changed().unwrap_or(true))
    }

    // A plugin relist or an unchanged forced reload can publish a new frame
    // while retaining both sides of the same local account checkout.
    pub(crate) fn same_local_accounts(&self, other: &Self) -> bool {
        Arc::ptr_eq(
            &self.generation.local_inputs,
            &other.generation.local_inputs,
        ) && self
            .accounts
            .as_ref()
            .zip(other.accounts.as_ref())
            .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
    }

    pub(crate) fn same_inputs(&self, other: &Self) -> bool {
        self.version.same_contents(&other.version)
    }

    pub fn deadline(&self) -> Option<Timestamp> {
        self.version
            .deadline()
            .into_iter()
            .chain(self.account_deadline)
            .min()
    }
}

pub struct Runtime {
    pub(crate) root: PathBuf,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) codex: Option<Codex>,
    pub(crate) claude: Option<Arc<crate::signin::claude::Login>>,
    pub(crate) antigravity: Option<Arc<crate::signin::antigravity::Login>>,
    pub(crate) legacy_antigravity: Option<Arc<crate::signin::antigravity::LegacyClient>>,
    // Set only by the in-crate assembly tests, never loaded from settings.
    pub(crate) codex_fixture: Option<std::net::SocketAddrV4>,
    pub(crate) copilot_fixture: Option<moepie_gateway::copilot::Loopback>,
    pub(crate) google_fixture: Option<moepie_gateway::codex::host::Loopback>,
    pub(crate) copilot_cli: Option<PathBuf>,
    pub(crate) copilot: crate::gateway::copilot::Cache,
    pub(crate) google: crate::gateway::google::Cache,
    zone: TimeZone,
    pub(crate) plugins: crate::plugins::Directory,
    pub(crate) checkins: moepie_core::quotas::checkins::Store,
    slot: RwLock<Arc<Frame>>,
    published: tokio::sync::watch::Sender<()>,
}
impl Live for Runtime {
    fn current(&self) -> Arc<Generation> {
        self.slot.read().unwrap().generation.clone()
    }
}

impl Runtime {
    pub(crate) fn zone(&self) -> &TimeZone {
        &self.zone
    }

    /// Explicit first setup. Never called as recovery for an open error.
    pub fn create(
        root: &Path,
        settings: GatewaySettings,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, Problem> {
        Inputs::initialize(root, settings)?;
        Self::open(root, clock)
    }
    pub fn open(root: &Path, clock: Arc<dyn Clock>) -> Result<Self, Problem> {
        Self::in_zone(root, clock, TimeZone::system())
    }
    pub fn in_zone(root: &Path, clock: Arc<dyn Clock>, zone: TimeZone) -> Result<Self, Problem> {
        Self::open_in(root, clock, zone, None, None)
    }
    pub fn with_codex(root: &Path, clock: Arc<dyn Clock>, codex: Codex) -> Result<Self, Problem> {
        Self::open_in(root, clock, TimeZone::system(), Some(codex), None)
    }
    #[doc(hidden)]
    pub fn with_local_accounts(
        root: &Path,
        clock: Arc<dyn Clock>,
        codex: Option<Codex>,
        home: Location,
        cli: Cli,
    ) -> Result<Self, Problem> {
        if cli.root != root {
            return Err(Problem::Read);
        }
        let login = crate::signin::claude::Login::new(home, cli, clock.clone())
            .map_err(|_| Problem::Read)?;
        Self::open_in(
            root,
            clock,
            TimeZone::system(),
            codex,
            Some(Arc::new(login)),
        )
    }
    #[doc(hidden)]
    pub fn with_copilot_fixture(mut self, endpoint: moepie_gateway::copilot::Loopback) -> Self {
        self.copilot_fixture = Some(endpoint);
        self
    }
    #[doc(hidden)]
    pub fn with_google_fixture(mut self, endpoint: moepie_gateway::codex::host::Loopback) -> Self {
        self.google_fixture = Some(endpoint);
        self
    }
    /// The process host can offer its local, already authenticated Copilot CLI.
    pub fn with_copilot_cli(mut self, directory: PathBuf) -> Self {
        self.copilot_cli = Some(directory);
        self
    }
    /// A trusted host that owns the original registration can renew its
    /// existing grants directly. Never source a registration from a login row.
    #[doc(hidden)]
    pub fn with_legacy_antigravity_client(
        mut self,
        id: String,
        secret: String,
    ) -> Result<Self, moepie_core::logins::Error> {
        let client = crate::signin::antigravity::LegacyClient::new(id, secret)?;
        self.legacy_antigravity = Some(Arc::new(client));
        Ok(self)
    }
    #[doc(hidden)]
    pub fn with_antigravity(mut self, cli: moepie_core::accounts::antigravity::Cli) -> Self {
        self.antigravity = Some(Arc::new(crate::signin::antigravity::Login::new(
            self.root.clone(),
            cli,
            self.clock.clone(),
        )));
        self
    }
    pub fn claude_accounts(&self) -> Option<&claude::Claude> {
        self.claude.as_ref().map(|login| &login.accounts)
    }
    fn open_in(
        root: &Path,
        clock: Arc<dyn Clock>,
        zone: TimeZone,
        codex: Option<Codex>,
        claude: Option<Arc<crate::signin::claude::Login>>,
    ) -> Result<Self, Problem> {
        let plugins = crate::plugins::Directory::default();
        for _ in 0..4 {
            let now = clock.now();
            let inputs = Inputs::read(root, now)?;
            let view = LocalViews {
                claude: discover_claude(&inputs, claude.as_deref(), now, None),
                codex: discover(&inputs, codex.as_ref(), root, now),
                antigravity: discover_antigravity(&inputs, root, &clock, now, false),
                gemini: discover_gemini(&inputs, root, &clock, now, false),
            };
            let sources = Sources {
                root,
                clock: &clock,
                local: view,
                reuse_local: false,
                plugins: &plugins,
            };
            let frame = assemble(inputs, now, &zone, sources, None)?;
            if frame.version.unchanged(clock.now())? {
                frame.report_accounts(None);
                return Ok(Self {
                    root: root.to_owned(),
                    codex,
                    claude,
                    antigravity: None,
                    legacy_antigravity: None,
                    codex_fixture: None,
                    copilot_fixture: None,
                    google_fixture: None,
                    copilot_cli: None,
                    copilot: Default::default(),
                    google: Default::default(),
                    clock,
                    zone,
                    plugins,
                    checkins: moepie_core::quotas::checkins::Store::new(root, root),
                    slot: RwLock::new(Arc::new(frame)),
                    published: tokio::sync::watch::channel(()).0,
                });
            }
        }
        Err(Problem::Changed)
    }
    /// Subscribe before pinning the initial frame to avoid losing a reload.
    pub(crate) fn publications(&self) -> tokio::sync::watch::Receiver<()> {
        self.published.subscribe()
    }
    pub fn pin(&self) -> Arc<Frame> {
        self.slot.read().unwrap().clone()
    }

    /// Blocking, for a watcher. A forced reload bypasses the cheap stat check.
    pub fn poll(&self) -> Result<bool, Problem> {
        self.refresh(false, || false)
    }
    pub fn reload(&self) -> Result<bool, Problem> {
        self.refresh(true, || false)
    }
    /// Concurrent writers build independently. Check cancellation under the
    /// publication lock, including after blocking reads and assembly.
    pub(crate) fn refresh(
        &self,
        forced: bool,
        cancelled: impl Fn() -> bool,
    ) -> Result<bool, Problem> {
        for _ in 0..4 {
            let old = self.pin();
            let now = self.clock.now();
            // A local edit publishes the new file digest immediately. The group
            // snapshot still belongs to the previous membership until reassembly.
            // A directory notification can coincide with a credential edit.
            // Check both before deciding to preserve the local subscription scope.
            let relisted = old.plugins.changed();
            let accounts_changed = old.accounts_changed(now);
            if !forced && !relisted && !accounts_changed && old.version.unchanged(now)? {
                return Ok(false);
            }
            let data = Inputs::read(&self.root, now)?;
            let view = LocalViews {
                claude: discover_claude(
                    &data,
                    self.claude.as_deref(),
                    now,
                    old.local_views.claude.as_ref(),
                ),
                codex: discover(&data, self.codex.as_ref(), &self.root, now),
                antigravity: discover_antigravity(
                    &data,
                    &self.root,
                    &self.clock,
                    now,
                    old.local_views.antigravity,
                ),
                gemini: discover_gemini(
                    &data,
                    &self.root,
                    &self.clock,
                    now,
                    old.local_views.gemini,
                ),
            };
            let local_changed = accounts_changed
                || !old.version.same_contents(&data.version)
                || old.local_views != view;
            let changed = local_changed || relisted;
            let frame = if changed {
                let sources = Sources {
                    root: &self.root,
                    clock: &self.clock,
                    local: view,
                    reuse_local: !local_changed,
                    plugins: &self.plugins,
                };
                assemble(data, now, &self.zone, sources, Some(&old))?
            } else {
                Frame {
                    version: data.version,
                    generation: old.generation.clone(),
                    accounts: old.accounts.clone(),
                    local_views: old.local_views.clone(),
                    claude_virtual: old.claude_virtual,
                    codex_virtual: old.codex_virtual,
                    antigravity_virtual: old.antigravity_virtual,
                    gemini_virtual: old.gemini_virtual,
                    plugins: old.plugins.clone(),
                    account_problem: old.account_problem,
                    account_deadline: old.account_deadline,
                    account_changes: old.account_changes.clone(),
                    connections: old.connections.clone(),
                    skipped: old.skipped.clone(),
                    db: old.db.clone(),
                    fetched: old.fetched,
                    has_labs: old.has_labs,
                    listing_problem: data.listing_problem,
                    metadata_problem: data.sources.problem.is_some(),
                }
            };
            // Discovery can block on a keychain. An account edit in that gap
            // must be assembled with its own local routing inputs.
            let checked = self.clock.now();
            if frame.plugins.changed()
                || !frame.version.unchanged(checked)?
                || (relisted && !local_changed && old.accounts_changed(checked))
            {
                continue;
            }
            let next = Arc::new(frame);
            let mut slot = self.slot.write().unwrap();
            if cancelled() {
                return Ok(false);
            }
            if Arc::ptr_eq(&old, &slot) {
                *slot = next.clone();
                drop(slot);
                if changed {
                    next.report_accounts(old.account_problem);
                    self.published.send_replace(());
                }
                return Ok(changed);
            }
        }
        Err(Problem::Changed)
    }
}

#[derive(Clone, PartialEq, Eq)]
struct LocalViews {
    codex: Option<Arc<View>>,
    claude: Option<Arc<claude::View>>,
    antigravity: bool,
    gemini: bool,
}
fn discover_gemini(
    data: &Inputs,
    root: &Path,
    clock: &Arc<dyn Clock>,
    now: Timestamp,
    previous: bool,
) -> bool {
    data.skipped.is_empty()
        && data.providers.get(gemini::ID).is_none()
        && gemini::eligible(&data.providers)
        && data
            .settings
            .provider_off_until
            .get(gemini::ID)
            .is_none_or(|at| *at <= now)
        && gemini::has_saved(root, clock.clone(), previous).unwrap_or(previous)
}

fn discover_antigravity(
    data: &Inputs,
    root: &Path,
    clock: &Arc<dyn Clock>,
    now: Timestamp,
    previous: bool,
) -> bool {
    data.skipped.is_empty()
        && data.providers.get(antigravity::ID).is_none()
        && antigravity::eligible(&data.providers)
        && data
            .settings
            .provider_off_until
            .get(antigravity::ID)
            .is_none_or(|at| *at <= now)
        && antigravity::has_saved(root, clock.clone(), previous).unwrap_or(previous)
}

fn discover_claude(
    data: &Inputs,
    login: Option<&crate::signin::claude::Login>,
    now: Timestamp,
    previous: Option<&Arc<claude::View>>,
) -> Option<Arc<claude::View>> {
    login
        .filter(|_| {
            data.skipped.is_empty()
                && claude::eligible(&data.providers)
                && !data
                    .settings
                    .provider_off_until
                    .get(claude::ID)
                    .is_some_and(|at| *at > now)
        })
        .and_then(|host| host.discover().ok().or_else(|| previous.cloned()))
}

fn discover(
    data: &Inputs,
    local: Option<&Codex>,
    root: &Path,
    now: Timestamp,
) -> Option<Arc<View>> {
    let local = local?;
    if !data.skipped.is_empty()
        || !codex::eligible(&data.providers)
        || data
            .settings
            .provider_off_until
            .get(codex::ID)
            .is_some_and(|at| *at > now)
    {
        return None;
    }
    local.discover(root, now)
}

fn group_accounts(
    inputs: &mut groups::Inputs,
    local_inputs: &Arc<ProviderSet>,
    accounts: Option<&Library>,
) -> (
    std::collections::HashSet<String>,
    Option<Timestamp>,
    Option<Discovery>,
) {
    let providers = inputs.providers.clone();
    let mut signed_in = std::collections::HashSet::new();
    let mut deadline = None;
    let problem = accounts.and_then(|library| {
        let Ok(snapshot) = library.snapshot(local_inputs, inputs.now) else {
            return Some(Discovery::Unavailable);
        };
        deadline = snapshot.next_change;
        // Local-only channels remain idle auto-group members. Change only
        // the group index's private provider view, never the pinned settings.
        for (i, p) in providers.providers.iter().enumerate() {
            let Some(rows) = snapshot.accounts.get(&p.id).filter(|rows| !rows.is_empty()) else {
                continue;
            };
            signed_in.insert(p.id.clone());
            if p.enabled && Subscriptions::kept_to_agent(p, rows) {
                Arc::make_mut(&mut inputs.providers).providers[i].enabled = false;
            }
        }
        match snapshot.discovery {
            Discovery::Disabled => None,
            Discovery::Enabled => {
                (!snapshot.unavailable.is_empty()).then_some(Discovery::Unavailable)
            }
            problem => Some(problem),
        }
    });
    (signed_in, deadline, problem)
}

struct Sources<'a> {
    root: &'a Path,
    clock: &'a Arc<dyn Clock>,
    local: LocalViews,
    reuse_local: bool,
    plugins: &'a crate::plugins::Directory,
}

impl Sources<'_> {
    fn accounts(
        &self,
        providers: &ProviderSet,
        now: Timestamp,
        old: Option<&Frame>,
    ) -> Option<Arc<Library>> {
        let mut views: Vec<Arc<dyn moepie_core::accounts::Source>> = Vec::new();
        if let Some(view) = &self.local.codex {
            views.push(view.clone());
        }
        if let Some(view) = &self.local.claude {
            views.push(view.clone());
        }
        Library::with_views(
            self.root,
            self.clock.clone(),
            providers,
            now,
            (old.and_then(|frame| frame.accounts.as_deref()), &views),
        )
        .map(Arc::new)
    }
}

fn add_virtual_providers(
    providers: &mut Arc<ProviderSet>,
    local_views: &LocalViews,
) -> (bool, bool, bool, bool) {
    let claude_virtual = providers.get(claude::ID).is_none()
        && local_views.claude.as_ref().is_some_and(|v| v.present());
    if claude_virtual {
        Arc::make_mut(providers).providers.push(claude::provider());
    }
    let codex_virtual = providers.get(codex::ID).is_none()
        && local_views.codex.as_ref().is_some_and(|v| v.present());
    if codex_virtual {
        Arc::make_mut(providers).providers.push(codex::provider());
    }
    let antigravity_virtual = local_views.antigravity;
    if antigravity_virtual {
        Arc::make_mut(providers)
            .providers
            .push(antigravity::provider());
    }
    let gemini_virtual = local_views.gemini;
    if gemini_virtual {
        Arc::make_mut(providers).providers.push(gemini::provider());
    }
    (
        claude_virtual,
        codex_virtual,
        antigravity_virtual,
        gemini_virtual,
    )
}

fn assemble(
    mut data: Inputs,
    now: Timestamp,
    zone: &TimeZone,
    sources: Sources<'_>,
    old: Option<&Frame>,
) -> Result<Frame, Problem> {
    let configured = data.providers.clone();
    // Bind local sources after discovering virtual providers, but before the
    // plugin directory adds its own pools. Only disk settings drive relisting.
    let (claude_virtual, codex_virtual, antigravity_virtual, gemini_virtual) =
        add_virtual_providers(&mut data.providers, &sources.local);
    // Reuse the library and its projection key together. A plugin catalog
    // refresh must neither read a new login file under an old key nor evict
    // the checked snapshot while a model request is in flight.
    let (local_inputs, accounts) = match old.filter(|_| sources.reuse_local) {
        Some(frame) => (
            frame.generation.local_inputs.clone(),
            frame.accounts.clone(),
        ),
        None => (
            data.providers.clone(),
            sources.accounts(&data.providers, now, old),
        ),
    };
    let connections = Connections::select(&data.settings.proxy, sources.clock, old);
    let plugins = sources.plugins.project(
        &mut data,
        configured,
        (sources.root, sources.clock, now),
        &connections.clients,
    );
    let settings = data.settings;
    let prefs = &settings.preferences;
    let providers = data.providers;
    let (catalog, db) = catalog::Snapshot::build_shared(
        &providers,
        prefs,
        data.sources.metadata,
        &data.listings,
        now,
    )
    .map_err(|_| Problem::Catalog)?;
    let catalog = Arc::new(catalog);
    let prices = Arc::new(PriceBook::new(
        db.clone(),
        &providers,
        prefs,
        &catalog,
        zone.clone(),
    ));
    let mut inputs = groups::Inputs {
        providers: providers.clone(),
        catalog: catalog.clone(),
        metadata: db.clone(),
        preferences: Arc::new(prefs.clone()),
        now,
        defaults: settings.group_defaults(),
    };
    let (mut signed_in, mut account_deadline, account_problem) =
        group_accounts(&mut inputs, &local_inputs, accounts.as_deref());
    plugins.groups(&mut signed_in, &mut account_deadline);
    let groups = Arc::new(groups::Snapshot::build_with_accounts(
        inputs,
        data.groups,
        &signed_in,
    ));
    let serial = old.map_or(1, |f| f.generation.serial + 1);
    let generation = Arc::new(Generation {
        serial,
        local_inputs,
        settings,
        providers,
        catalog,
        groups,
        prices,
    });
    Ok(Frame {
        generation,
        local_views: sources.local,
        claude_virtual,
        codex_virtual,
        antigravity_virtual,
        gemini_virtual,
        plugins,
        account_problem,
        account_deadline,
        account_changes: accounts.as_ref().map(|store| store.subscribe()),
        accounts,
        connections,
        skipped: data.skipped,
        db,
        version: data.version,
        fetched: data
            .sources
            .fetched
            .filter(|_| data.sources.problem.is_none()),
        has_labs: data.sources.has_labs,
        listing_problem: data.listing_problem,
        metadata_problem: data.sources.problem.is_some(),
    })
}
