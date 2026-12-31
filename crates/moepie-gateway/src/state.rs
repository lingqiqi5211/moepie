use crate::{Sockets, history, vendor};
use crate::{
    affinity::Affinity,
    classify::Classifier,
    live::{Accounts, Frame},
    run::billing::Billing,
    trace::Trace,
};
use moepie_core::{
    access::Identity,
    clock::{Clock, SystemClock, Timestamp},
    outage::{OutageStore, RestTable, Served},
    providers::GatewayConfig,
    routes::{Scheduler, admission::Admission},
};
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::{io, path::Path, sync::Mutex};

// Also used by continuation handles. Never key durable listener state by
// a catalog address, a mutable provider label or a plaintext credential.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Credential {
    pub provider: String,
    key: [u8; 32],
}
impl Credential {
    pub fn new(id: &str, key: &[u8], url: &reqwest::Url) -> Self {
        // Url already canonicalizes the scheme, host, default port and path.
        // Count and generation share the configured Messages endpoint.
        let endpoint = url.as_str().split(['?', '#']).next().unwrap_or_default();
        let endpoint = endpoint.strip_suffix("/count_tokens").unwrap_or(endpoint);
        Self {
            provider: id.to_owned(),
            key: Sha256::new()
                .chain_update(Sha256::digest(key))
                .chain_update(endpoint.as_bytes())
                .finalize()
                .into(),
        }
    }
}

pub(super) struct Listener {
    pub services: Services,
    pub compactions: Mutex<crate::codex::compact::Failures>,
    pub codex_images: Arc<crate::codex::images::Images>,
    pub scheduler: Mutex<Scheduler>,
    pub admission: Admission,
    pub trace: Trace,
    pub classifier: Classifier,
    pub retry: Mutex<crate::retry::Table>,
    pub threads: Mutex<crate::retry::resume::Threads>,
    pub instance: String,
    pub health: crate::run::offline::Health,
    pub learned: vendor::Learned,
    pub history: history::History,
    pub recall: crate::recall::Recall,
    pub zen_sessions: crate::zen_free::Sessions,
}

#[derive(Clone)]
pub struct Gateway {
    pub(super) source: Arc<dyn Fn() -> Arc<Frame> + Send + Sync>,
    pub(super) backend: crate::codex::backend::Entry,
    /// Per-request client name supplied by the caller guard when attached.
    pub(super) caller: Arc<str>,
    pub(super) claude_probe: bool,
    /// Original API entry when a local adapter delegates to Chat.
    pub(super) endpoint: &'static str,
    pub(super) hostname: Arc<str>,
    pub(super) trail: Arc<str>,
    pub(super) relay: Arc<axum::http::HeaderMap>,
    pub(super) identity: Option<Arc<Identity>>,
    pub(super) reader: Option<crate::body::Reader>,
    pub(super) client: Client,
    pub(super) post: fn(&Client, reqwest::Url) -> reqwest::RequestBuilder,
    pub(super) listener: Arc<Listener>,
    pub(super) sockets: Sockets,
}

impl Gateway {
    pub(super) fn new(config: GatewayConfig, sockets: Sockets, client: Client) -> Self {
        let frame = Arc::new(Frame::explicit(config));
        Self::listen(
            move || frame.clone(),
            sockets,
            client,
            Services::memory(Arc::new(SystemClock)),
        )
    }
    pub fn listen(
        source: impl Fn() -> Arc<Frame> + Send + Sync + 'static,
        sockets: Sockets,
        client: Client,
        services: Services,
    ) -> Self {
        let clock = services.clock.clone();
        Self {
            source: Arc::new(source),
            backend: Default::default(),
            caller: "api".into(),
            claude_probe: false,
            endpoint: "",
            hostname: "".into(),
            trail: "".into(),
            relay: Default::default(),
            identity: None,
            client,
            reader: None,
            post: Client::post,
            sockets,
            listener: Arc::new(Listener {
                services,
                compactions: Default::default(),
                codex_images: Default::default(),
                scheduler: Default::default(),
                admission: Admission::new(tokio::time::Instant::now),
                trace: Trace::new(clock.clone()),
                classifier: Classifier::new(clock),
                retry: Default::default(),
                threads: Default::default(),
                instance: crate::run::peer::instance(),
                health: Default::default(),
                learned: Default::default(),
                history: Default::default(),
                recall: Default::default(),
                zen_sessions: Default::default(),
            }),
        }
    }
    /// Listener-local first hop, supplied by the host at assembly.
    pub fn with_hostname(mut self, hostname: &str) -> Self {
        self.hostname = hostname.into();
        self
    }
    pub(super) fn caller_key(&self) -> &str {
        self.identity.as_ref().map_or("", |who| who.key_id.as_str())
    }
    pub(super) fn pin(&self) -> Arc<Frame> {
        (self.source)()
    }
    pub fn authenticated(&self, who: Arc<Identity>) -> Self {
        Self {
            identity: Some(who),
            ..self.clone()
        }
    }
    pub fn services(&self) -> &Services {
        &self.listener.services
    }
    pub fn trace(&self) -> &Trace {
        &self.listener.trace
    }
    pub fn admission(&self) -> &Admission {
        &self.listener.admission
    }
    pub fn probed(&self, key: &str, until: Timestamp, ok: bool, now: Timestamp) {
        self.services().with(|rests, _| {
            if rests.probed(key, until, ok, now) {
                self.listener.scheduler.lock().unwrap().unsink(key, true);
            }
        });
    }
}

