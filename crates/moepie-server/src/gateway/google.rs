//! Sign an admitted Google account and read its private Code Assist metadata.
mod metadata;

use crate::{
    live::{Connections, Frame as Active, Runtime},
    signin::{Network, Renewals},
};
use metadata::Info;
use moepie_core::{
    accounts::{
        AccountKey, Discovery, Mode, SavedLogin, Store,
        antigravity::{self, Saved, Track, quota},
        gemini, google_project,
    },
    catalog::{FetchError, Live, Refresh},
    clock::Timestamp,
    logins::{Error, Observed, proxy::Route},
};
use moepie_gateway::{
    codex::host::{Login, Signed},
    live::{Frame, Generation},
    plan::{Candidate, Credential, Readings},
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

pub(crate) fn owns(id: &str) -> bool {
    matches!(id, gemini::ID | antigravity::ID)
}

#[derive(Default)]
pub(crate) struct Cache(Mutex<HashMap<AccountKey, Seat>>);
type Seat = Arc<SeatState>;

#[derive(Default)]
struct SeatState {
    sample: Mutex<Option<Sample>>,
    usage: Arc<tokio::sync::Mutex<Option<Instant>>>,
}

impl Cache {
    fn seat(&self, key: &AccountKey) -> Seat {
        let mut rows = self.0.lock().unwrap();
        if rows.len() >= 128 && !rows.contains_key(key) {
            rows.retain(|_, row| Arc::strong_count(row) > 1);
        }
        rows.entry(key.clone()).or_default().clone()
    }
}

struct Sample {
    record: Box<serde_json::value::RawValue>,
    revision: String,
    connections: Arc<Connections>,
    fetched: Instant,
    info: Arc<Info>,
    usage: bool,
}

impl SeatState {
    fn cached(&self, ready: &Ready, usage: bool) -> Option<Arc<Info>> {
        self.sample
            .lock()
            .unwrap()
            .as_ref()
            .filter(|sample| {
                sample.record.get() == ready.row.record.get()
                    && sample.revision == ready.revision
                    && Arc::ptr_eq(&sample.connections, &ready.connections)
                    && sample.fetched.elapsed() < Duration::from_secs(60)
                    && (!usage || sample.usage)
            })
            .map(|sample| sample.info.clone())
    }
}

struct Ready {
    row: SavedLogin,
    revision: String,
    connections: Arc<Connections>,
    proxy: Option<String>,
    network: Network,
    token: Token,
    project: String,
}

struct Token {
    access: String,
    observed: Observed,
    live: bool,
    unified: Option<antigravity::Token>,
}

impl Token {
    fn checkout(row: &SavedLogin, now: Timestamp) -> Result<(Self, String), Error> {
        let (token, fallback) = if row.login.agent == gemini::ID {
            let auth = gemini::Auth::saved(row)?;
            let observed = auth.observed(&row.login.user)?;
            let live = auth.live_at(now);
            (
                Self {
                    access: auth.access_token,
                    observed,
                    live,
                    unified: None,
                },
                auth.project,
            )
        } else {
            let saved = Saved::read(row)?;
            let (token, project) = saved.for_gateway(row, now)?;
            let grant = Self {
                access: token.auth().access_token.clone(),
                observed: token.observed()?,
                live: token.live_at(now),
                unified: (token.track() == Track::Unified).then_some(token),
            };
            (grant, project)
        };
        Ok((
            token,
            google_project::saved(row, &fallback).map_err(|_| Error::Storage)?,
        ))
    }
}

struct Check<'a> {
    generation: &'a Generation,
    key: &'a AccountKey,
    user: &'a str,
    model: Option<&'a str>,
    test_off: bool,
}

