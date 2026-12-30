use super::{
    Network, Operation, blocking,
    codex::{ChatGpt, Reason, RouteScope},
    lock,
};
use crate::live::{Frame, Runtime};
use moepie_core::{
    accounts::{
        AccountKey, Discovery, Error as StoreError, SavedLogin, SavedLogins, Store, antigravity,
        gemini,
    },
    clock::Timestamp,
    logins::{Error, Observed, Secret, proxy::Route, rotation_lock},
};
use serde_json::value::RawValue;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time::timeout};

pub struct Credential {
    pub observed: Observed,
    pub access: Secret,
}
pub enum Material {
    Auth {
        auth: Box<RawValue>,
        plan: Option<String>,
    },
    Antigravity(antigravity::Renewed),
}
pub struct Rotation {
    pub material: Material,
    pub credential: Credential,
}
/// Pure local inspection must reject revoked, held, access-only or otherwise
/// ineligible records. Bind one adapter per provider to the shared host.
pub trait Refresh: Send + Sync {
    fn chatgpt(&self) -> Option<&ChatGpt> {
        None
    }
    fn inspect(&self, row: &SavedLogin) -> Result<Credential, Error>;
    fn refresh<'a>(&'a self, network: &'a Network, row: &'a SavedLogin) -> Operation<'a, Rotation>;
}
type ResultToken = Result<Arc<Credential>, Error>;
type Key = (AccountKey, Observed);

pub(super) struct Request {
    pub target: Key,
    pub reason: Reason,
    pub scope: Option<RouteScope>,
}

#[derive(Default)]
struct Flights {
    closed: bool,
    pending: HashMap<Key, watch::Receiver<Option<ResultToken>>>,
}
/// One coordinator per runtime. Entries are removed on completion, including
/// failures. A canceled waiter never owns the worker or its persistence step.
pub struct Renewals {
    runtime: Arc<Runtime>,
    adapters: HashMap<String, Arc<dyn Refresh>>,
    flights: Mutex<Flights>,
    wait: Duration,
}
impl Renewals {
    pub fn new(runtime: Arc<Runtime>, adapters: HashMap<String, Arc<dyn Refresh>>) -> Arc<Self> {
        Self::with_wait(runtime, adapters, Duration::from_secs(60))
    }
    #[doc(hidden)]
    pub fn with_wait(
        runtime: Arc<Runtime>,
        adapters: HashMap<String, Arc<dyn Refresh>>,
        wait: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            runtime,
            adapters,
            flights: Mutex::default(),
            wait,
        })
    }
    pub async fn renew(self: &Arc<Self>, key: AccountKey, observed: Observed) -> ResultToken {
        self.renew_for(key, observed, Reason::Expiry).await
    }
    pub async fn renew_for(
        self: &Arc<Self>,
        key: AccountKey,
        observed: Observed,
        reason: Reason,
    ) -> ResultToken {
        self.request((key, observed), reason, None).await
    }

    pub(crate) async fn renew_for_admission(
        self: &Arc<Self>,
        key: AccountKey,
        observed: Observed,
        reason: Reason,
        scope: RouteScope,
    ) -> ResultToken {
        self.request((key, observed), reason, Some(scope)).await
    }

    async fn request(
        self: &Arc<Self>,
        key: Key,
        reason: Reason,
        scope: Option<RouteScope>,
    ) -> ResultToken {
        let mut receiver = self.subscribe(key, reason, scope)?;
        receiver
            .wait_for(Option::is_some)
            .await
            .map_err(|_| Error::Unavailable)?
            .clone()
            .ok_or(Error::Unavailable)?
    }
    fn subscribe(
        self: &Arc<Self>,
        key: Key,
        reason: Reason,
        scope: Option<RouteScope>,
    ) -> Result<watch::Receiver<Option<ResultToken>>, Error> {
        let mut flights = lock(&self.flights);
        if flights.closed {
            return Err(Error::Unavailable);
        }
        if let Some(receiver) = flights.pending.get(&key) {
            return Ok(receiver.clone());
        }
        if flights.pending.len() >= 128 {
            return Err(Error::Busy);
        }
        let adapter = self
            .adapters
            .get(&key.0.provider)
            .cloned()
            .ok_or(Error::Unavailable)?;
        let (send, receiver) = watch::channel(None);
        flights.pending.insert(key.clone(), receiver.clone());
        let host = self.clone();
        tokio::spawn(async move {
            let rt = host.runtime.clone();
            let wait = host.wait;
            let request = Request {
                target: key.clone(),
                reason,
                scope,
            };
            let result = tokio::spawn(rotate(rt, adapter, request, wait))
                .await
                .unwrap_or(Err(Error::Unavailable));
            let mut flights = lock(&host.flights);
            flights.pending.remove(&key);
            send.send_replace(Some(result));
        });
        Ok(receiver)
    }
    pub async fn shutdown(&self) {
        let receivers = {
            let mut flights = lock(&self.flights);
            flights.closed = true;
            flights.pending.values().cloned().collect::<Vec<_>>()
        };
        for mut rx in receivers {
            let _ = rx.wait_for(Option::is_some).await;
        }
    }
}