enum Tables {
    Memory(Box<Mutex<(RestTable, Served)>>),
    Disk(OutageStore),
}
pub struct Services {
    pub clock: Arc<dyn Clock>,
    pub accounts: Option<Arc<dyn Accounts>>,
    pub quotas: Arc<moepie_core::quotas::Store>,
    pub quota_reader: Option<Arc<dyn crate::own::quotas::Reader>>,
    pub quota_ledger: Option<Arc<dyn moepie_core::quotas::windows::Ledger>>,
    pub(crate) peer_quotas: crate::own::quotas::peer::Cache,
    pub(crate) subscription_reads: crate::own::wire::SubscriptionReads,
    #[doc(hidden)]
    pub claude: Option<Arc<dyn crate::claude_bridge::Host>>,
    pub affinity: Affinity,
    /// The host supplies one upstream socket pool per listening gateway.
    pub transport: Option<Arc<crate::codex::Transport>>,
    pub(super) root: Option<std::path::PathBuf>,
    pub(super) billing: Option<Billing>,
    tables: Tables,
}
impl Services {
    pub fn memory(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            accounts: None,
            quotas: Default::default(),
            quota_reader: None,
            quota_ledger: None,
            peer_quotas: Default::default(),
            subscription_reads: Default::default(),
            claude: None,
            affinity: Default::default(),
            transport: None,
            root: None,
            billing: None,
            tables: Tables::Memory(Default::default()),
        }
    }
    pub async fn open(root: &Path, frame: Arc<Frame>, clock: Arc<dyn Clock>) -> io::Result<Self> {
        let now = clock.now();
        let dir = root.to_owned();
        let (rests, served, billing) = tokio::task::spawn_blocking(move || {
            let mut rests = RestTable::default();
            let mut served = Served::default();
            rests.load(
                &dir,
                |key| {
                    let (id, k) = key
                        .split_once('#')
                        .map_or((key, None), |(id, k)| (id, Some(k)));
                    frame
                        .generation
                        .providers
                        .get(id)
                        .is_some_and(|p| k.is_none_or(|k| p.keys.iter().any(|pk| pk.id == k)))
                },
                now,
            )?;
            served.load(&dir, now)?;
            Ok::<_, io::Error>((rests, served, Billing::open(&dir)?))
        })
        .await??;
        let timer = clock.clone();
        Ok(Self {
            clock,
            accounts: None,
            quotas: Default::default(),
            quota_reader: None,
            quota_ledger: None,
            peer_quotas: Default::default(),
            subscription_reads: Default::default(),
            claude: None,
            affinity: Affinity::open(root.join("affinity.json"), now.as_millisecond()).await,
            transport: None,
            root: Some(root.to_owned()),
            billing: Some(billing),
            tables: Tables::Disk(OutageStore::new(root, rests, served, move || timer.now())),
        })
    }
    pub fn with<R>(&self, f: impl FnOnce(&mut RestTable, &mut Served) -> R) -> R {
        match &self.tables {
            Tables::Memory(t) => {
                let (r, s) = &mut *t.lock().unwrap();
                f(r, s)
            }
            Tables::Disk(t) => t.with(f),
        }
    }
    /// Finish the reads admitted while the subscription hosts are still running.
    pub async fn drain_subscription_reads(&self) {
        self.subscription_reads.drain().await;
    }

    pub async fn shutdown(&self) -> io::Result<()> {
        // Independent writers. A blocked file must not prevent either of
        // the other writers from receiving its final save request.
        let save = async {
            let (affinity, quotas, ledger, outage) = tokio::join!(
                self.affinity.flush(),
                self.quotas.shutdown(),
                async {
                    match &self.billing {
                        Some(b) => b.shutdown().await,
                        None => Ok(()),
                    }
                },
                async {
                    match &self.tables {
                        Tables::Disk(t) => t.shutdown().await,
                        Tables::Memory(_) => Ok(()),
                    }
                }
            );
            affinity.and(ledger).and(outage).and(quotas)
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), save)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "gateway storage shutdown"))?
    }
}
