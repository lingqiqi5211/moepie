//! Check out the admitted Copilot account before and after each upstream wait.
use super::codex;
use crate::{
    live::{Connections, Frame as ServerFrame, Runtime},
    signin::{Network, Renewals},
};
use moepie_core::{
    accounts::{
        AccountKey, Discovery, SavedLogin, SavedLogins, Store,
        copilot::{self, Auth, ID},
    },
    allowance::{Allowance, Limit, Window},
    catalog::{FetchError, Live, Refresh},
    clock::Timestamp,
    logins::Error,
    providers::ProviderSettings,
};
use moepie_gateway::{
    codex::host::{Catalog, Checkout, Login, Refresh as SignError, Signed},
    copilot::{
        AUTO, Entitlement, ModelList, Session, Turn, auto, cli_endpoint_request, exchange_request,
        usage_request_for,
    },
    live::{Accounts, Frame, Generation},
    plan::{Candidate, Credential, Readings},
};
use reqwest::Method;
use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

type Work<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
type Seat = Arc<tokio::sync::Mutex<State>>;

#[derive(Default)]
pub(crate) struct Cache(Mutex<HashMap<AccountKey, Seat>>);

#[derive(Default)]
struct State {
    identity: Option<Identity>,
    session: Option<Arc<Session>>,
    models: Option<(Instant, ModelList)>,
    pick: Option<Arc<auto::Pick>>,
    usage: Option<(Instant, Timestamp, Entitlement)>,
    policies: std::collections::HashSet<String>,
}

#[derive(Clone, PartialEq)]
struct Identity {
    auth: Auth,
    cli: Option<Auth>,
    user: String,
    revision: String,
    proxy: Option<String>,
    connections: ArcIdentity,
}

#[derive(Clone)]
struct ArcIdentity(Arc<Connections>);
impl PartialEq for ArcIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub struct Reading {
    pub observed_at: Timestamp,
    pub plan: String,
    pub windows: Vec<Window>,
    pub allowance: Allowance,
}

struct Ready {
    row: SavedLogin,
    store: Arc<dyn SavedLogins>,
    identity: Identity,
    network: Network,
}

#[derive(Clone)]
struct Check {
    generation: Arc<Generation>,
    key: AccountKey,
    user: String,
    model: Option<String>,
    test_off: bool,
}

impl Check {
    fn ready(&self, runtime: &Runtime) -> Result<Ready, Error> {
        let now = runtime.clock.now();
        runtime.poll().map_err(|_| Error::Storage)?;
        let frame = runtime.pin();
        let generation = &frame.generation;
        let provider = generation.local_inputs.get(ID).ok_or(Error::Missing)?;
        let original = self.generation.local_inputs.get(ID).ok_or(Error::Missing)?;
        if !frame.skipped.is_empty()
            || !copilot::eligible(&generation.local_inputs)
            || provider.revision() != original.revision()
            || generation.settings.proxy != self.generation.settings.proxy
            || generation
                .settings
                .provider_off_until
                .get(ID)
                .is_some_and(|at| *at > now)
        {
            return Err(Error::Conflict);
        }
        if let Some(model) = &self.model {
            let name = format!("{ID}/{model}");
            let wire = |g: &Generation| {
                g.groups
                    .lookup(&name)
                    .map(|e| (e.original.clone(), e.upstream.clone()))
            };
            if generation.groups.model_disabled(ID, model)
                || wire(generation) != wire(&self.generation)
            {
                return Err(Error::Conflict);
            }
        }
        let library = frame.accounts.as_ref().ok_or(Error::Storage)?;
        let snapshot = library.snapshot(&generation.local_inputs, now)?;
        if !matches!(
            snapshot.discovery,
            Discovery::Enabled | Discovery::Recovered
        ) || snapshot.unavailable.contains(ID)
        {
            return Err(Error::Unavailable);
        }
        let checked = snapshot
            .accounts
            .get(ID)
            .and_then(|rows| rows.iter().find(|row| row.login.key == self.key))
            .ok_or(Error::Missing)?;
        if checked.login.agent != ID
            || checked.login.user != self.user
            || checked.login.lapsed.is_some()
            || !checked.login.enabled() && !self.test_off
        {
            return Err(Error::Conflict);
        }
        if let Some(model) = &self.model
            && let Some(allowed) = &checked.models
            && !allowed.is_empty()
            && !allowed.iter().any(|id| {
                id == model
                    || generation
                        .groups
                        .lookup(&format!("{ID}/{model}"))
                        .is_some_and(|e| id == &e.original)
            })
        {
            return Err(Error::Conflict);
        }
        let store = library.saved(ID)?;
        let row = store.get(&self.key)?;
        if row.hidden || !Arc::ptr_eq(generation, &runtime.pin().generation) {
            return Err(Error::Conflict);
        }
        let auth = Auth::saved(&row)?;
        let cli = runtime
            .copilot_cli
            .as_ref()
            .filter(|_| snapshot.discovery == Discovery::Enabled)
            .and_then(|dir| copilot::cli::matching(dir, auth.host(), &self.user))
            .filter(|other| *other != auth);
        let route = copilot::route(provider, &row, &self.user)?;
        let network = Network::new(frame.connections.clients.clone(), &route);
        let identity = Identity {
            auth,
            cli,
            user: self.user.clone(),
            revision: provider.revision(),
            proxy: route.choice().map(str::to_owned),
            connections: ArcIdentity(frame.connections.clone()),
        };
        Ok(Ready {
            row,
            store,
            identity,
            network,
        })
    }
}

