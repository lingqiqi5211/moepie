//! One reload owner per serving runtime. A listing is never awaited in the
//! HTTP path. Configuration changes cancel the old ask before retiring Bun.
use super::*;
use moepie_core::{
    accounts::discovery_disabled,
    fs_store,
    plugins::{
        Host, Init, ProviderOptions, bun,
        listed::{self, Listed, RoutePlan},
        store::Store,
    },
};
use std::{
    collections::BTreeSet,
    time::{Duration, SystemTime},
};
use tokio::{
    sync::{broadcast, mpsc},
    time::{Instant, MissedTickBehavior},
};

#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/assembly/plugin_address.rs"]
mod address_tests;
#[path = "bun_updates.rs"]
mod bun_updates;
#[path = "lapses.rs"]
mod lapses;
#[path = "package_updates.rs"]
mod package_updates;
use lapses::Lapses;

const FIRST: Duration = Duration::from_secs(60);
const SOON: Duration = Duration::from_secs(300);
const EVERY: Duration = Duration::from_secs(3600);

type Stamp = Option<(SystemTime, u64)>;
fn stamp(path: &Path) -> Stamp {
    let file = path.metadata().ok()?;
    Some((file.modified().ok()?, file.len()))
}

#[derive(Default, serde::Deserialize)]
struct Settings {
    #[serde(rename = "pluginOptions")]
    options: Option<ProviderOptions>,
}

struct Files {
    init: Init,
    targets: Vec<Stamp>,
    disabled: bool,
    auth: Stamp,
    logins: Stamp,
}
impl Files {
    fn read(store: &Store) -> io::Result<Self> {
        let root = &store.runtime.env.root;
        let mut init = store.init(root, Default::default())?;
        let policy = if init.plugins.is_empty() {
            Ok(true)
        } else {
            discovery_disabled(root)
        };
        if policy.is_err() {
            // Unknown policy must also retire a previously admitted generation.
            init.plugins.clear();
        } else if !init.plugins.is_empty() {
            let settings = fs_store::read(&root.join("settings.json")).and_then(|bytes| {
                let Some(bytes) = bytes else {
                    return Ok(Settings::default());
                };
                Ok(serde_json::from_slice::<Settings>(
                    bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
                )?)
            });
            match settings {
                Ok(settings) => init.provider_options = settings.options.unwrap_or_default(),
                Err(_) => init.plugins.clear(),
            }
        }
        let disabled = policy.unwrap_or(true) || init.plugins.is_empty();
        let targets = init
            .plugins
            .iter()
            .map(|p| stamp(Path::new(&p.target)))
            .collect();
        let (auth, logins) = if disabled {
            (None, None)
        } else {
            (
                stamp(&root.join("plugin-auth.json")),
                stamp(&root.join("logins.json")),
            )
        };
        Ok(Self {
            init,
            targets,
            disabled,
            auth,
            logins,
        })
    }

    fn listener_move_from(&self, old: &Self) -> bool {
        if self.disabled
            || old.disabled
            || self.targets != old.targets
            || self.init.gateway.is_none()
            || old.init.gateway.is_none()
            || self.init.gateway == old.init.gateway
        {
            return false;
        }
        let mut init = self.init.clone();
        init.gateway.clone_from(&old.init.gateway);
        init == old.init
    }

    async fn inspect(store: &Arc<Store>, runtime: &Runtime) -> Option<Self> {
        let store = store.clone();
        let mut files = tokio::task::spawn_blocking(move || Self::read(&store))
            .await
            .ok()?
            .ok()?;
        files.init.gateway = runtime.plugins.address.borrow().clone();
        Some(files)
    }
}

pub(super) struct Origin {
    store: Arc<Store>,
    init: Init,
    targets: Vec<Stamp>,
    disabled: bool,
}
impl Origin {
    pub(super) fn current(&self, directory: &Directory) -> io::Result<bool> {
        let mut now = Files::read(&self.store)?;
        now.init.gateway = directory.address.borrow().clone();
        Ok(!self.disabled && !now.disabled && self.init == now.init && self.targets == now.targets)
    }
}

struct Routing {
    configured: Arc<ListingConfig>,
    global: rpc::ProxyPolicy,
}

impl Routing {
    fn current(frame: &crate::live::Frame) -> Self {
        Self {
            configured: frame.plugins.configured.clone(),
            global: frame.connections.clients.plugin_proxy_policy(),
        }
    }

    fn matches(&self, frame: &crate::live::Frame) -> bool {
        let next = &frame.plugins.configured;
        (Arc::ptr_eq(&self.configured, next) || self.configured.revisions() == next.revisions())
            && self.global == frame.connections.clients.plugin_proxy_policy()
    }
}

struct Worker {
    runtime: Arc<Runtime>,
    wake: Arc<Notify>,
    stop: watch::Receiver<bool>,
    store: Arc<Store>,
    host: Host,
    files: Files,
    listing: Listed,
    changes: Option<broadcast::Receiver<rpc::Change>>,
    lapses: Lapses,
    fallback: BTreeSet<(String, String, String)>,
    routing: Option<Routing>,
    pending: bool,
    stale: bool,
    reload_requested: bool,
    next: Instant,
    first: bool,
}

