//! One listener owner for explicit catalogs and the persistent gateway.
mod alerts;
pub use crate::checkins::{
    Error as CheckinError, ResultRow as CheckinResult, Status as CheckinStatus,
};
#[cfg(test)]
#[path = "../../../tests/unit-rust/tests/assembly/codex_turns.rs"]
mod codex_turns;
mod network;
#[cfg(test)]
#[path = "../../../tests/unit-rust/tests/assembly/network.rs"]
mod network_tests;
#[cfg(test)]
#[path = "../../../tests/unit-rust/tests/assembly/peers.rs"]
mod peers;
mod reload;
use crate::{
    Running,
    handover::Restart,
    listen::{Place, Problem, advertise::PublicUrl},
    live::Runtime,
    refresh::Workers,
    serve::{Connection, Handle, Options, Server},
    tls::{Files, Tls},
    wsl::{self, Look},
};
use axum::{
    Router,
    extract::Request,
    middleware::{self, Next},
    response::Response,
};
use moepie_core::{
    access::{self, KeyStore},
    gateway_settings::GatewaySettings,
    providers::GatewayConfig,
};
use moepie_gateway::{
    Sockets,
    body::{self, Reader, room::Room},
    guard::{Caller, Guard, Policy, allow::Destination, caller::Agents},
};
use reload::Owner;
use std::{
    io,
    net::{SocketAddr, TcpListener},
    sync::Arc,
};
use tokio::sync::{OwnedRwLockReadGuard, RwLock, watch};

/// Values supplied by the embedding host. No environment or home discovery.
#[derive(Default)]
pub struct Environment {
    pub addr: String,
    pub allow_ips: String,
    pub public_url: String,
    pub hostname: String,
    pub trust_proxy: bool,
    pub cert: String,
    pub key: String,
    pub memory: usize,
    pub agents: Agents,
    pub wsl: Option<Look>,
    pub metadata: Option<String>,
}

enum Source {
    Directory(Arc<Runtime>),
    Catalog(GatewayConfig),
}

impl Source {
    async fn start(
        self,
        env: &mut Environment,
        sockets: Sockets,
        options: &mut Options,
    ) -> io::Result<(Running, KeyStore)> {
        Ok(match self {
            Source::Catalog(config) => (
                Running::from_catalog(config, sockets)?,
                KeyStore::unconfigured(),
            ),
            Source::Directory(runtime) => {
                let keys = KeyStore::new(runtime.root.join("v2").join(access::FILE_NAME));
                options.wsl = env.wsl.take().or_else(|| wsl::system(runtime.root.clone()));
                let mut running = match env.metadata.take() {
                    Some(api) => {
                        Running::with_host(runtime, sockets, None, |r| {
                            Workers::with_metadata(r, api)
                        })
                        .await?
                    }
                    None => Running::open(runtime, sockets).await?,
                };
                running.prune(keys.clone());
                (running, keys)
            }
        })
    }
}

type Outcome = Result<SocketAddr, Problem>;
#[derive(Clone)]
pub struct Control {
    gateway: moepie_gateway::Gateway,
    listener: Handle,
    gate: Arc<RwLock<()>>,
    keys: KeyStore,
    checkins: Option<crate::checkins::Local>,
    alerts: Option<Arc<moepie_core::quotas::alerts::Monitor>>,
    applied: watch::Receiver<Outcome>,
}
/// Keep this lease until the receiving process has closed the duplicate.
pub struct Copy {
    listener: TcpListener,
    _lease: OwnedRwLockReadGuard<()>,
}
impl Copy {
    pub fn listener(&self) -> &TcpListener {
        &self.listener
    }
}
impl Control {
    fn checkin_host(&self) -> Result<&crate::checkins::Local, CheckinError> {
        if self.listener.address().is_none() {
            return Err(CheckinError::Stopped);
        }
        self.checkins.as_ref().ok_or(CheckinError::Unavailable)
    }

    /// Read one local account's last result, even if check-ins are off.
    pub async fn local_checkin_status(
        &self,
        key: moepie_core::accounts::AccountKey,
    ) -> Result<CheckinStatus, CheckinError> {
        self.checkin_host()?.status(key).await
    }