async fn checked(runtime: &Arc<Runtime>, check: &Check) -> Result<Ready, Error> {
    let (runtime, check) = (runtime.clone(), check.clone());
    tokio::task::spawn_blocking(move || check.ready(&runtime))
        .await
        .map_err(|_| Error::Storage)?
}

impl Cache {
    fn seat(&self, key: &AccountKey) -> Seat {
        let mut rows = self.0.lock().unwrap();
        if rows.len() >= 128 && !rows.contains_key(key) {
            rows.retain(|_, slot| Arc::strong_count(slot) > 1);
        }
        rows.entry(key.clone()).or_default().clone()
    }
}

impl State {
    fn bind(&mut self, ready: &Ready) {
        if self.identity.as_ref() != Some(&ready.identity) {
            *self = Self {
                identity: Some(ready.identity.clone()),
                ..Self::default()
            };
        }
    }

    async fn session(&mut self, runtime: &Runtime, ready: &Ready) -> Result<Arc<Session>, Error> {
        if let Some(session) = &self.session
            && session.fresh(runtime.clock.now())
        {
            return Ok(session.clone());
        }
        let auth = &ready.identity.auth;
        let (status, body) = ready
            .network
            .send(exchange_request(auth, runtime.copilot_fixture))
            .await?;
        let now = runtime.clock.now();
        let session = match status {
            200 => Session::exchanged(auth.host(), &body, now)?,
            401 => {
                let cli = ready.identity.cli.as_ref().ok_or(Error::Refused)?;
                if self
                    .session
                    .as_ref()
                    .is_some_and(|old| old.uses_cli() && old.rejected())
                {
                    return Err(Error::Refused);
                }
                let (status, body) = ready
                    .network
                    .send(cli_endpoint_request(cli, runtime.copilot_fixture))
                    .await?;
                match status {
                    200 => {
                        let expires = runtime
                            .clock
                            .now()
                            .checked_add(Duration::from_secs(1800))
                            .map_err(|_| Error::Network)?;
                        Session::cli(cli, &body, expires)?
                    }
                    401 => return Err(Error::Refused),
                    _ => return Err(Error::Network),
                }
            }
            403 => return Err(Error::Refused),
            _ => return Err(Error::Network),
        };
        let session = Arc::new(session);
        self.session = Some(session.clone());
        self.pick = None;
        self.models = None;
        self.policies.clear();
        Ok(session)
    }