impl Worker {
    fn publish(&self) {
        let stopped = self.stop.borrow();
        if *stopped || self.stop.has_changed().is_err() {
            return;
        }
        let rows = self.listing.current();
        let update = (!rows.providers.is_empty()).then(|| {
            Arc::new(Publication {
                rows,
                origin: Origin {
                    store: self.store.clone(),
                    init: self.files.init.clone(),
                    targets: self.files.targets.clone(),
                    disabled: self.files.disabled,
                },
            })
        });
        self.runtime.plugins.current.send_replace(update);
        self.wake.notify_one();
    }

    async fn start(&mut self) {
        if self.pending || self.files.init.plugins.is_empty() {
            return;
        }
        let frame = self.runtime.pin();
        frame.connections.clients.ready_plugin_proxy().await;
        let routing = Routing::current(&frame);
        self.pending = self.listing.start_routed(
            &self.host,
            RoutePlan {
                root: self.runtime.root.clone(),
                clock: self.runtime.clock.clone(),
                providers: routing.configured.providers.clone(),
                global: routing.global.clone(),
                bridge: crate::signin::child_proxy::for_plugin,
            },
        );
        self.routing = Some(routing);
        self.stale = false;
    }

    async fn apply_lapses(&mut self) -> bool {
        let stop = self.stop.clone();
        !self.files.disabled
            && self
                .lapses
                .apply(self.listing.current(), &self.runtime, move || {
                    !*stop.borrow() && stop.has_changed().is_ok()
                })
                .await
    }

    async fn apply_moved_lapses(&mut self) -> bool {
        if !self.lapses.has_moved() {
            return false;
        }
        if *self.stop.borrow()
            || self.stop.has_changed().is_err()
            || self.files.disabled
            || self
                .routing
                .as_ref()
                .is_none_or(|route| !route.matches(&self.runtime.pin()))
        {
            self.lapses.cancel_move();
            return false;
        }
        let runtime = self.runtime.clone();
        let stop = self.stop.clone();
        let gateway = self.files.init.gateway.clone();
        self.lapses
            .apply_moved(self.listing.current(), &self.runtime, move || {
                !*stop.borrow()
                    && stop.has_changed().is_ok()
                    && runtime.plugins.serves(gateway.as_deref())
            })
            .await
    }

    async fn answered(&mut self) {
        let current = self.listing.current();
        self.changes = current
            .providers
            .iter()
            .find_map(|p| current.serving(&p.id)?.0.changes().ok());
        let mut fallback = BTreeSet::new();
        for p in &current.providers {
            let mut note = |key: &str, failed| {
                if failed || current.kept.contains(&(p.id.clone(), key.to_owned())) {
                    fallback.insert((p.spec.clone(), p.id.clone(), key.to_owned()));
                }
            };
            note("", p.fell_back);
            for a in &p.accounts {
                note(&a.key, a.fell_back);
            }
        }
        let delay = if self.first {
            FIRST
        } else if !fallback.is_subset(&self.fallback) {
            SOON
        } else {
            EVERY
        };
        self.first = false;
        self.fallback = fallback;
        self.next = Instant::now() + delay;
        self.lapses.relisted();
        self.apply_lapses().await;
        self.apply_moved_lapses().await;
        self.publish();
    }

    async fn poll(&mut self) {
        let Some(files) = Files::inspect(&self.store, &self.runtime).await else {
            self.lapses.cancel_move();
            return;
        };
        let options = files.init.provider_options != self.files.init.provider_options;
        if options {
            self.files
                .init
                .provider_options
                .clone_from(&files.init.provider_options);
        }
        let restart = self.reload_requested
            || files.init != self.files.init
            || files.disabled != self.files.disabled
            || files.targets != self.files.targets;
        let account_change = self.files.auth != files.auth || self.files.logins != files.logins;
        let retired = self.changes.is_some() && !self.listing.current().answered();
        if retired {
            self.lapses.cancel_move();
        }
        let rerouted = self
            .routing
            .as_ref()
            .is_some_and(|route| !route.matches(&self.runtime.pin()));
        if rerouted {
            self.lapses.cancel_move();
            self.listing.cancel_pending();
            self.pending = false;
            self.stale = true;
        }
        if restart || options {
            if !rerouted
                && !options
                && !self.reload_requested
                && files.listener_move_from(&self.files)
            {
                self.apply_lapses().await;
                self.lapses.listener_moved(&self.listing.current());
            } else {
                self.lapses.cancel_move();
            }
            self.reload_requested = false;
            self.listing.invalidate(&files.init);
            self.pending = false;
            self.changes = None;
            self.publish();
            if restart {
                self.first = true;
                let replacement = self.host.reload(files.init.clone()).await;
                self.lapses.replacement_started(replacement.ok());
            } else if self
                .host
                .set_provider_options(files.init.provider_options.clone())
                .await
                .is_err()
            {
                // Never combine an unacknowledged switch with the old directory.
                let _ = self.host.reload(files.init.clone()).await;
            }
            self.stale = true;
        } else if account_change || Instant::now() >= self.next || retired {
            self.stale = true;
        }
        self.files = files;
        if self.stale {
            self.start().await;
        }
    }

