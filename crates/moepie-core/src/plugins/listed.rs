//! Last-good provider facts. A single publisher owns this value. Readers
//! retain a complete immutable publication, including the host that answered.
mod disk;

use super::{
    Failure, Host, Init, Snapshot,
    projection::Projection,
    rpc::{self, Provider},
};
use crate::{clock::Clock, providers::ProviderSet};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::time::{Instant, sleep, timeout_at};

#[derive(Default)]
pub struct Published {
    pub providers: Vec<Provider>,
    /// IDs whose installed package could not load. Visible but never routed.
    pub unloaded: BTreeSet<String>,
    /// (provider, account), with an empty account for the provider-wide list.
    pub kept: BTreeSet<(String, String)>,
    host: Option<Arc<Snapshot>>,
}
fn live(host: &Snapshot) -> bool {
    host.rpc
        .as_ref()
        .is_none_or(|(channel, _)| !channel.retired())
}
impl Published {
    pub fn answered(&self) -> bool {
        self.host.as_deref().is_some_and(live)
    }

    pub fn serving(&self, id: &str) -> Option<(&Arc<Snapshot>, &Provider)> {
        if !self.answered() || self.unloaded.contains(id) {
            return None;
        }
        Some((
            self.host.as_ref()?,
            self.providers.iter().find(|p| p.id == id)?,
        ))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Ask(#[from] rpc::Error),
    #[error("could not publish plugin listing")]
    Publish(#[source] io::Error),
    #[error("plugin listing proxy policy changed")]
    Obsolete,
}

type Answer = Result<(Arc<Snapshot>, Vec<Provider>), rpc::Error>;
type Flight = Pin<Box<dyn Future<Output = Answer> + Send>>;

pub struct RoutePlan {
    pub root: PathBuf,
    pub clock: Arc<dyn Clock>,
    pub providers: Arc<ProviderSet>,
    pub global: rpc::ProxyPolicy,
    pub bridge: rpc::Bridge,
}

enum Routes {
    Plain(rpc::Proxies),
    Pinned(Arc<RoutePlan>),
}

impl Routes {
    async fn list(&self, host: &Snapshot) -> Result<Vec<Provider>, rpc::Error> {
        let timeout = || Instant::now() + Duration::from_secs(30);
        let plan = match self {
            Self::Plain(proxies) => return host.providers_via(proxies.clone(), timeout()).await,
            Self::Pinned(plan) => plan,
        };
        let (channel, _) = host.rpc.as_ref().ok_or(Failure::Stopped)?;
        channel.relays.open.get_or_init(|| plan.bridge);
        let rows = host
            .list(
                rpc::ListingRoutes {
                    inventory: true,
                    ..Default::default()
                },
                timeout(),
            )
            .await?;
        if !owners(&rows, host)
            || rows.iter().any(|p| {
                let mut keys = BTreeSet::new();
                p.accounts.iter().any(|a| {
                    a.key.split('#').next() != Some(p.id.as_str())
                        || a.binding.is_empty()
                        || !keys.insert(&a.key)
                })
            })
        {
            return Err(Failure::Protocol.into());
        }
        let plan = plan.clone();
        let routes = tokio::task::spawn_blocking(move || {
            let inventory = Arc::new(Published {
                providers: rows,
                ..Default::default()
            });
            Projection::listing_routes(
                inventory,
                (&plan.root, plan.clock.clone(), plan.clock.now()),
                &plan.providers,
                plan.global.clone(),
            )
        })
        .await
        .map_err(|_| Failure::Stopped)??;
        host.list(routes, timeout()).await
    }
}

fn owners(rows: &[Provider], host: &Snapshot) -> bool {
    let mut ids = BTreeSet::new();
    rows.iter().all(|p| {
        ids.insert(&p.id)
            && host.plugins.iter().any(|outcome| {
                outcome.ok && outcome.spec == p.spec && outcome.provides.contains(&p.id)
            })
    })
}

async fn ask(host: Host, routes: Routes) -> Answer {
    for delay in [0, 250, 500] {
        if delay > 0 {
            sleep(Duration::from_millis(delay)).await;
        }
        // Initialization has its own deadline. The listing budget starts only
        // once a generation is actually available.
        let result = async {
            let snapshot = Arc::new(host.get().await?);
            let rows = if snapshot.rpc.is_none() {
                Vec::new()
            } else {
                routes.list(&snapshot).await?
            };
            Ok((snapshot, rows))
        }
        .await;
        match result {
            Err(rpc::Error::Host(Failure::Timeout | Failure::Stopped))
            | Err(rpc::Error::Operation(super::ErrorCode::Cancelled)) => return result,
            Err(_) if delay != 500 => continue,
            _ => return result,
        }
    }
    unreachable!("last attempt returns its result")
}

pub struct Listed {
    file: PathBuf,
    stamp: Option<SystemTime>,
    active: BTreeSet<String>,
    current: Arc<Published>,
    pending: Option<Flight>,
    settled: bool,
}

impl Listed {
    pub fn new(root: &Path, init: &Init) -> Self {
        let mut listed = Self {
            file: root.join("plugin-providers.json"),
            stamp: None,
            active: BTreeSet::new(),
            current: Arc::default(),
            pending: None,
            settled: false,
        };
        listed.invalidate(init);
        listed
    }

    pub fn current(&self) -> Arc<Published> {
        self.current.clone()
    }

    /// The server's refresh loop polls finish alongside change and shutdown
    /// events. Dropping just the wait never restarts an ask or its backoff.
    pub fn start(&mut self, host: &Host, proxies: rpc::Proxies, end: Option<Instant>) -> bool {
        self.start_with(host, Routes::Plain(proxies), end)
    }

    pub fn start_routed(&mut self, host: &Host, routes: RoutePlan) -> bool {
        self.start_with(host, Routes::Pinned(Arc::new(routes)), None)
    }

    fn start_with(&mut self, host: &Host, routes: Routes, end: Option<Instant>) -> bool {
        if self.settled || self.pending.is_some() {
            return false;
        }
        let request = ask(host.clone(), routes);
        self.pending = Some(Box::pin(async move {
            if let Some(end) = end {
                if end <= Instant::now() {
                    return Err(Failure::Timeout.into());
                }
                timeout_at(end, request)
                    .await
                    .map_err(|_| Failure::Timeout)?
            } else {
                request.await
            }
        }));
        true
    }

    pub async fn finish(&mut self) -> Result<Arc<Published>, Error> {
        self.finish_when(|| true).await
    }

    pub async fn finish_when(
        &mut self,
        current: impl FnOnce() -> bool,
    ) -> Result<Arc<Published>, Error> {
        let flight = self
            .pending
            .as_mut()
            .ok_or(rpc::Error::Host(Failure::Stopped))?;
        let answer = flight.await;
        self.pending = None;
        let (host, providers) = answer?;
        if !current() {
            return Err(Error::Obsolete);
        }
        self.publish(host, providers).map_err(Error::Publish)?;
        Ok(self.current())
    }

    pub fn cancel_pending(&mut self) {
        self.pending = None;
    }

    pub fn settle(&mut self) {
        self.settled = true;
        self.pending = None;
    }

    /// A file written elsewhere can update the display during restart. A
    /// missing, older or damaged file must not erase a good in-memory list.
    pub fn invalidate(&mut self, init: &Init) {
        // The only future that can publish the previous epoch is destroyed
        // here. Dropping the RPC ticket sends abort. Host startup is independent.
        self.pending = None;
        self.active = init.plugins.iter().map(|p| p.spec.clone()).collect();
        let mut providers = match disk::read(&self.file, self.stamp) {
            Some((stamp, mut rows)) => {
                self.stamp = Some(stamp);
                let mut kept = BTreeSet::new();
                for row in &mut rows {
                    if let Some(old) = self
                        .current
                        .providers
                        .iter()
                        .find(|p| p.id == row.id && p.spec == row.spec)
                    {
                        retain_models(row, old, &mut kept);
                    }
                }
                let specs: BTreeSet<_> = rows.iter().map(|p| p.spec.clone()).collect();
                let ids: BTreeSet<_> = rows.iter().map(|p| p.id.clone()).collect();
                rows.extend(
                    self.current
                        .providers
                        .iter()
                        .filter(|p| !specs.contains(&p.spec) && !ids.contains(&p.id))
                        .cloned(),
                );
                rows
            }
            None => self.current.providers.clone(),
        };
        providers.retain(|p| {
            self.active.contains(&p.spec)
                && init
                    .prefer
                    .get(&p.id)
                    .is_none_or(|owner| owner == &p.spec || !self.active.contains(owner))
        });
        for provider in &mut providers {
            for slot in &mut provider.accounts {
                slot.binding.clear();
            }
        }
        self.current = Arc::new(Published {
            providers,
            ..Default::default()
        });
    }

    /// A failed cache write doesn't discard a valid RPC answer. The caller
    /// can still publish current() and surface the storage failure separately.
    fn publish(&mut self, host: Arc<Snapshot>, providers: Vec<Provider>) -> io::Result<()> {
        if !live(&host) {
            return Err(io::Error::other("retired plugin listing"));
        }
        let mut next = Published {
            providers,
            host: Some(host.clone()),
            ..Default::default()
        };
        if !owners(&next.providers, &host)
            || next
                .providers
                .iter()
                .any(|p| !self.active.contains(&p.spec))
        {
            return Err(io::Error::other("unexpected plugin provider owner"));
        }
        let ids: BTreeSet<_> = next.providers.iter().map(|p| p.id.clone()).collect();
        for p in &mut next.providers {
            if let Some(old) = self
                .current
                .providers
                .iter()
                .find(|row| row.spec == p.spec && row.id == p.id)
            {
                retain_models(p, old, &mut next.kept);
            }
        }
        for old in &self.current.providers {
            if self.active.contains(&old.spec)
                && !ids.contains(&old.id)
                && host
                    .plugins
                    .iter()
                    .any(|outcome| !outcome.ok && outcome.spec == old.spec)
            {
                let mut row = old.clone();
                for slot in &mut row.accounts {
                    slot.binding.clear();
                }
                next.unloaded.insert(row.id.clone());
                next.providers.push(row);
            }
        }
        self.current = Arc::new(next);
        self.stamp = Some(disk::save(&self.file, &self.current.providers)?);
        Ok(())
    }
}

fn retain_models(p: &mut Provider, old: &Provider, kept: &mut BTreeSet<(String, String)>) {
    let same_first = match (p.accounts.first(), old.accounts.first()) {
        (Some(a), Some(b)) => a.key == b.key && a.seat == b.seat && a.public == b.public,
        (None, None) => true,
        _ => false,
    };
    let previous: BTreeMap<_, _> = old.accounts.iter().map(|a| (&a.key, a)).collect();
    let keep_provider = p.fell_back && !old.fell_back && !old.models.is_empty() && same_first;
    let mut retained = BTreeSet::new();
    if keep_provider {
        p.fell_back = false;
        kept.insert((p.id.clone(), String::new()));
    }
    if keep_provider && p.accounts.len() <= 1 {
        p.models.clone_from(&old.models);
        if let Some(first) = p.accounts.first_mut() {
            first.fell_back = false;
            // A previously multi-seat list includes models exclusive to
            // other seats. Do not give those to the last remaining seat.
            if let Some(ids) = &old.accounts[0].models {
                p.models.retain(|m| ids.contains(&m.id));
            }
        }
        return;
    }
    for a in &mut p.accounts {
        if a.fell_back
            && let Some(last) = previous.get(&a.key)
            && a.seat == last.seat
            && a.public == last.public
            && !last.fell_back
        {
            let ids = last.models.clone().or_else(|| {
                (old.accounts.len() == 1 && !old.fell_back && !old.models.is_empty())
                    .then(|| old.models.iter().map(|m| m.id.clone()).collect())
            });
            if let Some(ids) = ids {
                retained.extend(ids.iter().cloned());
                a.models = Some(ids);
                a.fell_back = false;
                kept.insert((p.id.clone(), a.key.clone()));
            }
        }
    }
    if p.accounts.len() > 1 && (keep_provider || !retained.is_empty()) {
        // Each successful answer owns its definitions. Restore missing ones
        // only for a retained seat and drop unclaimed fallback defaults.
        let visible: BTreeSet<_> = p
            .accounts
            .iter()
            .filter_map(|a| a.models.as_ref())
            .flatten()
            .collect();
        if p.accounts.iter().all(|a| a.models.is_some()) {
            p.models.retain(|m| visible.contains(&m.id));
        }
        let known: BTreeSet<_> = p.models.iter().map(|m| m.id.clone()).collect();
        p.models.extend(
            old.models
                .iter()
                .filter(|m| retained.contains(&m.id) && !known.contains(&m.id))
                .cloned(),
        );
    }
}