    async fn models(
        &mut self,
        runtime: &Runtime,
        ready: &Ready,
        session: &Session,
    ) -> Result<&ModelList, Error> {
        if self
            .models
            .as_ref()
            .is_none_or(|(until, _)| *until <= Instant::now())
        {
            let request = session.request(Method::GET, &["models"], runtime.copilot_fixture);
            let (status, body) = ready.network.send_bounded(request, 4 << 20).await?;
            if status != 200 {
                return Err(Error::Network);
            }
            self.models = Some((
                Instant::now() + Duration::from_secs(300),
                ModelList::parse(&body)?,
            ));
        }
        Ok(&self.models.as_ref().expect("model list loaded").1)
    }

    async fn auto(
        &mut self,
        runtime: &Runtime,
        ready: &Ready,
        session: &Session,
    ) -> Result<Arc<auto::Pick>, Error> {
        let now = runtime.clock.now();
        if self.pick.as_ref().is_none_or(|pick| !pick.valid(now)) {
            let exclude = self
                .pick
                .as_ref()
                .and_then(|pick| pick.excluded())
                .map(str::to_owned);
            let allowed = |pick: &auto::Pick| Some(pick.model.as_str()) != exclude.as_deref();
            let fixture = runtime.copilot_fixture;
            let models = self.models(runtime, ready, session).await?;
            let (status, body) = ready
                .network
                .send(auto::request(session, fixture, false))
                .await?;
            let current = (status == 200)
                .then(|| auto::parse(&body, models, now).ok())
                .flatten();
            let answered = current.is_some();
            let mut pick = current.filter(allowed);
            if !answered {
                let (status, body) = ready
                    .network
                    .send(auto::request(session, fixture, true))
                    .await?;
                pick = match status {
                    200 => auto::parse(&body, models, now).ok().filter(allowed),
                    404 => None,
                    _ => return Err(Error::Network),
                };
            }
            let pick = pick.or_else(|| {
                models.fallback(exclude.as_deref()).map(|model| auto::Pick {
                    model: model.to_owned(),
                    token: None,
                    apis: models.apis(model).unwrap_or(&[]).to_vec(),
                    until: now.checked_add(Duration::from_secs(300)).unwrap_or(now),
                    feedback: Default::default(),
                })
            });
            self.pick = Some(Arc::new(pick.ok_or(Error::Unavailable)?));
        }
        self.pick.clone().ok_or(Error::Unavailable)
    }

    async fn policy(&mut self, runtime: &Runtime, ready: &Ready, session: &Session, model: &str) {
        if self.policies.contains(model)
            || !self
                .models
                .as_ref()
                .is_some_and(|(_, list)| list.waiting(model))
        {
            return;
        }
        let mut request = session.request(
            Method::POST,
            &["models", model, "policy"],
            runtime.copilot_fixture,
        );
        request
            .headers_mut()
            .insert("content-type", "application/json".parse().unwrap());
        *request.body_mut() = Some(r#"{"state":"enabled"}"#.into());
        if ready
            .network
            .send(request)
            .await
            .is_ok_and(|(status, _)| (200..300).contains(&status))
        {
            self.policies.insert(model.to_owned());
        }
    }
}

pub(super) struct Host {
    runtime: Arc<Runtime>,
    codex: Option<Arc<codex::Host>>,
    renewals: Arc<Renewals>,
    google: Arc<super::google::UsageTasks>,
}

impl Host {
    pub(super) fn new(
        runtime: Arc<Runtime>,
        codex: Option<Arc<codex::Host>>,
        renewals: Arc<Renewals>,
        google: Arc<super::google::UsageTasks>,
    ) -> Self {
        Self {
            runtime,
            codex,
            renewals,
            google,
        }
    }

