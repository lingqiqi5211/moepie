//! Account-scoped, opt-in work. Every spend is authorized again after the
//! read-only vendor calls and reserved on disk before the first POST.
use super::{Authorized, Host, Ready, RoutePolicy, blocking, platform, quota};
use moepie_core::{
    accounts::{
        Discovery, Store,
        codex::{
            ID,
            maintenance::{
                self, Journal, Redeem, ResetOutcome, ResetReason, ResetRequest, Settings, WarmState,
            },
        },
    },
    catalog::{Entry, Kind},
    clock::Timestamp,
    logins::Error,
};
use moepie_gateway::{
    codex::{host::GENERIC_PROMPT, limits, reset, upstream},
    live::Frame,
    plan::Candidate,
};
use reqwest::{Method, Request, header};
use std::{future::Future, sync::Arc, time::Duration};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{Instant, timeout_at},
};

const MINUTE: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_SEATS: usize = 256;

pub(in crate::gateway) struct Worker {
    stop: watch::Sender<()>,
    task: JoinHandle<()>,
}

impl Worker {
    pub(in crate::gateway) fn start(host: Arc<Host>) -> Self {
        let (stop, signal) = watch::channel(());
        let task = tokio::spawn(host.maintain(signal));
        Self { stop, task }
    }

    pub(in crate::gateway) async fn stop(self) -> Result<(), tokio::task::JoinError> {
        drop(self.stop);
        self.task.await
    }
}

struct Sweep {
    warm: bool,
    expiring: bool,
    previous: Timestamp,
}

type Stop = watch::Receiver<()>;

fn stopping(stop: Option<&Stop>) -> bool {
    stop.is_some_and(|signal| signal.has_changed().unwrap_or(true))
}

async fn until_stop<T>(work: impl Future<Output = T>, stop: Option<Stop>) -> Result<T, Error> {
    if let Some(mut signal) = stop {
        tokio::select! { biased;
            _ = signal.changed() => Err(Error::Unavailable),
            result = work => Ok(result),
        }
    } else {
        Ok(work.await)
    }
}

async fn send(
    ready: &Ready,
    request: Request,
    deadline: Instant,
    stop: Option<Stop>,
) -> Result<(u16, Vec<u8>), Error> {
    until_stop(timeout_at(deadline, ready.network.send(request)), stop)
        .await?
        .map_err(|_| Error::Timeout)?
}

fn endpoint(path: &str) -> String {
    let base = moepie_protocol::vendor::CODEX_BASE.trim_end_matches("/codex");
    format!("{base}{path}")
}

fn storage(_: std::io::Error) -> Error {
    Error::Storage
}

