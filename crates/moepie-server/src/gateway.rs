//! The server pins the connection pool with the routing snapshot. A runtime
//! directory is explicit. The CLI never discovers the user's data directory.
mod codex;
pub(crate) mod copilot;
pub(crate) mod google;
mod quotas;
pub use google::{Reading as GoogleReading, read_usage as google_usage};

use crate::{
    live::Runtime,
    outbound::{Clients, SendError},
    refresh::ProbeHost,
};
use moepie_core::{
    catalog::Fetcher,
    clock::{SystemClock, Timestamp},
    fs_store::Signatures,
    providers::GatewayConfig,
};
use moepie_gateway::{
    Gateway, Services, Sockets,
    codex::Transport,
    live::{Frame, Generation, Network, NetworkError, Subscriptions},
    plan::Readings,
};
use std::{
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

mod claude;

impl Network for Clients {
    fn oidc_proxy(&self, url: &reqwest::Url) -> Result<Option<reqwest::Url>, NetworkError> {
        self.proxy(url, None, &[])
            .map_err(|_| NetworkError::Unreachable)
    }
    fn oidc_proxy_ready<'a>(
        &'a self,
        url: &'a reqwest::Url,
    ) -> Pin<Box<dyn Future<Output = Result<Option<reqwest::Url>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            self.issuer_proxy(url)
                .await
                .map_err(|_| NetworkError::Unreachable)
        })
    }
    fn upgrades(&self) -> Option<(&dyn moepie_core::catalog::Outbound, &str)> {
        Some((self, self.global_proxy()))
    }
    fn has_interface(&self) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(async {
            tokio::task::spawn_blocking(|| crate::listen::interfaces::has_network().unwrap_or(true))
                .await
                .unwrap_or(true)
        })
    }
    fn send_until<'a>(
        &'a self,
        request: reqwest::Request,
        proxy: Option<&'a str>,
        deadline: Instant,
    ) -> Pin<Box<dyn Future<Output = Result<reqwest::Response, NetworkError>> + Send + 'a>> {
        self.send_for(request, proxy, Default::default(), deadline)
    }
    fn send_for<'a>(
        &'a self,
        request: reqwest::Request,
        proxy: Option<&'a str>,
        tls: moepie_core::providers::ProviderTls<'a>,
        deadline: Instant,
    ) -> Pin<Box<dyn Future<Output = Result<reqwest::Response, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            self.send_inner(request, (proxy, tls), Some(deadline), false)
                .await
                .map_err(network_error)
        })
    }
    fn send_fixed<'a>(
        &'a self,
        request: reqwest::Request,
        proxy: Option<&'a str>,
        deadline: Instant,
    ) -> Pin<Box<dyn Future<Output = Result<reqwest::Response, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            self.send_inner(request, (proxy, Default::default()), Some(deadline), true)
                .await
                .map_err(network_error)
        })
    }
    fn retire(&self, url: &reqwest::Url, proxy: Option<&str>) {
        let _ = self.retire(url, proxy);
    }
}
fn network_error(error: SendError) -> NetworkError {
    match error {
        SendError::Connect => NetworkError::Connect,
        SendError::Proxy => NetworkError::Proxy,
        SendError::Timeout => NetworkError::Timeout,
        SendError::Redirect(code) => NetworkError::Redirect(code),
        _ => NetworkError::Unreachable,
    }
}
fn builder() -> io::Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(io::Error::other)
}
pub(super) fn explicit(config: GatewayConfig, sockets: Sockets) -> io::Result<Gateway> {
    let mut frame = Frame::explicit(config);
    let clients = Arc::new(Clients::fixed_endpoints());
    frame.network = Some(clients.clone());
    let mut services = Services::memory(Arc::new(SystemClock));
    services.transport = Some(Arc::new(Transport::new(clients)));
    let frame = Arc::new(frame);
    Ok(Gateway::listen(
        move || frame.clone(),
        sockets,
        builder()?,
        services,
    ))
}