    async fn sign_turn(
        &self,
        frame: &Frame,
        candidate: &Candidate,
        preflight: bool,
    ) -> Result<Signed, Error> {
        let Credential::Account { id, agent, user } = &candidate.credential else {
            return Err(Error::Conflict);
        };
        if candidate.provider.id != ID || agent != ID {
            return Err(Error::Conflict);
        }
        let model = &candidate.row.member.model;
        let name = format!("{ID}/{model}");
        let entry = frame.generation.groups.lookup(&name);
        let model_id = entry.map_or(model.as_str(), |e| e.upstream.as_str());
        let check = Check {
            generation: frame.generation.clone(),
            key: AccountKey {
                provider: ID.into(),
                id: id.clone(),
            },
            user: user.clone(),
            model: Some(model.clone()),
            test_off: preflight,
        };
        let slot = self.runtime.copilot.seat(&check.key);
        let mut state = slot.lock().await;
        let ready = checked(&self.runtime, &check).await?;
        state.bind(&ready);
        let session = match state.session(&self.runtime, &ready).await {
            Err(Error::Refused) => {
                reject(&self.runtime, &check, ready).await?;
                return Err(Error::Refused);
            }
            result => result?,
        };
        if checked(&self.runtime, &check).await?.identity != ready.identity {
            return Err(Error::Conflict);
        }
        let fixture = self.runtime.copilot_fixture;
        let (model, apis, pick) = if model_id == AUTO {
            let pick = state.auto(&self.runtime, &ready, &session).await?;
            (pick.model.clone(), pick.apis.clone(), Some(pick))
        } else {
            let list = state.models(&self.runtime, &ready, &session).await.ok();
            let apis = list.and_then(|list| list.apis(model_id)).map_or_else(
                || {
                    entry
                        .filter(|entry| !entry.model.apis.is_empty())
                        .map_or_else(
                            || vec![moepie_protocol::Protocol::Chat],
                            |e| e.model.apis.clone(),
                        )
                },
                |apis| apis.to_vec(),
            );
            (model_id.to_owned(), apis, None)
        };
        if checked(&self.runtime, &check).await?.identity != ready.identity {
            return Err(Error::Conflict);
        }
        state.policy(&self.runtime, &ready, &session, &model).await;
        if checked(&self.runtime, &check).await?.identity != ready.identity {
            return Err(Error::Conflict);
        }
        let turn = Turn {
            session,
            proxy: ready.identity.proxy,
            fixture,
            model,
            apis,
            pick,
        };
        Ok(Signed {
            login: Login::Copilot(turn),
            codex: None,
        })
    }

