//! Sign an admitted Google account and read its private Code Assist metadata.
mod listing;
mod metadata;
#[cfg(test)]
#[path = "../../../../tests/unit-rust/tests/assembly/google_quota_renewal.rs"]
mod quota_renewal_test;
mod usage;
pub(crate) use listing::listing;
pub(super) use usage::UsageTasks;

use crate::{
    live::{Connections, Frame as Active, Runtime},
    signin::{Network, Renewals},
};
use metadata::Info;
use moepie_core::{
    accounts::{
        Account, AccountKey, Discovery, Mode, SavedLogin, Store,
        antigravity::{self, Saved, Track, quota},
        gemini, google_project,
    },
    catalog::{FetchError, Live},
    clock::Timestamp,
    logins::{Error, Observed, proxy::Route},
};
use moepie_gateway::{
    codex::host::{Login, Signed},
    live::{Frame, Generation, ReadingScope},
    plan::{Candidate, Credential, Readings},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

pub(crate) fn owns(id: &str) -> bool {
    matches!(id, gemini::ID | antigravity::ID)
}

pub(super) fn can_list(account: &Account) -> bool {
    account.login.enabled() && account.mode == Mode::Proxy
}

#[derive(Default)]
pub(crate) struct Cache {
    seats: Mutex<HashMap<AccountKey, Seat>>,
    // Explicit account reads borrow the running service's refresh coordinator.
    // A standalone runtime cannot start an exchange or keep a service alive.
    renewals: Mutex<std::sync::Weak<Renewals>>,
}
type Seat = Arc<SeatState>;

#[derive(Default)]
struct SeatState {
    sample: Mutex<Option<Sample>>,
    listing: Mutex<Option<listing::Observation>>,
    window: Mutex<Option<usage::Window>>,
    usage: Arc<tokio::sync::Mutex<Option<Instant>>>,
}

impl Cache {
    pub(super) fn attach(&self, host: &Arc<Renewals>) {
        *self.renewals.lock().unwrap() = Arc::downgrade(host);
    }

    fn seat(&self, key: &AccountKey) -> Seat {
        let mut rows = self.seats.lock().unwrap();
        if rows.len() >= 128 && !rows.contains_key(key) {
            rows.retain(|_, row| Arc::strong_count(row) > 1 || row.has_window());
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum SampleFor {
    Models,
    Usage,
    Cached,
    Refresh,
}

impl SeatState {
    fn cached(&self, ready: &Ready, purpose: SampleFor) -> Option<Arc<Info>> {
        self.sample
            .lock()
            .unwrap()
            .as_ref()
            .filter(|sample| {
                sample.record.get() == ready.row.record.get()
                    && sample.revision == ready.revision
                    && Arc::ptr_eq(&sample.connections, &ready.connections)
                    && (purpose == SampleFor::Cached
                        || sample.fetched.elapsed() < Duration::from_secs(60))
                    && (purpose == SampleFor::Models || sample.usage)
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

const REFRESH_LEAD: Duration = Duration::from_secs(120);

struct Token {
    access: String,
    observed: Observed,
    grant: Option<Observed>,
    live: bool,
    fresh: bool,
    unified: Option<antigravity::Token>,
}

impl Token {
    fn checkout(row: &SavedLogin, now: Timestamp) -> Result<(Self, String), Error> {
        let horizon = now.checked_add(REFRESH_LEAD).unwrap_or(Timestamp::MAX);
        let (token, fallback) = if row.login.agent == gemini::ID {
            let auth = gemini::Auth::saved(row)?;
            let observed = auth.observed(&row.login.user)?;
            let live = auth.live_at(now);
            (
                Self {
                    fresh: auth.live_at(horizon),
                    access: auth.access_token,
                    grant: Observed::new(observed.seat.clone(), auth.refresh_token.as_bytes()).ok(),
                    observed,
                    live,
                    unified: None,
                },
                auth.project,
            )
        } else {
            let saved = Saved::read(row)?;
            let (token, project) = saved.for_gateway(row, now)?;
            let observed = token.observed()?;
            let grant = Self {
                access: token.auth().access_token.clone(),
                grant: Observed::new(observed.seat.clone(), token.auth().refresh_token.as_bytes())
                    .ok(),
                observed,
                fresh: token.live_at(horizon),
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
            let prefs = &active.settings.preferences;
            let old = &self.generation.settings.preferences;
            let own = prefs.original(id, model);
            if active.groups.model_disabled(id, model)
                || old.original(id, model) != own
                || old.model_wires.get(&name) != prefs.model_wires.get(&name)
                || old.model_wires.get(&format!("{id}/*"))
                    != prefs.model_wires.get(&format!("{id}/*"))
                || current.map(|e| (&e.original, &e.upstream))
                    != prior.map(|e| (&e.original, &e.upstream))
                || account.models.as_ref().is_some_and(|ids| {
                    !ids.is_empty() && !ids.iter().any(|m| m == model || m == own)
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
            || !frame.same_local_accounts(&rt.pin())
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

    // Refresh once before sending. A newly issued grant only needs to be live,
    // even when the issuer gives it a lifetime shorter than the lead time.
    async fn before_send(
        &self,
        rt: &Runtime,
        ready: Ready,
        renewals: Option<&Arc<Renewals>>,
    ) -> Result<Ready, Error> {
        if ready.token.fresh || (self.test_off && ready.token.live) {
            return Ok(ready);
        }
        if self.test_off {
            return Err(Error::Conflict);
        }
        let host = renewals.ok_or(Error::Unavailable)?;
        let renewed = host.renew(self.key.clone(), ready.token.observed).await?;
        let after = self.ready(rt)?;
        if after.token.observed != renewed.observed
            || after.project != ready.project
            || !Arc::ptr_eq(&after.connections, &ready.connections)
        {
            return Err(Error::Conflict);
        }
        if !after.token.live {
            return Err(Error::Refused);
        }
        Ok(after)
    }

    fn unchanged(&self, rt: &Runtime, ready: &Ready) -> bool {
        self.ready(rt).is_ok_and(|after| ready.unchanged(&after))
    }

    fn verify_usage(&self, rt: &Runtime, before: &Ready) -> Result<(), Error> {
        let after = self.ready(rt)?;
        before.verify_usage(
            &after,
            std::ptr::eq(self.generation, rt.pin().generation.as_ref()),
        )
    }
}

impl Ready {
    fn unchanged(&self, after: &Self) -> bool {
        after.token.live
            && after.row.record.get() == self.row.record.get()
            && Arc::ptr_eq(&after.connections, &self.connections)
    }

    fn verify_usage(&self, after: &Self, same_generation: bool) -> Result<(), Error> {
        if self.unchanged(after) {
            return Ok(());
        }
        // Matching account IDs and names are insufficient: a login may have
        // been replaced with a different grant while the request was in flight.
        if same_generation
            && after.token.live
            && self.token.grant.is_some()
            && self.token.grant == after.token.grant
            && self.token.unified.is_some() == after.token.unified.is_some()
            && self.token.observed != after.token.observed
            && self.project == after.project
            && self.proxy == after.proxy
            && self.revision == after.revision
            && Arc::ptr_eq(&self.connections, &after.connections)
        {
            return Err(Error::Busy);
        }
        Err(Error::Conflict)
    }
}

async fn load(
    rt: &Runtime,
    check: &Check<'_>,
    ready: &Ready,
    purpose: SampleFor,
) -> Result<(Arc<Info>, bool), Error> {
    if !ready.token.live {
        return Err(Error::Unavailable);
    }
    let seat = rt.google.seat(check.key);
    if purpose != SampleFor::Refresh
        && let Some(info) = seat.cached(ready, purpose)
    {
        return Ok((info, false));
    }
    let with_usage = purpose != SampleFor::Models;
    let result = metadata::load(rt, ready, with_usage).await;
    if with_usage {
        check.verify_usage(rt, ready)?;
    } else if !check.unchanged(rt, ready) {
        return Err(Error::Conflict);
    }
    let info = Arc::new(result?);
    if with_usage || seat.cached(ready, SampleFor::Usage).is_none() {
        *seat.sample.lock().unwrap() = Some(Sample {
            record: ready.row.record.clone(),
            revision: ready.revision.clone(),
            connections: ready.connections.clone(),
            fetched: Instant::now(),
            info: info.clone(),
            usage: with_usage,
        });
    }
    Ok((info, true))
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
    let ready = check
        .before_send(rt, check.ready(rt)?, Some(renewals))
        .await?;
    let (info, _) = load(rt, &check, &ready, SampleFor::Models).await?;
    if !check.unchanged(rt, &ready) {
        return Err(Error::Conflict);
    }
    let prefs = &frame.generation.settings.preferences;
    let original = prefs.original(agent, model);
    let unified = ready.token.unified.is_some();
    // Subscription tiers only affect discovery. Resolve any fixed thinking
    // level before a wire override can rename the selected variant.
    let (variant, tier) = if agent == antigravity::ID {
        let picked = antigravity::models::pick(&info.experiences, original, &c.row.member.effort)
            .ok_or(Error::Missing)?;
        (
            picked.model.id.clone(),
            picked.fixed_level(&info.experiences).map(str::to_owned),
        )
    } else {
        (
            info.wires
                .get(original)
                .map_or(original, String::as_str)
                .to_owned(),
            None,
        )
    };
    let wire = prefs.upstream_as(agent, model, &variant);
    Ok(Signed {
        login: Login::Google {
            id: id.clone(),
            token: ready.token.access,
            project: info.project.id.clone(),
            user_agent: moepie_gateway::code_assist::user_agent(agent, &wire),
            unified,
            variant,
            wire,
            tier,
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
    pub(super) sampled: bool,
}

pub(super) async fn usage(
    rt: &Runtime,
    generation: &Generation,
    key: &AccountKey,
    user: &str,
    mode: moepie_gateway::own::quotas::Request,
) -> Result<Option<Reading>, Error> {
    use moepie_gateway::own::quotas::Request;
    let check = Check {
        generation,
        key,
        user,
        model: None,
        test_off: false,
    };
    let ready = check.ready(rt)?;
    if matches!(mode, Request::AfterQuota)
        && !std::ptr::eq(generation, rt.pin().generation.as_ref())
    {
        return Ok(None);
    }
    let (ready, info, sampled) = if matches!(mode, Request::Cached) {
        let Some(info) = rt.google.seat(key).cached(&ready, SampleFor::Cached) else {
            return Ok(None);
        };
        (ready, info, false)
    } else {
        let host = rt.google.renewals.lock().unwrap().upgrade();
        let ready = check.before_send(rt, ready, host.as_ref()).await?;
        let purpose = if mode.forced() {
            SampleFor::Refresh
        } else {
            SampleFor::Usage
        };
        let (info, sampled) = load(rt, &check, &ready, purpose).await?;
        (ready, info, sampled)
    };
    check.verify_usage(rt, &ready)?;
    Ok(Some(Reading {
        observed_at: info.observed_at,
        plan: info.project.plan.clone(),
        windows: info.windows.clone(),
        sampled,
    }))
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
    usage(
        rt,
        &active.generation,
        key,
        &row.login.user,
        moepie_gateway::own::quotas::Request::Live,
    )
    .await
    .ok()
    .flatten()
}

pub(super) fn readings(
    rt: &Arc<Runtime>,
    frame: &Frame,
    readings: &mut Readings,
    tasks: &UsageTasks,
    scope: ReadingScope<'_>,
) {
    use moepie_gateway::own::quotas::Request;
    let mode = Request::automatic(frame);
    let purpose = match mode {
        Request::Cached => SampleFor::Cached,
        _ => SampleFor::Usage,
    };
    for id in [gemini::ID, antigravity::ID] {
        if !scope.wants(id) {
            continue;
        }
        let Some(rows) = readings.accounts.get_mut(id) else {
            continue;
        };
        let aliases = frame
            .generation
            .settings
            .preferences
            .model_ids
            .iter()
            .filter_map(|(key, original)| {
                let (provider, alias) = key.split_once('/')?;
                (provider == id).then(|| (alias.to_owned(), original.trim().to_owned()))
            })
            .collect::<BTreeMap<_, _>>();
        for row in rows
            .iter_mut()
            .filter(|row| !row.disabled && scope.allows_account(id, &row.id))
            .take(16)
        {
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
            let seat = rt.google.seat(&key);
            let window = seat.window(&ready);
            if !ready.token.live {
                continue;
            }
            if let Some(info) = seat.cached(&ready, purpose) {
                if !info.project.plan.is_empty() {
                    row.plan.clone_from(&info.project.plan);
                }
                if id == antigravity::ID && !info.experiences.is_empty() {
                    row.listed = Some(
                        info.models
                            .iter()
                            .map(|m| m.id.clone())
                            .chain(info.experiences.iter().map(|v| v.model.id.clone()))
                            .collect(),
                    );
                }
                let mut allowance = quota::allowance(&info.windows, &aliases);
                allowance.window_scope = Some(window);
                readings
                    .allowances
                    .insert(format!("{id}@{}", row.id.to_lowercase()), allowance);
            } else if matches!(mode, Request::Live)
                && ready.token.fresh
                && let Ok(mut flight) = seat.usage.clone().try_lock_owned()
                && flight.is_none_or(|last| last.elapsed() >= Duration::from_secs(15))
            {
                *flight = Some(Instant::now());
                let (runtime, generation, user) =
                    (rt.clone(), frame.generation.clone(), row.user.clone());
                tasks.spawn(async move {
                    let _flight = flight;
                    let check = Check {
                        generation: &generation,
                        key: &key,
                        user: &user,
                        model: None,
                        test_off: false,
                    };
                    let _ = load(&runtime, &check, &ready, SampleFor::Usage).await;
                });
            }
        }
    }
}