pub struct Running {
    pub gateway: Gateway,
    pub sign_in: Option<crate::signin::Hosts>,
    workers: Option<crate::refresh::Workers>,
    codex: Option<Arc<codex::Host>>,
    google: Arc<google::UsageTasks>,
    plugins: Option<crate::plugins::Serving>,
    pub(crate) checkins: Option<crate::checkins::Worker>,
    codex_maintenance: Option<codex::maintenance::Worker>,
}
impl Running {
    pub(crate) fn from_catalog(config: GatewayConfig, sockets: Sockets) -> io::Result<Self> {
        Ok(Self {
            gateway: explicit(config, sockets)?,
            sign_in: None,
            workers: None,
            codex: None,
            google: Default::default(),
            plugins: None,
            checkins: None,
            codex_maintenance: None,
        })
    }
    pub async fn open(runtime: Arc<Runtime>, sockets: Sockets) -> io::Result<Self> {
        Self::with_host(runtime, sockets, None, crate::refresh::Workers::start).await
    }
    /// The host owns login refresh and the trusted metadata source. Load durable
    /// state before starting any background worker.
    pub async fn with_host(
        runtime: Arc<Runtime>,
        sockets: Sockets,
        accounts: Option<Arc<dyn moepie_gateway::live::Accounts>>,
        start: impl FnOnce(Arc<Runtime>) -> crate::refresh::Workers,
    ) -> io::Result<Self> {
        let claude = runtime.claude.as_ref().map(|login| {
            Arc::new(login.gateway_host()) as Arc<dyn moepie_gateway::claude_bridge::Host>
        });
        Self::with_claude_host(runtime, sockets, accounts, claude, start).await
    }

    #[doc(hidden)]
    pub async fn with_claude_host(
        runtime: Arc<Runtime>,
        sockets: Sockets,
        accounts: Option<Arc<dyn moepie_gateway::live::Accounts>>,
        claude_host: Option<Arc<dyn moepie_gateway::claude_bridge::Host>>,
        start: impl FnOnce(Arc<Runtime>) -> crate::refresh::Workers,
    ) -> io::Result<Self> {
        let client = builder()?;
        let sign_in = crate::signin::Hosts::new(runtime.clone());
        let codex = runtime
            .codex
            .as_ref()
            .filter(|_| accounts.is_none())
            .map(|_| Arc::new(codex::Host::new(runtime.clone(), sign_in.renewals.clone())));
        let google = Arc::new(google::UsageTasks::default());
        let accounts = accounts.unwrap_or_else(|| {
            Arc::new(copilot::Host::new(
                runtime.clone(),
                codex.clone(),
                sign_in.renewals.clone(),
                google.clone(),
            ))
        });
        let gateway = directory_gateway(
            &runtime,
            sockets,
            AccountHosts {
                routing: Some(accounts),
                claude: claude_host,
                quotas: Some(Arc::new(quotas::Host {
                    runtime: runtime.clone(),
                    codex: codex.clone(),
                    stepfun: Default::default(),
                    command_plans: Default::default(),
                })),
            },
            client.clone(),
        )
        .await?;
        let mut workers = start(runtime.clone());
        runtime.google.attach(&sign_in.renewals);
        workers.google_renewals(sign_in.renewals.clone());
        let plugins = workers.plugins(runtime.clone(), client);
        let checkins = plugins
            .as_ref()
            .map(|_| crate::checkins::Worker::start(runtime.clone()));
        workers.probes(
            runtime.clock.clone(),
            Arc::new(Probes {
                runtime,
                gateway: gateway.clone(),
            }),
        );
        Ok(Self {
            gateway,
            sign_in: Some(sign_in),
            workers: Some(workers),
            codex_maintenance: codex.clone().map(codex::maintenance::Worker::start),
            codex,
            google,
            plugins,
            checkins,
        })
    }