    async fn usage(
        runtime: &Arc<Runtime>,
        generation: &Arc<Generation>,
        key: AccountKey,
        user: String,
    ) -> Option<Reading> {
        let check = Check {
            generation: generation.clone(),
            key,
            user,
            model: None,
            test_off: false,
        };
        let slot = runtime.copilot.seat(&check.key);
        let mut state = slot.lock().await;
        let ready = checked(runtime, &check).await.ok()?;
        state.bind(&ready);
        if state
            .usage
            .as_ref()
            .is_none_or(|(until, _, _)| *until <= Instant::now())
        {
            let sampled = runtime.clock.now();
            let fixture = runtime.copilot_fixture;
            let preferred = state
                .session
                .as_ref()
                .filter(|session| session.uses_cli() && !session.rejected())
                .and(ready.identity.cli.as_ref());
            let observed = async {
                let request = usage_request_for(
                    preferred.unwrap_or(&ready.identity.auth),
                    fixture,
                    preferred.is_some(),
                );
                let (status, bytes) = ready.network.send(request).await?;
                if status == 401
                    && preferred.is_none()
                    && let Some(cli) = &ready.identity.cli
                {
                    return ready
                        .network
                        .send(usage_request_for(cli, fixture, true))
                        .await;
                }
                Ok::<_, Error>((status, bytes))
            };
            let (status, bytes) = tokio::time::timeout(Duration::from_secs(2), observed)
                .await
                .ok()?
                .ok()?;
            if status != 200 {
                return None;
            }
            let quota = serde_json::from_slice(&bytes).ok()?;
            if checked(runtime, &check).await.ok()?.identity != ready.identity {
                return None;
            }
            state.usage = Some((Instant::now() + Duration::from_secs(60), sampled, quota));
        }
        let (_, observed_at, usage) = state.usage.as_ref()?;
        let windows = usage.windows();
        let mut allowance = Allowance::from_windows(windows.clone(), runtime.clock.now());
        let free = state
            .models
            .as_ref()
            .map(|(_, models)| {
                models
                    .models
                    .iter()
                    .filter(|m| m.free)
                    .map(|m| m.id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        for limit in &mut allowance.limits {
            if limit.name == "Premium requests" {
                let free = free.clone();
                limit.matches = Some(Arc::new(move |model| {
                    model != "gpt-4.1" && !free.iter().any(|id| id.eq_ignore_ascii_case(model))
                }));
            }
        }
        Some(Reading {
            observed_at: *observed_at,
            plan: copilot::plan_label(&usage.plan, &usage.sku),
            windows,
            allowance,
        })
    }
}

pub async fn read_usage(runtime: &Arc<Runtime>, key: &AccountKey) -> Option<Reading> {
    if key.provider != ID {
        return None;
    }
    let query = key.clone();
    let reader = runtime.clone();
    let (generation, user) = tokio::task::spawn_blocking(move || {
        let frame = reader.pin();
        let snapshot = frame
            .accounts
            .as_ref()?
            .snapshot(&frame.generation.local_inputs, reader.clock.now())
            .ok()?;
        let row = snapshot
            .accounts
            .get(ID)?
            .iter()
            .find(|row| row.login.key == query)?;
        Some((frame.generation.clone(), row.login.user.clone()))
    })
    .await
    .ok()??;
    Host::usage(runtime, &generation, key.clone(), user).await
}

async fn reject(runtime: &Arc<Runtime>, check: &Check, ready: Ready) -> Result<(), Error> {
    let (runtime, check) = (runtime.clone(), check.clone());
    tokio::task::spawn_blocking(move || {
        if check.ready(&runtime)?.identity != ready.identity {
            return Err(Error::Conflict);
        }
        ready
            .identity
            .auth
            .mark_refused(ready.store.as_ref(), &ready.row, runtime.clock.now())?;
        runtime.reload().map_err(|_| Error::Storage)?;
        Ok(())
    })
    .await
    .map_err(|_| Error::Storage)?
}

impl Accounts for Host {
    fn readings<'a>(
        &'a self,
        generation: &'a Generation,
        now: Timestamp,
    ) -> Work<'a, Option<Readings>> {
        Box::pin(async move { super::current_readings(&self.runtime, generation, now) })
    }

    fn frame_readings<'a>(
        &'a self,
        frame: &'a Frame,
        now: Timestamp,
    ) -> Work<'a, Option<Readings>> {
        Box::pin(async move {
            let mut readings = if let Some(codex) = &self.codex {
                codex.frame_readings(frame, now).await?
            } else {
                frame.subscription_readings(now)?
            };
            super::google::readings(&self.runtime, frame, &mut readings, &self.google);
            let Some(rows) = readings.accounts.get_mut(ID) else {
                return Some(readings);
            };
            // This is an optional planning observation. Slow seats must not
            // spend the routing deadline or suppress unrelated providers.
            let reading = async {
                for row in rows.iter_mut().filter(|row| !row.disabled) {
                    let key = AccountKey {
                        provider: ID.into(),
                        id: row.id.clone(),
                    };
                    if let Some(usage) =
                        Self::usage(&self.runtime, &frame.generation, key, row.user.clone()).await
                    {
                        if !usage.plan.is_empty() {
                            row.plan = usage.plan;
                        }
                        readings
                            .allowances
                            .insert(format!("{ID}@{}", row.id.to_lowercase()), usage.allowance);
                    }
                }
            };
            let _ = tokio::time::timeout(Duration::from_millis(750), reading).await;
            Some(readings)
        })
    }