impl Check<'_> {
    fn ready(&self, rt: &Runtime) -> Result<Ready, Error> {
        rt.poll().map_err(|_| Error::Storage)?;
        let frame = rt.pin();
        let now = rt.clock.now();
        let id = self.key.provider.as_str();
        let active = &frame.generation;
        let p = active.local_inputs.get(id).ok_or(Error::Conflict)?;
        let original = self
            .generation
            .local_inputs
            .get(id)
            .ok_or(Error::Conflict)?;
        let eligible = if id == gemini::ID {
            gemini::eligible(&active.local_inputs)
        } else {
            antigravity::eligible(&active.local_inputs)
        };
        if !owns(id)
            || !eligible
            || !frame.skipped.is_empty()
            || p.revision() != original.revision()
            || active.settings.proxy != self.generation.settings.proxy
            || active
                .settings
                .provider_off_until
                .get(id)
                .is_some_and(|at| *at > now)
        {
            return Err(Error::Conflict);
        }
        let store = frame.accounts.as_ref().ok_or(Error::Storage)?;
        let snapshot = store.snapshot(&active.local_inputs, now)?;
        if !matches!(
            snapshot.discovery,
            Discovery::Enabled | Discovery::Recovered
        ) || snapshot.unavailable.contains(id)
        {
            return Err(Error::Unavailable);
        }
        let account = snapshot
            .accounts
            .get(id)
            .and_then(|rows| rows.iter().find(|a| a.login.key == *self.key))
            .ok_or(Error::Missing)?;
        let login = &account.login;
        if login.agent != id
            || login.user != self.user
            || login.lapsed.is_some()
            || account.mode != Mode::Proxy
            || !login.enabled() && !self.test_off
        {
            return Err(Error::Conflict);
        }
        if let Some(model) = self.model {
            let name = format!("{id}/{model}");
            let current = active.groups.lookup(&name);
            let prior = self.generation.groups.lookup(&name);
            if active.groups.model_disabled(id, model)
                || current.map(|e| (&e.original, &e.upstream))
                    != prior.map(|e| (&e.original, &e.upstream))
                || account.models.as_ref().is_some_and(|ids| {
                    !ids.is_empty()
                        && !ids
                            .iter()
                            .any(|m| m == model || current.is_some_and(|e| m == &e.original))
                })
            {
                return Err(Error::Conflict);
            }
        }
        let row = store.saved(id)?.get(self.key)?;
        let after = store.snapshot(&active.local_inputs, now)?;
        if row.hidden
            || row.login.user != self.user
            || !Arc::ptr_eq(&after, &snapshot)
            || !Arc::ptr_eq(&frame, &rt.pin())
        {
            return Err(Error::Conflict);
        }
        let (token, project) = Token::checkout(&row, now)?;
        let route = Route::choose(p, Some(self.user), None)?;
        Ok(Ready {
            row,
            token,
            project,
            revision: p.revision(),
            connections: frame.connections.clone(),
            proxy: route.choice().map(str::to_owned),
            network: Network::new(frame.connections.clients.clone(), &route),
        })
    }

    fn unchanged(&self, rt: &Runtime, ready: &Ready) -> bool {
        self.ready(rt).is_ok_and(|after| {
            after.token.live
                && after.row.record.get() == ready.row.record.get()
                && Arc::ptr_eq(&after.connections, &ready.connections)
        })
    }
}

async fn load(
    rt: &Runtime,
    check: &Check<'_>,
    ready: &Ready,
    with_usage: bool,
) -> Result<Arc<Info>, Error> {
    if !ready.token.live {
        return Err(Error::Unavailable);
    }
    let seat = rt.google.seat(check.key);
    if let Some(info) = seat.cached(ready, with_usage) {
        return Ok(info);
    }
    let info = Arc::new(metadata::load(rt, ready, with_usage).await?);
    if !check.unchanged(rt, ready) {
        return Err(Error::Conflict);
    }
    if with_usage || seat.cached(ready, true).is_none() {
        *seat.sample.lock().unwrap() = Some(Sample {
            record: ready.row.record.clone(),
            revision: ready.revision.clone(),
            connections: ready.connections.clone(),
            fetched: Instant::now(),
            info: info.clone(),
            usage: with_usage,
        });
    }
    Ok(info)
}

pub(crate) async fn sign(
    rt: &Runtime,
    renewals: &Arc<Renewals>,
    frame: &Frame,
    c: &Candidate,
    test_off: bool,
) -> Result<Signed, Error> {
    let Credential::Account { id, agent, user } = &c.credential else {
        return Err(Error::Conflict);
    };
    if *agent != c.provider.id || !owns(agent) {
        return Err(Error::Conflict);
    }
    let key = AccountKey {
        provider: agent.clone(),
        id: id.clone(),
    };
    let model = &c.row.member.model;
    let check = Check {
        generation: &frame.generation,
        key: &key,
        user,
        model: Some(model),
        test_off,
    };
    let mut ready = check.ready(rt)?;
    if !ready.token.live {
        if test_off {
            return Err(Error::Conflict);
        }
        renewals.renew(key.clone(), ready.token.observed).await?;
        ready = check.ready(rt)?;
        if !ready.token.live {
            return Err(Error::Refused);
        }
    }
    let info = load(rt, &check, &ready, false).await?;
    if !check.unchanged(rt, &ready) {
        return Err(Error::Conflict);
    }
    let name = format!("{agent}/{model}");
    let original = frame
        .generation
        .groups
        .lookup(&name)
        .map_or(model.as_str(), |e| e.upstream.as_str());
    let unified = ready.token.unified.is_some();
    let wire = if unified {
        antigravity::models::pick(&info.experiences, original, &c.row.member.effort)
            .ok_or(Error::Missing)?
            .model
            .id
            .clone()
    } else {
        info.wires
            .get(original)
            .map_or(original, String::as_str)
            .to_owned()
    };
    Ok(Signed {
        login: Login::Google {
            id: id.clone(),
            token: ready.token.access,
            project: info.project.id.clone(),
            user_agent: moepie_gateway::code_assist::user_agent(agent, &wire),
            unified,
            wire,
            tier: info.project.tier.clone(),
            prompt_as_written: c
                .provider
                .transport
                .get("promptAsWritten")
                .is_some_and(|v| v.get() == "true"),
            proxy: ready.proxy,
            loopback: rt.google_fixture,
        },
        codex: None,
    })
}