    /// Build the same admitted request pipeline for a local administrator
    /// without opening sockets, starting sign-in, or running refresh workers.
    #[doc(hidden)]
    pub async fn for_claude_probe(runtime: Arc<Runtime>) -> io::Result<Self> {
        let login = runtime.claude.as_ref().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "Claude Code is unavailable to run the model test",
            )
        })?;
        let host = Arc::new(login.gateway_host());
        let gateway = directory_gateway(
            &runtime,
            Sockets::default(),
            AccountHosts {
                claude: Some(host),
                ..AccountHosts::default()
            },
            builder()?,
        )
        .await?;
        Ok(Self {
            gateway,
            sign_in: None,
            workers: None,
            codex: None,
            codex_maintenance: None,
            google: Default::default(),
            plugins: None,
            checkins: None,
        })
    }
    pub(crate) fn prune(&mut self, keys: moepie_core::access::KeyStore) {
        if let Some(workers) = &mut self.workers {
            workers.prune(keys, self.gateway.services().clock.clone());
        }
    }
    /// Call after stopping admission and draining HTTP bodies and sockets.
    pub async fn shutdown(self) -> io::Result<()> {
        let checkins = match self.checkins {
            Some(worker) => worker.finish().await,
            None => Ok(()),
        };
        self.gateway.services().drain_subscription_reads().await;
        self.google.shutdown().await;
        let maintenance = if let Some(worker) = self.codex_maintenance {
            bounded("Codex maintenance", worker.stop())
                .await
                .and_then(|r| r.map_err(io::Error::other))
        } else {
            Ok(())
        };
        if let Some(host) = self.codex {
            host.drain_usage().await;
        }
        if let Some(hosts) = self.sign_in {
            hosts.shutdown().await;
        }
        let services = self.gateway.services();
        if let Some(plugins) = &self.plugins {
            plugins.stop();
        }
        if let Some(host) = &services.claude {
            host.shutdown().await;
        }
        let drain = finish(
            async {
                if let Some(pool) = &services.transport {
                    pool.shutdown().await;
                }
            },
            async {
                if let Some(workers) = self.workers {
                    workers.shutdown().await.map_err(io::Error::other)?;
                }
                Ok(())
            },
            services.shutdown(),
        );
        let Some(plugins) = self.plugins else {
            return drain.await.and(maintenance).and(checkins);
        };
        // A credential already exchanged may take 15 s to save. Do not put
        // the host under the independent 10 s worker deadline.
        match tokio::join!(drain, plugins.finish()) {
            (Err(a), Err(b)) => Err(io::Error::new(a.kind(), format!("{a}, {b}"))),
            (result, host) => result.and(host),
        }
        .and(maintenance)
        .and(checkins)
    }
}

fn subscriptions(runtime: &Runtime, active: &crate::live::Frame) -> Option<Subscriptions> {
    let store = active.accounts.as_ref()?;
    let usage = runtime.claude_accounts().map(|host| host.cached_usage());
    Some(Subscriptions::new(store.clone()).with_claude(usage))
}

fn current_readings(
    runtime: &Runtime,
    generation: &Generation,
    now: Timestamp,
) -> Option<Readings> {
    let active = runtime.pin();
    if !std::ptr::eq(generation, active.generation.as_ref()) {
        return None;
    }
    match subscriptions(runtime, &active) {
        Some(source) => source.read(generation, now),
        None => Some(Readings::default()),
    }
}

#[derive(Default)]
struct AccountHosts {
    routing: Option<Arc<dyn moepie_gateway::live::Accounts>>,
    claude: Option<Arc<dyn moepie_gateway::claude_bridge::Host>>,
    quotas: Option<Arc<dyn moepie_gateway::own::quotas::Reader>>,
}