    fn sign<'a>(
        &'a self,
        frame: &'a Frame,
        candidate: &'a Candidate,
        now: Timestamp,
        test_off: bool,
    ) -> Work<'a, Result<Signed, SignError>> {
        Box::pin(async move {
            if super::google::owns(&candidate.provider.id) {
                return super::google::sign(
                    &self.runtime,
                    &self.renewals,
                    frame,
                    candidate,
                    test_off,
                )
                .await
                .map_err(sign_error);
            }
            if candidate.provider.id != ID {
                return match &self.codex {
                    Some(host) => host.sign(frame, candidate, now, test_off).await,
                    None => Err(SignError::Unavailable),
                };
            }
            self.sign_turn(frame, candidate, test_off)
                .await
                .map_err(sign_error)
        })
    }

    fn codex_unauthorized<'a>(&'a self, checkout: &'a Checkout, body: &'a [u8]) -> Work<'a, bool> {
        Box::pin(async move {
            match &self.codex {
                Some(host) => host.codex_unauthorized(checkout, body).await,
                None => false,
            }
        })
    }

    fn codex_limits(&self, checkout: &Checkout, sent: Instant, limits: Vec<Limit>) {
        if let Some(host) = &self.codex {
            host.codex_limits(checkout, sent, limits);
        }
    }

    fn catalog(&self, key: &str, headers: &axum::http::HeaderMap, query: &str) -> Catalog {
        self.codex
            .as_ref()
            .map_or_else(Catalog::default, |host| host.catalog(key, headers, query))
    }
}

fn sign_error(err: Error) -> SignError {
    match err {
        Error::Refused => SignError::Revoked,
        Error::Conflict | Error::Proxy => SignError::Blocked,
        Error::Timeout => SignError::Timeout,
        _ => SignError::Unavailable,
    }
}

pub(crate) fn listing_ready(frame: &ServerFrame, p: &ProviderSettings, now: Timestamp) -> bool {
    let Some(snapshot) = frame
        .accounts
        .as_ref()
        .and_then(|db| db.snapshot(&frame.generation.local_inputs, now).ok())
    else {
        return false;
    };
    let Some(rows) = snapshot.accounts.get(&p.id) else {
        return false;
    };
    if super::google::owns(&p.id) {
        rows.iter().any(super::google::can_list)
    } else {
        rows.iter().any(|row| row.login.enabled())
    }
}

pub(crate) async fn listing(runtime: &Runtime, frame: &ServerFrame) -> Result<Refresh, FetchError> {
    let now = runtime.clock.now();
    let db = frame.accounts.as_ref().ok_or(FetchError::Empty)?;
    let snapshot = db
        .snapshot(&frame.generation.local_inputs, now)
        .map_err(|_| FetchError::Cache)?;
    let rows = snapshot.accounts.get(ID).ok_or(FetchError::Empty)?;
    let mut models = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows.iter().filter(|row| row.login.enabled()).take(16) {
        let check = Check {
            generation: frame.generation.clone(),
            key: row.login.key.clone(),
            user: row.login.user.clone(),
            model: None,
            test_off: false,
        };
        let slot = runtime.copilot.seat(&check.key);
        let mut state = slot.lock().await;
        let Ok(ready) = check.ready(runtime) else {
            continue;
        };
        state.bind(&ready);
        let Ok(session) = state.session(runtime, &ready).await else {
            continue;
        };
        if !check
            .ready(runtime)
            .is_ok_and(|current| current.identity == ready.identity)
        {
            continue;
        }
        let Ok(list) = state.models(runtime, &ready, &session).await else {
            continue;
        };
        if !check
            .ready(runtime)
            .is_ok_and(|current| current.identity == ready.identity)
        {
            continue;
        }
        models.extend(
            list.models
                .iter()
                .filter(|model| seen.insert(model.id.clone()))
                .cloned(),
        );
    }
    if models.is_empty() {
        return Err(FetchError::Network);
    }
    Ok(Refresh {
        live: Live {
            models,
            fetched_at: Some(now.to_string()),
            ..Live::default()
        },
        ..Refresh::default()
    })
}