/// Private project and OAuth data are omitted from the accounts readout.
#[derive(Clone)]
pub struct Reading {
    pub observed_at: Timestamp,
    pub plan: String,
    pub windows: Vec<quota::Window>,
}

async fn usage(
    rt: &Runtime,
    generation: &Generation,
    key: &AccountKey,
    user: &str,
) -> Option<Reading> {
    let check = Check {
        generation,
        key,
        user,
        model: None,
        test_off: false,
    };
    let ready = check.ready(rt).ok()?;
    let info = load(rt, &check, &ready, true).await.ok()?;
    check.unchanged(rt, &ready).then(|| Reading {
        observed_at: info.observed_at,
        plan: info.project.plan.clone(),
        windows: info.windows.clone(),
    })
}

pub async fn read_usage(rt: &Runtime, key: &AccountKey) -> Option<Reading> {
    if !owns(&key.provider) {
        return None;
    }
    let active = rt.pin();
    let now = rt.clock.now();
    let rows = active
        .accounts
        .as_ref()?
        .snapshot(&active.generation.local_inputs, now)
        .ok()?;
    let row = rows
        .accounts
        .get(&key.provider)?
        .iter()
        .find(|a| a.login.key == *key)?;
    usage(rt, &active.generation, key, &row.login.user).await
}

pub(crate) fn readings(rt: &Arc<Runtime>, frame: &Frame, readings: &mut Readings) {
    for id in [gemini::ID, antigravity::ID] {
        let Some(rows) = readings.accounts.get_mut(id) else {
            continue;
        };
        let aliases = frame
            .generation
            .groups
            .entries()
            .iter()
            .filter(|e| e.entry.provider == id)
            .map(|e| (e.entry.model.id.clone(), e.entry.original.clone()))
            .collect::<BTreeMap<_, _>>();
        for row in rows.iter_mut().filter(|row| !row.disabled).take(16) {
            let key = AccountKey {
                provider: id.into(),
                id: row.id.clone(),
            };
            let check = Check {
                generation: &frame.generation,
                key: &key,
                user: &row.user,
                model: None,
                test_off: false,
            };
            let Ok(ready) = check.ready(rt) else {
                continue;
            };
            if !ready.token.live {
                continue;
            }
            let seat = rt.google.seat(&key);
            if let Some(info) = seat.cached(&ready, true) {
                if !info.project.plan.is_empty() {
                    row.plan.clone_from(&info.project.plan);
                }
                if ready.token.unified.is_some() {
                    row.listed = Some(info.models.iter().map(|m| m.id.clone()).collect());
                }
                readings.allowances.insert(
                    format!("{id}@{}", row.id.to_lowercase()),
                    quota::allowance(&info.windows, &aliases),
                );
            } else if let Ok(mut flight) = seat.usage.clone().try_lock_owned()
                && flight.is_none_or(|last| last.elapsed() >= Duration::from_secs(15))
            {
                *flight = Some(Instant::now());
                let (runtime, generation, user) =
                    (rt.clone(), frame.generation.clone(), row.user.clone());
                tokio::spawn(async move {
                    let _flight = flight;
                    let check = Check {
                        generation: &generation,
                        key: &key,
                        user: &user,
                        model: None,
                        test_off: false,
                    };
                    let _ = load(&runtime, &check, &ready, true).await;
                });
            }
        }
    }
}

pub(crate) async fn listing(rt: &Runtime, frame: &Active, id: &str) -> Result<Refresh, FetchError> {
    let now = rt.clock.now();
    let library = frame.accounts.as_ref().ok_or(FetchError::Empty)?;
    let snapshot = library
        .snapshot(&frame.generation.local_inputs, now)
        .map_err(|_| FetchError::Cache)?;
    let rows = snapshot.accounts.get(id).ok_or(FetchError::Empty)?;
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for account in rows
        .iter()
        .filter(|a| a.login.enabled() && a.mode == Mode::Proxy)
        .take(16)
    {
        let check = Check {
            generation: &frame.generation,
            key: &account.login.key,
            user: &account.login.user,
            model: None,
            test_off: false,
        };
        if let Ok(ready) = check.ready(rt)
            && let Ok(info) = load(rt, &check, &ready, false).await
            && check.unchanged(rt, &ready)
        {
            models.extend(
                info.models
                    .iter()
                    .filter(|m| seen.insert(m.id.clone()))
                    .cloned(),
            );
        }
    }
    if models.is_empty() {
        return Err(FetchError::Empty);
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