async fn directory_gateway(
    runtime: &Arc<Runtime>,
    sockets: Sockets,
    hosts: AccountHosts,
    client: reqwest::Client,
) -> io::Result<Gateway> {
    let dir = runtime.root.join("v2");
    let signatures = Arc::new(Signatures::new(&dir));
    let cache = Mutex::new(None::<Arc<Frame>>);
    let source = runtime.clone();
    let child_loopback = hosts
        .claude
        .as_ref()
        .and(runtime.claude.as_ref())
        .map(|login| login.child_loopback());
    let pin = move || {
        let active = source.pin();
        let mut cache = cache.lock().unwrap();
        if let Some(f) = &*cache
            && Arc::ptr_eq(&f.generation, &active.generation)
        {
            return f.clone();
        }
        let mut frame = Frame::new(
            active.generation.clone(),
            Some(active.connections.clients.clone()),
        );
        frame.plugins = active.plugins.projection.clone();
        frame.subscriptions = subscriptions(&source, &active).map(Arc::new);
        if let Some(loopback) = child_loopback
            && let Some(provider) = active
                .generation
                .providers
                .get(moepie_core::accounts::claude::ID)
        {
            frame.claude_proxy = Some(Arc::new(claude::PinnedProxy {
                clients: active.connections.clients.clone(),
                provider: provider.clone(),
                loopback,
            }));
        }
        frame.signatures = Some(signatures.clone());
        let frame = Arc::new(frame);
        *cache = Some(frame.clone());
        frame
    };
    let mut services = Services::open(&dir, pin(), runtime.clock.clone()).await?;
    if hosts.quotas.is_some() {
        services.quotas = Arc::new(
            moepie_core::quotas::Store::open_in(
                &runtime.root,
                runtime.clock.now(),
                runtime.zone().clone(),
            )
            .await?,
        );
    }
    services.quota_ledger = Some(Arc::new(quotas::ledger::Local(runtime.root.clone())));
    services.quota_reader = hosts.quotas;
    services.accounts = hosts.routing;
    services.claude = hosts.claude;
    services.transport = Some(Arc::new(Transport::new(
        runtime.pin().connections.clients.clone(),
    )));
    Ok(Gateway::listen(pin, sockets, client, services))
}

pub(super) async fn finish(
    upstream: impl Future<Output = ()>,
    workers: impl Future<Output = io::Result<()>>,
    store: impl Future<Output = io::Result<()>>,
) -> io::Result<()> {
    let sockets = bounded("gateway upstream sockets", upstream).await;
    let tasks = bounded("gateway workers", workers)
        .await
        .and_then(std::convert::identity);
    store.await.and(tasks).and(sockets)
}

async fn bounded<T>(name: &'static str, work: impl Future<Output = T>) -> io::Result<T> {
    tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, name))
}
struct Probes {
    runtime: Arc<Runtime>,
    gateway: Gateway,
}
impl ProbeHost for Probes {
    fn due(&self, now: Timestamp, slots: usize) -> Vec<(String, Timestamp)> {
        self.gateway
            .services()
            .with(|t, _| t.claim_probes(now, slots))
    }
    fn cancel(&self, key: String, until: Timestamp) {
        self.gateway
            .services()
            .with(|t, _| t.cancel_probe(key, until));
    }
    async fn ask(&self, key: String) -> bool {
        let frame = self.runtime.pin();
        let (id, k) = key
            .split_once('#')
            .map_or((key.as_str(), None), |(id, key)| (id, Some(key)));
        let Some(p) = frame.generation.providers.get(id).filter(|p| p.enabled) else {
            return false;
        };
        let mut p = p.clone();
        if let Some(k) = k {
            p.keys.retain(|pk| pk.id == k);
            if p.keys.is_empty() {
                return false;
            }
        }
        Fetcher::new(&*frame.connections.clients)
            .fetch(&p, &frame.db, None, self.runtime.clock.now())
            .await
            .is_ok_and(|result| !result.live.asked.is_empty())
    }
    fn probed(&self, key: &str, until: Timestamp, success: bool, now: Timestamp) {
        self.gateway.probed(key, until, success, now);
    }
}