impl Host {
    async fn maintain(self: Arc<Self>, mut stop: Stop) {
        let start = Instant::now();
        let mut warm = start + 2 * MINUTE;
        let mut expiring = start + 3 * MINUTE;
        let mut previous = self.runtime.clock.now();
        let mut beat = tokio::time::interval_at(warm, MINUTE);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! { biased;
                _ = stop.changed() => break,
                _ = beat.tick() => (),
            }
            let now = Instant::now();
            let wall = self.runtime.clock.now();
            let warm_due = now >= warm;
            let expiring_due = now >= expiring;
            if warm_due {
                warm = now + 5 * MINUTE;
            }
            if expiring_due {
                expiring = now + 5 * MINUTE;
            }
            let rows = self
                .maintenance_rows(Sweep {
                    warm: warm_due,
                    expiring: expiring_due,
                    previous,
                })
                .await;
            previous = wall;
            let Ok(rows) = rows else {
                continue;
            };
            let end = Instant::now() + 2 * MINUTE;
            for (ask, warm_due) in rows {
                if stopping(Some(&stop)) || Instant::now() >= end {
                    break;
                }
                let _ = self
                    .maintenance_pass(
                        &ask,
                        warm_due,
                        expiring_due.then_some((now, wall)),
                        Some(stop.clone()),
                    )
                    .await;
            }
        }
    }

    async fn maintenance_rows(
        &self,
        Sweep {
            warm,
            expiring,
            previous,
        }: Sweep,
    ) -> Result<Vec<(Authorized, bool)>, Error> {
        let rt = self.runtime.clone();
        blocking(move || {
            let settings = Settings::read(&rt.root).map_err(storage)?;
            rt.poll().map_err(|_| Error::Storage)?;
            let frame = rt.pin();
            let g = &frame.generation;
            let now = rt.clock.now();
            let Some(provider) = g
                .providers
                .get(ID)
                .filter(|_| super::codex::eligible(&g.providers))
            else {
                return Ok(vec![]);
            };
            if !frame.skipped.is_empty()
                || g.settings
                    .provider_off_until
                    .get(ID)
                    .is_some_and(|at| *at > now)
            {
                return Ok(vec![]);
            }
            let snapshot = frame
                .accounts
                .as_ref()
                .ok_or(Error::Storage)?
                .snapshot(&g.local_inputs, now)?;
            if !matches!(
                snapshot.discovery,
                Discovery::Enabled | Discovery::Recovered
            ) || snapshot.unavailable.contains(ID)
            {
                return Ok(vec![]);
            }
            let policy = Arc::new(RoutePolicy::new(g, provider));
            let rows = snapshot
                .accounts
                .get(ID)
                .into_iter()
                .flatten()
                .filter_map(|row| {
                    let login = &row.login;
                    let warms = if warm {
                        settings.warms(&login.user)
                    } else {
                        settings.daily_start_passed(&login.user, rt.zone(), previous, now)
                    };
                    if !login.enabled()
                        || login.agent != ID
                        || login.lapsed.is_some()
                        || !(warms
                            || expiring && settings.resets(&login.user, ResetReason::Expiring))
                    {
                        return None;
                    }
                    let seat = snapshot.codex_credentials.get(&login.key)?;
                    Some((
                        Authorized {
                            generation: g.clone(),
                            policy: policy.clone(),
                            key: login.key.clone(),
                            user: login.user.clone(),
                            seat: seat.observed.seat.clone(),
                            access_only: seat.access_only,
                            model: None,
                            test_off: false,
                        },
                        warms,
                    ))
                })
                .take(MAX_SEATS)
                .collect();
            Ok(rows)
        })
        .await
    }

    pub(super) async fn reset_week(
        &self,
        frame: &Frame,
        candidate: &Candidate,
        began: Instant,
    ) -> bool {
        let deadline = Instant::now() + TIMEOUT;
        let begin = async {
            let ask = self.authorization(frame, candidate, false)?;
            let settings = self.maintenance_settings().await?;
            if !settings.resets(&ask.user, ResetReason::Week) {
                return Err(Error::Unavailable);
            }
            let current = self.checkout(&ask).await?;
            Ok((ask, self.quotas.start_week(&current.checkout, began)))
        };
        let Ok(Ok((ask, flight))) = timeout_at(deadline, begin).await else {
            return false;
        };
        let wait = match flight {
            quota::Week::Done(reset) => return reset,
            quota::Week::Wait(wait) => wait,
            quota::Week::Start(flight, wait) => {
                let host = self.clone();
                let owner = ask.clone();
                tokio::spawn(async move {
                    let reset = timeout_at(deadline, host.spend_week(&owner))
                        .await
                        .is_ok_and(|out| out.unwrap_or(false));
                    flight.finish(reset);
                });
                wait
            }
        };
        quota::wait_week(wait).await && self.checkout(&ask).await.is_ok()
    }

    async fn spend_week(&self, ask: &Authorized) -> Result<bool, Error> {
        let checked = self.observe(ask, None).await?;
        if maintenance::spent_week(&checked.usage.limits, self.runtime.clock.now()).is_none() {
            if checked.usage.limits.iter().any(maintenance::window) {
                self.quotas.week_available(&checked.ready.checkout);
            }
            return Ok(false);
        }
        self.redeem(ask, checked, ResetReason::Week, None).await
    }

    async fn maintenance_pass(
        &self,
        ask: &Authorized,
        warm: bool,
        expiry_tick: Option<(Instant, Timestamp)>,
        stop: Option<Stop>,
    ) -> Result<(), Error> {
        let settings = self.maintenance_settings().await?;
        let expiry_tick = expiry_tick.filter(|_| settings.resets(&ask.user, ResetReason::Expiring));
        let warm = warm && settings.warms(&ask.user);
        if stopping(stop.as_ref()) {
            return Ok(());
        }
        let lead = settings.lead();
        let expiry_tick = if let Some(tick) = expiry_tick {
            let ready = self.checkout(ask).await?;
            self.quotas
                .start_expiry(&ready.checkout, tick, lead)
                .then_some(tick)
        } else {
            None
        };
        if !warm && expiry_tick.is_none() {
            return Ok(());
        }
        let warm_before = if warm {
            let rt = self.runtime.clone();
            let user = ask.user.clone();
            Some(blocking(move || WarmState::new(&rt.root).observe(&user).map_err(storage)).await?)
        } else {
            None
        };
        let mut observed = self.observe(ask, stop.clone()).await?;
        if let Some(tick) = expiry_tick
            && observed.usage.limits.iter().any(maintenance::window)
        {
            self.read_expiry(ask, &mut observed, (tick, lead), stop.clone())
                .await?;
        }
        if observed.card.is_some() {
            if self
                .redeem(ask, observed, ResetReason::Expiring, stop.clone())
                .await?
            {
                return Ok(());
            }
            // A card could have been spent by another process or its reply lost.
            // Read the windows again before doing a warm-up on this seat.
            if !warm || stopping(stop.as_ref()) {
                return Ok(());
            }
            observed = self.observe(ask, stop.clone()).await?;
        }
        if let Some(warm_before) = warm_before {
            self.warm(ask, observed, warm_before, stop).await?;
        }
        Ok(())
    }

    pub(super) async fn maintenance_settings(&self) -> Result<Settings, Error> {
        let rt = self.runtime.clone();
        blocking(move || Settings::read(&rt.root).map_err(storage)).await
    }

    async fn observe(&self, ask: &Authorized, stop: Option<Stop>) -> Result<Reading, Error> {
        let deadline = Instant::now() + TIMEOUT;
        let prepared = until_stop(timeout_at(deadline, self.ready(ask, None)), stop.clone())
            .await?
            .map_err(|_| Error::Timeout)??;
        let first = self.read(ask, prepared, deadline, stop.clone()).await?;
        if !quota::rejected(&first.reply) {
            return self.sample(first);
        }
        if first.ready.checkout.access_only {
            self.mark_access_only(&first.ready.checkout).await?;
            return Err(Error::Refused);
        }
        if stopping(stop.as_ref()) {
            return Err(Error::Unavailable);
        }
        let renewal = self.renew(ask, &first.ready.checkout, super::Reason::Unauthorized);
        let ready = until_stop(timeout_at(deadline, renewal), stop.clone())
            .await?
            .map_err(|_| Error::Timeout)??;
        let next = self.read(ask, ready, deadline, stop).await?;
        if quota::rejected(&next.reply) {
            self.mark_renewed(next.ready).await?;
            return Err(Error::Refused);
        }
        self.sample(next)
    }

    async fn read(
        &self,
        ask: &Authorized,
        ready: Ready,
        deadline: Instant,
        stop: Option<Stop>,
    ) -> Result<Observation, Error> {
        let rt = self.runtime.clone();
        let account = ready.checkout.observed.seat.clone();
        let revision = blocking(move || {
            Journal::new(&rt.root)
                .revision(&account, rt.clock.now())
                .map_err(storage)
        })
        .await?;
        let sent = Instant::now();
        let reply = send(&ready, ready.get(&endpoint(reset::USAGE))?, deadline, stop).await?;
        self.still_current(ask, &ready).await?;
        Ok(Observation {
            ready,
            revision,
            sent,
            reply,
        })
    }

    async fn read_expiry(
        &self,
        ask: &Authorized,
        observed: &mut Reading,
        (tick, lead): ((Instant, Timestamp), Duration),
        stop: Option<Stop>,
    ) -> Result<(), Error> {
        let card = if observed.usage.reset_cards == 0 {
            None
        } else {
            self.card(&observed.ready, stop).await?
        };
        let fresh = self.still_current(ask, &observed.ready).await?;
        let end = card.as_ref().and_then(|(_, at)| *at);
        self.quotas
            .reset_expiry(&fresh.checkout, observed.sent, end);
        let now = self.runtime.clock.now();
        let wait = match end {
            Some(at) => maintenance::next_expiry_read(now, at, lead),
            None if observed.usage.reset_cards == 0 || card.is_some() => 6 * 60 * MINUTE,
            None => 5 * MINUTE,
        };
        self.quotas.defer_expiry(&fresh.checkout, tick, lead, wait);
        observed.card = card;
        Ok(())
    }

    fn sample(&self, observed: Observation) -> Result<Reading, Error> {
        let now = self.runtime.clock.now();
        let (status, body) = observed.reply;
        if !(200..300).contains(&status) {
            return Err(Error::Network);
        }
        let usage = limits::usage(&body, now).ok_or(Error::Network)?;
        self.quotas.note(
            &observed.ready.checkout,
            observed.sent,
            usage.limits.clone(),
            quota::Sample::Usage(usage.plan.clone()),
        );
        if usage.reset_cards == 0 {
            self.quotas
                .reset_expiry(&observed.ready.checkout, observed.sent, None);
        }
        Ok(Reading {
            ready: observed.ready,
            revision: observed.revision,
            usage,
            card: None,
            sent: observed.sent,
        })
    }

    async fn still_current(&self, ask: &Authorized, ready: &Ready) -> Result<Ready, Error> {
        let current = self.checkout(ask).await?;
        if current.checkout.observed != ready.checkout.observed
            || current.checkout.proxy != ready.checkout.proxy
            || current.auth.account_id != ready.auth.account_id
            || current.checkout.access_only != ready.checkout.access_only
        {
            return Err(Error::Conflict);
        }
        Ok(current)
    }

    async fn card(
        &self,
        ready: &Ready,
        stop: Option<Stop>,
    ) -> Result<Option<(reset::Card, Option<Timestamp>)>, Error> {
        let request = ready.get(&endpoint(reset::CARDS))?;
        let (status, body) = send(ready, request, Instant::now() + TIMEOUT, stop).await?;
        if !(200..300).contains(&status) {
            return Err(Error::Network);
        }
        Ok(reset::Card::earliest(&body, self.runtime.clock.now()))
    }

    async fn redeem(
        &self,
        ask: &Authorized,
        mut observed: Reading,
        reason: ResetReason,
        stop: Option<Stop>,
    ) -> Result<bool, Error> {
        if observed.usage.reset_cards == 0 || stopping(stop.as_ref()) {
            return Ok(false);
        }
        let before = self.runtime.clock.now();
        if reason == ResetReason::Week
            && maintenance::spent_week(&observed.usage.limits, before).is_none()
        {
            return Ok(false);
        }
        let Some((card, expires)) = (match reason {
            ResetReason::Week => self.card(&observed.ready, stop.clone()).await?,
            ResetReason::Expiring => observed.card.take(),
        }) else {
            return Ok(false);
        };
        let ready = self.still_current(ask, &observed.ready).await?;
        let mut request = ready.get(&endpoint(reset::CONSUME))?;
        *request.method_mut() = Method::POST;
        request.headers_mut().insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );

        let rt = self.runtime.clone();
        let user = ask.user.clone();
        let account = ready.checkout.observed.seat.clone();
        let signal = stop.clone();
        let limits = observed.usage.limits;
        let id = card.id.clone();
        let pending = blocking(move || {
            let now = rt.clock.now();
            let settings = Settings::read(&rt.root).map_err(storage)?;
            if !settings.resets(&user, reason)
                || stopping(signal.as_ref())
                || expires.is_some_and(|t| t <= now)
            {
                return Ok(None);
            }
            let until = match reason {
                ResetReason::Week => maintenance::spent_week(&limits, now),
                ResetReason::Expiring => {
                    maintenance::expiry_allowance(limits, expires, settings.lead(), now)
                        .restarts(now)
                        .filter(|at| *at <= now)
                        .and(expires)
                }
            };
            let Some(until) = until else {
                return Ok(None);
            };
            Journal::new(&rt.root)
                .reserve(
                    ResetRequest {
                        account: &account,
                        user: &user,
                        card: &id,
                        until,
                        expires,
                        reason,
                        revision: observed.revision.as_deref(),
                    },
                    now,
                )
                .map(|claim| claim.map(|c| (c, settings, until)))
                .map_err(storage)
        })
        .await?;
        let Some((claim, settings, until)) = pending else {
            return Ok(false);
        };
        let final_check = self.still_current(ask, &ready).await;
        let allowed = self
            .maintenance_settings()
            .await
            .is_ok_and(|s| s == settings);
        let now = self.runtime.clock.now();
        let unsent = final_check.is_err()
            || !allowed
            || stopping(stop.as_ref())
            || until <= now
            || expires.is_some_and(|at| at <= now);
        let outcome = if unsent {
            None
        } else {
            let body = serde_json::json!({"credit_id": card.id, "redeem_request_id": claim.id});
            *request.body_mut() = Some(body.to_string().into());
            let (status, body) = send(&ready, request, Instant::now() + TIMEOUT, stop).await?;
            if !(200..300).contains(&status) {
                return Err(Error::Network);
            }
            let outcome = reset::outcome(&body).ok_or(Error::Network)?;
            Some(outcome)
        };
        self.finish_reset(ask, &ready, (claim, reason), outcome)
            .await
    }

    async fn finish_reset(
        &self,
        ask: &Authorized,
        ready: &Ready,
        (claim, reason): (Redeem, ResetReason),
        outcome: Option<reset::Reply>,
    ) -> Result<bool, Error> {
        let rt = self.runtime.clone();
        if let Some(reset::Reply {
            code: ResetOutcome::Reset,
            windows,
        }) = outcome
        {
            let user = ask.user.clone();
            blocking(move || {
                let journal = Journal::new(&rt.root);
                if journal
                    .confirm_used(&claim, &user, rt.clock.now(), windows)
                    .is_err()
                {
                    eprintln!("gateway: could not record the confirmed Codex reset");
                }
                Ok(())
            })
            .await?;
            let fresh = self.still_current(ask, ready).await?;
            self.quotas
                .restarted(&fresh.checkout, Instant::now(), Some(reason));
            return Ok(true);
        }
        blocking(move || {
            Journal::new(&rt.root)
                .finish(&claim, outcome.map(|reply| reply.code))
                .map_err(storage)
        })
        .await?;
        Ok(false)
    }

    async fn warm(
        &self,
        ask: &Authorized,
        observed: Reading,
        before: maintenance::WarmObservation,
        stop: Option<Stop>,
    ) -> Result<(), Error> {
        let ready = self.still_current(ask, &observed.ready).await?;
        let rt = self.runtime.clone();
        let user = ask.user.clone();
        let signal = stop.clone();
        let limits = observed.usage.limits;
        let plan = blocking(move || {
            let settings = Settings::read(&rt.root).map_err(storage)?;
            if !settings.warms(&user) || stopping(signal.as_ref()) {
                return Ok(None);
            }
            let now = rt.clock.now();
            let state = WarmState::new(&rt.root);
            let plan = state.plan_observed(before, &limits, &settings, (now, rt.zone()));
            Ok(Some((settings, plan)))
        })
        .await?;
        let Some((settings, plan)) = plan else {
            return Ok(());
        };
        let rt = self.runtime.clone();
        if !plan.is_due() {
            return blocking(move || {
                WarmState::new(&rt.root)
                    .reserve(plan)
                    .map(drop)
                    .map_err(storage)
            })
            .await;
        }
        let frame = self.runtime.pin();
        let Some(model) = warm_model(ask, &frame, self.runtime.clock.now()) else {
            return Ok(());
        };
        let mut model_scope = ask.clone();
        model_scope.model = Some(model.model.id.clone());
        let (prompt, _) =
            until_stop(self.models.prompt(&ready, &model.upstream), stop.clone()).await?;
        let request = warm_request(&ready, model, &prompt)?;
        self.still_current(&model_scope, &ready).await?;
        let attempt =
            blocking(move || WarmState::new(&rt.root).reserve(plan).map_err(storage)).await?;
        let Some(attempt) = attempt else {
            return Ok(());
        };
        let current = self.still_current(&model_scope, &ready).await;
        let allowed = self
            .maintenance_settings()
            .await
            .is_ok_and(|s| s == settings);
        let success = if current.is_err() || !allowed || stopping(stop.as_ref()) {
            None
        } else {
            let (status, body) =
                send(&ready, request, Instant::now() + TIMEOUT, stop.clone()).await?;
            if quota::rejected(&(status, body.clone())) {
                let _ = until_stop(self.rejected(&ready.checkout, &body), stop).await;
            }
            Some((200..300).contains(&status))
        };
        let rt = self.runtime.clone();
        blocking(move || {
            WarmState::new(&rt.root)
                .finish(attempt, success)
                .map_err(storage)
        })
        .await?;
        if success == Some(true) {
            let fresh = self.still_current(&model_scope, &ready).await?;
            self.quotas.restarted(&fresh.checkout, Instant::now(), None);
        }
        Ok(())
    }
}

