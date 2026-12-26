//! Assemble off the request path. The lock protects exactly one Arc swap.
use crate::outbound::Clients;
use moepie_core::{
    catalog::{self, tariff::PriceBook},
    clock::{Clock, TimeZone, Timestamp},
    gateway_settings::{GatewaySettings, Inputs, Problem, Version},
    providers::vertex::{CredentialPaths, VertexClient},
    routes::groups,
};
use moepie_gateway::live::{Generation, Live};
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
    pub fn deadline(&self) -> Option<Timestamp> {
        self.version.deadline()
    }
}

pub struct Runtime {
    pub(crate) root: PathBuf,
    pub(crate) clock: Arc<dyn Clock>,
    zone: TimeZone,
    slot: RwLock<Arc<Frame>>,
    published: tokio::sync::watch::Sender<()>,
}
impl Live for Runtime {
    fn current(&self) -> Arc<Generation> {
        self.slot.read().unwrap().generation.clone()
    }
}

impl Runtime {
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
        for _ in 0..4 {
            let now = clock.now();
            let inputs = Inputs::read(root, now)?;
            let frame = assemble(inputs, now, &zone, &clock, None)?;
            if frame.version.unchanged(clock.now())? {
                return Ok(Self {
                    root: root.to_owned(),
                    clock,
                    zone,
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
        if !forced && self.pin().version.unchanged(self.clock.now())? {
            return Ok(false);
        }
        for _ in 0..4 {
            let old = self.pin();
            let now = self.clock.now();
            let data = Inputs::read(&self.root, now)?;
            let changed = !old.version.same_contents(&data.version);
            let frame = if changed {
                assemble(data, now, &self.zone, &self.clock, Some(&old))?
            } else {
                Frame {
                    version: data.version,
                    generation: old.generation.clone(),
                    connections: old.connections.clone(),
                    skipped: old.skipped.clone(),
                    db: old.db.clone(),
                    fetched: old.fetched,
                    has_labs: old.has_labs,
                    listing_problem: data.listing_problem,
                    metadata_problem: data.sources.problem.is_some(),
                }
            };
            if !frame.version.unchanged(self.clock.now())? {
                continue;
            }
            let next = Arc::new(frame);
            let mut slot = self.slot.write().unwrap();
            if cancelled() {
                return Ok(false);
            }
            if Arc::ptr_eq(&old, &slot) {
                *slot = next;
                if changed {
                    self.published.send_replace(());
                }
                return Ok(changed);
            }
        }
        Err(Problem::Changed)
    }
}

fn assemble(
    data: Inputs,
    now: Timestamp,
    zone: &TimeZone,
    clock: &Arc<dyn Clock>,
    old: Option<&Frame>,
) -> Result<Frame, Problem> {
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
    let inputs = groups::Inputs {
        providers: providers.clone(),
        catalog: catalog.clone(),
        metadata: db.clone(),
        preferences: Arc::new(prefs.clone()),
        now,
        defaults: settings.group_defaults(),
    };
    let groups = Arc::new(groups::Snapshot::build(inputs, data.groups));
    let connections = match old {
        Some(frame) if frame.generation.settings.proxy == settings.proxy => {
            frame.connections.clone()
        }
        _ => Arc::new(Connections::new(&settings.proxy, clock.clone())),
    };
    let serial = old.map_or(1, |f| f.generation.serial + 1);
    let generation = Arc::new(Generation {
        serial,
        settings,
        providers,
        catalog,
        groups,
        prices,
    });
    Ok(Frame {
        generation,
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