    /// Only the trusted local host can start a manual check-in.
    pub async fn local_checkin(
        &self,
        key: moepie_core::accounts::AccountKey,
    ) -> Result<CheckinResult, CheckinError> {
        self.checkin_host()?.ask(key).await
    }

    pub async fn local_peer_quota_refresh(
        &self,
        provider: &str,
        user: &str,
    ) -> Vec<serde_json::Value> {
        self.gateway.local_peer_quota_refresh(provider, user).await
    }
    pub async fn local_peer_quota_history(&self, days: &str) -> Vec<serde_json::Value> {
        self.gateway.local_peer_quota_history(days).await
    }
    pub fn keys(&self) -> KeyStore {
        self.keys.clone()
    }
    pub fn address(&self) -> Option<SocketAddr> {
        self.listener.address()
    }
    pub fn changes(&self) -> watch::Receiver<Outcome> {
        let mut changes = self.applied.clone();
        changes.mark_unchanged();
        changes
    }
    pub async fn share_listener(&self) -> io::Result<Copy> {
        let lease = self.gate.clone().read_owned().await;
        let listener = self.listener.share_listener().await?;
        Ok(Copy {
            listener,
            _lease: lease,
        })
    }
}

pub struct GatewayServer {
    server: Server,
    running: Running,
    control: Control,
    owner: Option<Owner>,
}
impl GatewayServer {
    pub async fn open(runtime: Arc<Runtime>, env: Environment) -> io::Result<Self> {
        Self::assemble(Source::Directory(runtime), env, std::convert::identity).await
    }
    pub(crate) async fn explicit(addr: SocketAddr, catalog: GatewayConfig) -> io::Result<Self> {
        let env = Environment {
            addr: addr.to_string(),
            ..Default::default()
        };
        Self::assemble(Source::Catalog(catalog), env, std::convert::identity).await
    }
    async fn assemble(
        source: Source,
        mut env: Environment,
        wrap: impl FnOnce(Router) -> Router,
    ) -> io::Result<Self> {
        let live = match &source {
            Source::Directory(runtime) => Some((runtime.clone(), runtime.publications())),
            Source::Catalog(_) => None,
        };
        let settings = live
            .as_ref()
            .map(|(r, _)| r.pin().generation.settings.clone());
        let place = Place::new(&env.addr, settings.as_deref())?;
        let addresses = place.addresses().await?;
        let tls = load_tls(&env).await?;
        let sockets = Sockets::default();
        let mut options = Options::new(addresses, sockets.clone());
        options.tls = tls;
        let (mut running, keys) = source.start(&mut env, sockets, &mut options).await?;
        running.gateway = running.gateway.with_hostname(&env.hostname);
        let mut policy = policy(&place, settings.as_deref(), &env);
        policy.hosts = hosts(&place, &env, options.tls.is_some());
        policy.lookup = live.as_ref().map(|_| network::local());
        let guard = Guard {
            policy: Arc::new(policy),
            keys: keys.clone(),
            clock: running.gateway.services().clock.clone(),
            throttle: Default::default(),
        };
        let (publish, guard) = watch::channel(guard);
        let publish = Arc::new(publish);
        let room = Room::for_memory(env.memory);
        let reader = if live.is_some() {
            Reader::new(room, body::LIMIT)
        } else {
            Reader::catalog(room)
        };
        let routes = wrap(mount(&running, reader, guard));
        if let (Some((runtime, _)), Some(look)) = (&live, options.wsl.take()) {
            options.wsl = Some(network::observe(
                look,
                runtime.root.clone(),
                Arc::downgrade(&publish),
            ));
        }
        let server = match Server::open(routes, options) {
            Ok(server) => server,
            Err(error) => {
                return Err(open_error(error, running.shutdown().await));
            }
        };
        let listener = server.handle();
        let bound = listener.address().ok_or(Problem::Stopping);
        if let (Some((runtime, _)), Ok(at)) = (&live, &bound) {
            runtime.plugins.bound(place.local_address(at.port()));
        }
        let (applied, changes) = watch::channel(bound);
        let control = Control {
            gateway: running.gateway.clone(),
            listener,
            keys,
            gate: Arc::default(),
            checkins: running
                .checkins
                .as_ref()
                .map(crate::checkins::Worker::local),
            alerts: live.as_ref().map(|(runtime, _)| alerts::monitor(runtime)),
            applied: changes,
        };
        let owner = live
            .zip(settings)
            .map(|((runtime, input), settings)| Owner {
                runtime,
                input,
                settings,
                env,
                place,
                publish,
                applied,
                rejected: None,
            });
        Ok(Self {
            server,
            running,
            control,
            owner,
        })
    }
    pub fn trace(&self) -> &moepie_gateway::trace::Trace {
        self.running.gateway.trace()
    }
    pub fn control(&self) -> Control {
        self.control.clone()
    }
    pub async fn run(self, shutdown: impl Future<Output = ()>) -> io::Result<()> {
        let Self {
            server,
            running,
            control,
            owner,
        } = self;
        let checkin_stop = running
            .checkins
            .as_ref()
            .map(crate::checkins::Worker::stop_signal);
        let stop = async move {
            if let Some(owner) = owner {
                tokio::select! {
                    biased;
                    () = shutdown => (),
                    () = owner.follow(control) => (),
                }
            } else {
                shutdown.await;
            }
            if let Some(stop) = checkin_stop {
                stop.send_replace(true);
            }
        };
        server.run(stop, running.shutdown()).await
    }
}