    async fn run(
        &mut self,
        mut installed: mpsc::Receiver<()>,
        mut upgraded: mpsc::Receiver<()>,
        mut address: watch::Receiver<Option<String>>,
    ) {
        if !self.files.init.plugins.is_empty() {
            self.publish();
            self.start().await;
        }
        let mut beat = tokio::time::interval(Duration::from_secs(1));
        beat.set_missed_tick_behavior(MissedTickBehavior::Skip);
        // Wake shortly after a writer releases the auth marker during a move.
        let mut moved = tokio::time::interval(Duration::from_millis(100));
        moved.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let runtime = &self.runtime;
            let routing = self.routing.as_ref();
            let gateway = self.files.init.gateway.as_deref();
            tokio::select! {
                _ = address.changed() => self.poll().await,
                _ = beat.tick() => {
                    self.poll().await;
                    let changed = self.apply_lapses().await;
                    if self.apply_moved_lapses().await || changed { self.publish(); }
                },
                _ = moved.tick(), if self.lapses.has_moved() && self.listing.current().answered() => {
                    self.poll().await;
                    if self.apply_moved_lapses().await { self.publish(); }
                },
                Some(()) = installed.recv() => {
                    self.reload_requested = true;
                    self.poll().await;
                }
                Some(()) = upgraded.recv() => {
                    if self.listing.current().answered()
                        && self.host.quiet_in().is_zero()
                        && self.host.active_calls() == (0, 0)
                    {
                        self.reload_requested = true;
                        self.poll().await;
                    }
                }
                result = self.listing.finish_when(|| {
                    runtime.plugins.serves(gateway)
                        && routing.is_some_and(|route| route.matches(&runtime.pin()))
                }), if self.pending => {
                    self.pending = false;
                    match result {
                        Ok(_) | Err(listed::Error::Publish(_)) => self.answered().await,
                        Err(listed::Error::Obsolete) => self.stale = true,
                        Err(_) => self.next = Instant::now() + FIRST,
                    }
                }
                event = async { self.changes.as_mut().unwrap().recv().await }, if self.changes.is_some() => {
                    if !matches!(&event, Ok(change) if change.said.is_some()) {
                        if matches!(event, Err(broadcast::error::RecvError::Closed)) {
                            self.changes = None;
                            self.lapses.cancel_move();
                        }
                        self.stale = true;
                    }
                    if self.apply_lapses().await { self.publish(); }
                }
            }
        }
    }
}

pub(super) async fn listen(
    runtime: Arc<Runtime>,
    env: Environment,
    client: reqwest::Client,
    wake: Arc<Notify>,
    mut stop: watch::Receiver<bool>,
) -> io::Result<()> {
    // Binding can fail or choose a different port. No plugin may run until
    // the server has published an address, including during initial listing.
    let address = tokio::select! { biased;
        _ = stop.changed() => return Ok(()),
        address = runtime.plugins.listening() => address,
    };
    let store = Arc::new(Store::new(bun::Runtime::new(env, client)));
    let files = loop {
        tokio::select! { biased;
            _ = stop.changed() => return Ok(()),
            read = Files::inspect(&store, &runtime) => if let Some(files) = read { break files },
        }
        tokio::select! {
            _ = stop.changed() => return Ok(()),
            _ = tokio::time::sleep(Duration::from_secs(1)) => (),
        }
    };
    let listing = Listed::new(&runtime.root, &files.init);
    let host = store.host(files.init.clone(), Arc::new(|_| {})).await?;
    let mut worker = Worker {
        runtime,
        wake,
        stop: stop.clone(),
        store,
        host,
        files,
        listing,
        changes: None,
        lapses: Lapses::default(),
        fallback: Default::default(),
        routing: None,
        pending: false,
        stale: false,
        reload_requested: false,
        next: Instant::now() + FIRST,
        first: true,
    };
    let (installed, reload) = mpsc::channel(1);
    let (upgraded, new_bun) = mpsc::channel(1);
    let packages = package_updates::run(
        worker.store.clone(),
        worker.host.clone(),
        worker.runtime.clock.clone(),
        installed,
    );
    let bun = bun_updates::run(worker.store.clone(), worker.runtime.clock.clone(), upgraded);
    tokio::select! {
        biased;
        _ = stop.changed() => (),
        _ = worker.run(reload, new_bun, address) => (),
        _ = packages => (),
        _ = bun => (),
    }
    worker.runtime.plugins.current.send_replace(None);
    worker.listing.settle();
    worker.host.shutdown().await.map_err(io::Error::other)
}
