//! Plugin publications feed the same assembly transaction as provider settings.
//! Only a serving runtime owns a host. Opening a settings directory starts none.
use crate::{live::Runtime, outbound::Clients};
use moepie_core::plugins::environment::Environment;
use moepie_core::{
    clock::{Clock, Timestamp},
    gateway_settings::Inputs,
    plugins::{listed::Published, projection::Projection, rpc},
    providers::{ProviderSet, ProviderSettings},
};
use std::{
    collections::HashSet,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};
use tokio::sync::{Notify, watch};

mod login;
mod worker;
pub use login::{Login, LoginError, LoginPage, LoginTarget};

#[derive(Default)]
pub(crate) struct Directory {
    current: watch::Sender<Option<Arc<Publication>>>,
    environment: OnceLock<Environment>,
    address: watch::Sender<Option<String>>,
}

struct Publication {
    rows: Arc<Published>,
    origin: worker::Origin,
}

#[derive(Clone)]
pub(crate) struct View {
    observed: watch::Receiver<Option<Arc<Publication>>>,
    publication: Option<Arc<Publication>>,
    pub projection: Option<Arc<Projection>>,
    configured: Arc<ListingConfig>,
}

struct ListingConfig {
    providers: Arc<ProviderSet>,
    revisions: OnceLock<Vec<String>>,
}

impl ListingConfig {
    fn revisions(&self) -> &[String] {
        self.revisions.get_or_init(|| {
            self.providers
                .providers
                .iter()
                .map(ProviderSettings::revision)
                .collect()
        })
    }
}

impl Runtime {
    /// Opt in before serving. Embedders supply an isolated cache, child
    /// environment and optional explicit MAGPIE_BUN. No ambient fallback.
    pub fn configure_plugins(
        &self,
        cache: PathBuf,
        vars: Vec<(OsString, OsString)>,
    ) -> io::Result<()> {
        let env = Environment {
            root: self.root.clone(),
            cache,
            vars,
        };
        self.plugins
            .environment
            .set(env)
            .map_err(|_| io::Error::other("plugin environment already configured"))
    }
}

pub(crate) struct Serving {
    runtime: Arc<Runtime>,
    stop: watch::Sender<bool>,
    task: tokio::task::JoinHandle<io::Result<()>>,
}

impl Serving {
    pub fn start(
        runtime: Arc<Runtime>,
        wake: Arc<Notify>,
        client: reqwest::Client,
    ) -> Option<Self> {
        let env = runtime.plugins.environment.get()?.clone();
        // A reused runtime must not start a host on its previous listener.
        runtime.plugins.address.send_replace(None);
        let (stop, signal) = watch::channel(false);
        let task = tokio::spawn(worker::listen(runtime.clone(), env, client, wake, signal));
        Some(Self {
            runtime,
            stop,
            task,
        })
    }

    pub fn stop(&self) {
        self.stop.send_replace(true);
        self.runtime.plugins.current.send_replace(None);
    }

    pub async fn finish(self) -> io::Result<()> {
        self.task
            .await
            .map_err(|_| io::Error::other("plugin worker failed"))?
    }
}

impl Directory {
    pub(crate) async fn listening(&self) -> watch::Receiver<Option<String>> {
        let mut address = self.address.subscribe();
        // This directory owns the sender for the entire wait.
        let _ = address.wait_for(Option::is_some).await;
        address
    }

    fn serves(&self, expected: Option<&str>) -> bool {
        expected.is_some() && self.address.borrow().as_deref() == expected
    }

    pub(crate) fn bound(&self, address: String) {
        self.address.send_if_modified(|current| {
            if current.as_ref() == Some(&address) {
                return false;
            }
            *current = Some(address);
            true
        });
    }

    pub(crate) fn project(
        &self,
        data: &mut Inputs,
        configured: Arc<ProviderSet>,
        (root, clock, now): (&Path, &Arc<dyn Clock>, Timestamp),
        clients: &Arc<Clients>,
    ) -> View {
        let mut observed = self.current.subscribe();
        // Never keep the watch read guard across a disk read.
        let publication = observed.borrow_and_update().clone();
        let configured = Arc::new(ListingConfig {
            providers: configured,
            revisions: OnceLock::new(),
        });
        let projection = publication.as_ref().map(|publication| {
            let clients = clients.clone();
            let policy: rpc::ProxySource = Arc::new(move || {
                let clients = clients.clone();
                Box::pin(async move {
                    clients.ready_plugin_proxy().await;
                    clients.plugin_proxy_policy()
                })
            });
            Projection::build(
                publication.rows.clone(),
                (root, clock.clone(), now),
                &mut data.providers,
                &mut data.listings,
                Some(policy),
            )
        });
        View {
            observed,
            publication,
            projection,
            configured,
        }
    }
}

impl View {
    pub(crate) fn checkin_current(&self, runtime: &Runtime) -> io::Result<bool> {
        let Some(publication) = &self.publication else {
            return Ok(false);
        };
        Ok(publication.origin.current(&runtime.plugins)? && !self.changed())
    }

    pub(crate) fn changed(&self) -> bool {
        self.observed.has_changed().unwrap_or(false)
    }

    pub(crate) fn groups(&self, signed_in: &mut HashSet<String>, deadline: &mut Option<Timestamp>) {
        let Some(directory) = &self.projection else {
            return;
        };
        let accounts = directory.accounts();
        for id in directory.providers() {
            signed_in.remove(id);
            if accounts
                .and_then(|s| s.accounts.get(id))
                .is_some_and(|pool| !pool.is_empty())
            {
                signed_in.insert(id.to_owned());
            }
        }
        if let Some(at) = accounts.and_then(|s| s.next_change) {
            *deadline = Some(deadline.map_or(at, |existing| existing.min(at)));
        }
    }
}