struct Observation {
    ready: Ready,
    revision: Option<String>,
    sent: Instant,
    reply: (u16, Vec<u8>),
}

struct Reading {
    ready: Ready,
    revision: Option<String>,
    usage: limits::Usage,
    card: Option<(reset::Card, Option<Timestamp>)>,
    sent: Instant,
}

fn warm_model<'a>(
    ask: &Authorized,
    frame: &'a crate::live::Frame,
    now: Timestamp,
) -> Option<&'a Entry> {
    let g = &frame.generation;
    let snapshot = frame
        .accounts
        .as_ref()?
        .snapshot(&g.local_inputs, now)
        .ok()?;
    let row = snapshot
        .accounts
        .get(ID)?
        .iter()
        .find(|row| row.login.key == ask.key)?;
    let list = g.catalog.listing(ID)?;
    // A configured model can be routable before the provider catalog has seen it.
    let choices = list.available.iter().chain(&list.exposed).filter(|model| {
        model.model.kind == Kind::Chat
            && list.supports(model)
            && !g.groups.model_disabled(ID, &model.model.id)
            && row.models.as_ref().is_none_or(|allowed| {
                allowed.is_empty()
                    || allowed.contains(&model.model.id)
                    || allowed.contains(&model.original)
            })
    });
    let priced = choices
        .clone()
        .filter_map(|entry| {
            let price = g.prices.price(ID, &entry.original, now)?;
            let cost = price.base.input + price.base.output;
            (cost > 0.).then_some((cost, entry))
        })
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
        .map(|(_, entry)| entry);
    priced
        .or_else(|| choices.clone().find(|m| m.original.contains("mini")))
        .or_else(|| choices.clone().find(|m| m.original.contains("luna")))
        .or_else(|| choices.into_iter().next())
        .map(AsRef::as_ref)
}

fn warm_request(ready: &Ready, model: &Entry, prompt: &str) -> Result<Request, Error> {
    let access = ready.auth.access();
    let token = std::str::from_utf8(&access.0).map_err(|_| Error::Unavailable)?;
    let platform = platform();
    let login = upstream::Login {
        id: &ready.checkout.key.id,
        token,
        account: &ready.auth.account_id,
        version: super::VERSION,
        platform: &platform,
    };
    let effort = model
        .model
        .efforts
        .iter()
        .find(|s| *s == "low")
        .or_else(|| model.model.efforts.first());
    let prompt = if prompt.is_empty() {
        GENERIC_PROMPT
    } else {
        prompt
    };
    upstream::warmup(
        &login,
        &model.upstream,
        effort.map(String::as_str),
        prompt,
        ready.checkout.loopback,
    )
    .map_err(|_| Error::Network)
}