struct Checkout {
    handle: Arc<dyn SavedLogins>,
    row: SavedLogin,
    discovery: Discovery,
    frame: Arc<Frame>,
}
fn checkout(rt: &Runtime, key: &AccountKey) -> Result<Checkout, Error> {
    rt.reload().map_err(|_| Error::Storage)?;
    let frame = rt.pin();
    let providers = &frame.generation.local_inputs;
    providers.get(&key.provider).ok_or(Error::Conflict)?;
    let now = rt.clock.now();
    if (key.provider == antigravity::ID && !super::antigravity::available(&frame, now))
        || (key.provider == gemini::ID && !super::gemini::available(&frame, now))
    {
        return Err(Error::Conflict);
    }
    let store = frame.accounts.as_ref().ok_or(Error::Storage)?;
    let before = store.snapshot(providers, now)?;
    if !matches!(before.discovery, Discovery::Enabled | Discovery::Recovered) {
        return Err(Error::Storage);
    }
    let handle = store.saved(&key.provider)?;
    let row = handle.get(key)?;
    let after = store.snapshot(providers, now)?;
    if !Arc::ptr_eq(&before, &after)
        || !frame.same_local_accounts(&rt.pin())
        || row.login.key != *key
        || row.hidden
    {
        return Err(Error::Conflict);
    }
    Ok(Checkout {
        handle,
        row,
        discovery: before.discovery,
        frame,
    })
}

async fn rotate(
    rt: Arc<Runtime>,
    adapter: Arc<dyn Refresh>,
    request: Request,
    wait: Duration,
) -> ResultToken {
    if let Some(chatgpt) = adapter.chatgpt() {
        let root = rt.root.clone();
        let guard = blocking(move || rotation_lock(&root, wait)).await?;
        return chatgpt.rotate(rt, guard, request).await;
    }
    let (key, observed) = request.target;
    let runtime = rt.clone();
    let (guard, previous) = blocking(move || {
        let guard = rotation_lock(&runtime.root, wait)?;
        let previous = checkout(&runtime, &key)?;
        Ok((guard, previous))
    })
    .await?;
    let current = adapter.inspect(&previous.row)?;
    if current.observed.seat != observed.seat {
        return Err(Error::Conflict);
    }
    if current.observed != observed {
        return Ok(Arc::new(current));
    }
    let frame = &previous.frame;
    let provider = frame
        .generation
        .providers
        .get(&previous.row.login.key.provider)
        .ok_or(Error::Conflict)?;
    let route = Route::choose(provider, Some(&previous.row.login.user), None)?;
    let network = Network::new(frame.connections.clients.clone(), &route);
    let rotation = adapter.refresh(&network, &previous.row);
    let result = if previous.row.login.key.provider == antigravity::ID {
        // agy's bounded runner owns process termination and home cleanup.
        rotation.await?
    } else {
        timeout(Duration::from_secs(45), rotation)
            .await
            .map_err(|_| Error::Timeout)??
    };
    if result.credential.observed.seat != observed.seat {
        return Err(Error::Conflict);
    }
    let now = rt.clock.now();
    blocking(move || {
        let _guard = guard;
        persist(&rt, &previous, &result, now, adapter.as_ref())?;
        Ok(Arc::new(result.credential))
    })
    .await
}

fn persist(
    rt: &Runtime,
    old: &Checkout,
    result: &Rotation,
    now: Timestamp,
    adapter: &dyn Refresh,
) -> Result<(), Error> {
    let write = |c: &Checkout| match &result.material {
        Material::Auth { auth, plan } => c.handle.renew(&c.row, auth, plan.as_deref(), now),
        Material::Antigravity(next) => c.handle.renew_antigravity(&c.row, next, now),
    };
    match write(old) {
        Err(StoreError::Conflict) if old.discovery == Discovery::Enabled => {}
        other => return other.map_err(Error::from),
    }
    // The same Runtime owns the immutable directory. Re-pin only for a write
    // conflict, never to spend the credential a second time.
    let fresh = checkout(rt, &old.row.login.key)?;
    if fresh.discovery != Discovery::Enabled
        || fresh.row.login.key != old.row.login.key
        || fresh.row.login.agent != old.row.login.agent
        || fresh.row.record.get() != old.row.record.get()
        || adapter.inspect(&fresh.row)?.observed.seat != result.credential.observed.seat
    {
        return Err(Error::Conflict);
    }
    write(&fresh).map_err(Error::from)
}