/// Persistent hosts that do not need a control handle use this entry point.
pub async fn serve(
    runtime: Arc<Runtime>,
    env: Environment,
    shutdown: impl Future<Output = ()>,
) -> io::Result<()> {
    GatewayServer::open(runtime, env).await?.run(shutdown).await
}
fn open_error(error: Problem, cleanup: io::Result<()>) -> io::Error {
    if let Err(problem) = cleanup {
        moepie_core::termsafe::diagnostic(format_args!(
            "gateway: cleanup after failed listen: {problem}"
        ));
    }
    error.into()
}

fn mount(running: &Running, reader: Reader, guard: watch::Receiver<Guard>) -> Router {
    let restart = Restart::default()
        .routes(|parts| parts.extensions.get::<Caller>().is_some_and(|c| c.local));
    moepie_gateway::guarded_routes(running.gateway.clone(), reader, restart, guard)
        .layer(middleware::from_fn(destination))
}
async fn load_tls(env: &Environment) -> io::Result<Option<Arc<Tls>>> {
    let files = Files::given(&env.cert, &env.key).map_err(io::Error::other)?;
    tokio::task::spawn_blocking(move || {
        files
            .map(Tls::load)
            .transpose()
            .map(|tls| tls.map(Arc::new))
    })
    .await?
    .map_err(io::Error::other)
}
fn hosts(place: &Place, env: &Environment, tls: bool) -> Vec<String> {
    let mut hosts = vec![place.host().to_owned()];
    let host = env.hostname.trim_end_matches('.').to_ascii_lowercase();
    let short = host.strip_suffix(".local").unwrap_or(&host);
    if !short.is_empty() {
        hosts.extend([short.to_owned(), format!("{short}.local")]);
    }
    match PublicUrl::parse(&env.public_url, tls) {
        Ok(Some(public)) => hosts.push(public.host().into()),
        Err(error) => moepie_core::termsafe::diagnostic(format_args!("{error}")),
        Ok(None) => (),
    }
    hosts
}
fn policy(place: &Place, settings: Option<&GatewaySettings>, env: &Environment) -> Policy {
    let mut policy = Policy::new(settings, &env.allow_ips);
    policy.shared = place.serves_others();
    policy.trust_proxy = env.trust_proxy;
    policy.agents = env.agents.clone();
    policy
}
async fn destination(mut req: Request, next: Next) -> Response {
    if let Some(connection) = req.extensions().get::<Connection>().copied() {
        req.extensions_mut()
            .insert(Destination(connection.local.ip()));
    }
    next.run(req).await
}
