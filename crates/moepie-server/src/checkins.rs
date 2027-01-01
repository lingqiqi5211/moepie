//! The serving host owns both automatic and trusted local check-ins.

#[cfg(test)]
#[path = "../../../tests/unit-rust/tests/assembly/checkin_publication.rs"]
mod publication_tests;
mod status;
pub use status::Status;

use crate::live::{Frame, Runtime};
use moepie_core::{
    accounts::{self, AccountKey, Discovery},
    clock::Timestamp,
    logins::proxy::Route as ProxyRoute,
    migrate::CheckinSettings,
    plugins::{ErrorCode, Failure as HostFailure, Snapshot, projection::Projection, rpc},
    providers::ProviderSettings,
    quotas::checkins::{
        self, Answer, Attempt, Begin, Candidate, Completed, Hook, LegacyAccount, LegacySite,
        LegacyTag, Mode, Reading, Route, Target,
    },
};
use std::{collections::HashMap, future::Future, io, sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, spawn_blocking},
    time::{Instant, MissedTickBehavior, interval_at, timeout_at},
};

const FIRST: Duration = Duration::from_secs(120);
const EVERY: Duration = Duration::from_secs(60);
const AUTOMATIC_BUDGET: Duration = Duration::from_secs(120);
const MANUAL_BUDGET: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the serving host has no check-in publication")]
    Unavailable,
    #[error("the check-in worker has stopped")]
    Stopped,
    #[error("the check-in account is no longer available")]
    Missing,
    #[error("check-in is disabled")]
    Disabled,
    #[error("another slot owns the same check-in in this selection")]
    Duplicate,
    #[error("the account does not support check-in")]
    Unsupported,
    #[error("the check-in settings are unreadable")]
    Policy,
    #[error("the check-in proxy is invalid")]
    Proxy,
    #[error("the check-in account or host changed")]
    Changed,
    #[error("the check-in worker is busy")]
    Busy,
    #[error("the check-in deadline expired")]
    Deadline,
    #[error("the check-in result could not be confirmed")]
    Unconfirmed,
    #[error(transparent)]
    State(#[from] checkins::Error),
}

pub enum ResultRow {
    Cached(Reading),
    Asked(Completed),
}

type Result<T> = std::result::Result<T, Error>;
type Signal = watch::Receiver<bool>;

struct Request {
    key: AccountKey,
    end: Instant,
    reply: oneshot::Sender<Result<ResultRow>>,
}

#[derive(Clone)]
pub(crate) struct Local {
    requests: mpsc::Sender<Request>,
    runtime: std::sync::Weak<Runtime>,
    stop: Signal,
}

impl Local {
    pub async fn ask(&self, key: AccountKey) -> Result<ResultRow> {
        let end = Instant::now() + MANUAL_BUDGET;
        let (reply, answer) = oneshot::channel();
        self.requests
            .try_send(Request { key, end, reply })
            .map_err(|err| match err {
                mpsc::error::TrySendError::Full(_) => Error::Busy,
                mpsc::error::TrySendError::Closed(_) => Error::Stopped,
            })?;
        timeout_at(end, answer)
            .await
            .map_err(|_| Error::Unconfirmed)?
            .map_err(|_| Error::Stopped)?
    }
}

pub(crate) struct Worker {
    stop: watch::Sender<bool>,
    task: JoinHandle<()>,
    local: Local,
}

impl Worker {
    pub fn start(runtime: Arc<Runtime>) -> Self {
        let (stop, signal) = watch::channel(false);
        let (requests, pending) = mpsc::channel(1);
        let local = Local {
            requests,
            runtime: Arc::downgrade(&runtime),
            stop: signal.clone(),
        };
        let task = tokio::spawn(async move {
            let run = Runner {
                runtime,
                pin: Runtime::pin,
            };
            tokio::join!(run.automatic(signal.clone()), run.manual(pending, signal),);
        });
        Self { stop, task, local }
    }

    pub fn local(&self) -> Local {
        self.local.clone()
    }

    pub fn stop_signal(&self) -> watch::Sender<bool> {
        self.stop.clone()
    }

    pub async fn finish(self) -> io::Result<()> {
        self.stop.send_replace(true);
        self.task.await.map_err(io::Error::other)
    }
}

#[derive(Clone)]
struct Job {
    stop: Signal,
    end: Instant,
    mode: Mode,
}

impl Job {
    fn stopped(&self) -> bool {
        *self.stop.borrow() || self.stop.has_changed().is_err()
    }

    fn check(&self) -> Result<()> {
        if self.stopped() {
            return Err(Error::Stopped);
        }
        if Instant::now() >= self.end {
            return Err(Error::Deadline);
        }
        Ok(())
    }

    async fn wait<T>(&mut self, call: impl Future<Output = T>) -> Result<T> {
        self.check()?;
        tokio::select! {
            biased;
            _ = self.stop.changed() => Err(Error::Stopped),
            result = timeout_at(self.end, call) => result.map_err(|_| Error::Deadline),
        }
    }
}

struct Inventory {
    frame: Arc<Frame>,
    settings: CheckinSettings,
    accounts: HashMap<AccountKey, String>,
    candidates: Vec<Candidate>,
}

impl Inventory {
    fn read(runtime: &Runtime, job: &Job, pin: &impl Fn(&Runtime) -> Arc<Frame>) -> Result<Self> {
        // A relist can publish between refresh and the freshness check. Retry
        // only this local read, never the reservation or the vendor request.
        match Self::read_once(runtime, job, pin) {
            Err(Error::Changed) => Self::read_once(runtime, job, pin),
            result => result,
        }
    }

    fn read_once(
        runtime: &Runtime,
        job: &Job,
        pin: &impl Fn(&Runtime) -> Arc<Frame>,
    ) -> Result<Self> {
        job.check()?;
        if accounts::discovery_disabled(&runtime.root).map_err(|_| Error::Policy)? {
            return Err(Error::Disabled);
        }
        runtime
            .refresh(false, || job.stopped())
            .map_err(|_| Error::Changed)?;
        let frame = pin(runtime);
        let settings = CheckinSettings::read(&runtime.root).map_err(|_| Error::Policy)?;
        if settings.policy.discovery_off {
            return Err(Error::Disabled);
        }
        let directory = frame
            .plugins
            .projection
            .as_ref()
            .ok_or(Error::Unavailable)?;
        let snapshot = directory.accounts().ok_or(Error::Unavailable)?;
        if snapshot.discovery != Discovery::Enabled {
            return Err(Error::Unavailable);
        }
        if !frame
            .plugins
            .checkin_current(runtime)
            .map_err(|_| Error::Policy)?
        {
            return Err(Error::Changed);
        }

        let now = runtime.clock.now();
        let mut accounts = HashMap::new();
        let mut targets = Vec::new();
        for seat in directory.checkin_seats() {
            let key = &seat.account.login.key;
            if accounts
                .insert(key.clone(), seat.slot.seat.clone())
                .is_some()
            {
                return Err(Error::Changed);
            }
            if let Some(target) = target(&frame, &settings, seat, now) {
                targets.push(target);
            }
        }
        job.check()?;
        Ok(Self {
            frame,
            settings,
            accounts,
            candidates: checkins::resolve(&targets),
        })
    }

    fn eligible(&self, mode: Mode) -> Vec<&Candidate> {
        checkins::eligible(&self.candidates, &self.settings.policy, mode)
    }

    fn candidate(&self, key: &AccountKey) -> Result<&Candidate> {
        match self.candidates.iter().find(|row| &row.target().key == key) {
            Some(row) => Ok(row),
            None if self.accounts.contains_key(key) => Err(Error::Unsupported),
            None => Err(Error::Missing),
        }
    }

    fn bind(&self, key: &AccountKey, mode: Mode) -> Result<Bound> {
        let candidate = self.candidate(key)?;
        if !candidate.supported() {
            return Err(Error::Unsupported);
        }
        if checkins::eligible(std::slice::from_ref(candidate), &self.settings.policy, mode)
            .is_empty()
        {
            return Err(Error::Disabled);
        }
        if !self
            .eligible(mode)
            .into_iter()
            .any(|row| &row.target().key == key)
        {
            return Err(Error::Duplicate);
        }

        let p = self
            .frame
            .generation
            .providers
            .get(&key.provider)
            .ok_or(Error::Changed)?;
        let directory = self
            .frame
            .plugins
            .projection
            .as_ref()
            .ok_or(Error::Changed)?;
        let rows = directory
            .accounts()
            .and_then(|snapshot| snapshot.accounts.get(&key.provider))
            .ok_or(Error::Changed)?;
        let row = rows
            .iter()
            .find(|row| row.login.key == *key)
            .ok_or(Error::Changed)?;
        let (host, mut target) = directory.target(key).ok_or(Error::Changed)?;
        target.proxy = ProxyRoute::choose(p, Some(&row.login.user), None)
            .map_err(|_| Error::Proxy)?
            .choice()
            .unwrap_or_default()
            .to_owned();

        Ok(Bound {
            host: host.clone(),
            directory: directory.clone(),
            clients: self.frame.connections.clients.clone(),
            candidate: candidate.clone(),
            seat: self.accounts.get(key).ok_or(Error::Changed)?.clone(),
            target,
            legacy: candidate.target().legacy.clone(),
        })
    }
}

fn target(
    frame: &Frame,
    settings: &CheckinSettings,
    seat: moepie_core::plugins::projection::CheckinSeat<'_>,
    now: Timestamp,
) -> Option<Target> {
    let login = &seat.account.login;
    let p = frame.generation.providers.get(&login.key.provider)?;
    let raw = &seat.raw.id;
    let (hook, legacy, route) = if seat.raw.checkin {
        let display = match &seat.slot.checkin_binding {
            Some(rpc::CheckinBinding::Hook { tag }) => Some(LegacyTag::from_hex(tag)?),
            None => None,
            _ => return None,
        };
        (
            Some(Hook::for_slot(raw, &seat.slot.key, display)),
            None,
            Route::Hook,
        )
    } else {
        let rpc::CheckinBinding::Legacy { tag, runnable } = seat.slot.checkin_binding.as_ref()?
        else {
            return None;
        };
        let site = LegacySite::from_id(raw)?;
        if !runnable
            && !matches!(
                site,
                LegacySite::MiniMaxCode | LegacySite::MiniMaxCodeGlobal
            )
        {
            return None;
        }
        let old = LegacyAccount {
            site,
            tag: LegacyTag::from_hex(tag)?,
            runnable: *runnable,
        };
        (None, Some(old), Route::Legacy(site))
    };
    let provider_on = visible(p)
        && frame
            .generation
            .settings
            .provider_off_until
            .get(&p.id)
            .is_none_or(|at| *at <= now);
    Some(Target {
        key: login.key.clone(),
        user: seat.account.label.clone(),
        on: login.enabled()
            && login.off_until.is_none_or(|at| at <= now)
            && login.expires.is_none_or(|at| at > now),
        provider_on,
        automatic: settings.automatic(&seat.raw.id, route),
        hook,
        legacy,
    })
}

fn visible(p: &ProviderSettings) -> bool {
    p.enabled
        && p.accounts.get("hidden").is_none_or(|raw| {
            serde_json::from_str::<Option<bool>>(raw.get())
                .is_ok_and(|hidden| !hidden.unwrap_or_default())
        })
}

struct Bound {
    host: Arc<Snapshot>,
    directory: Arc<Projection>,
    clients: Arc<crate::outbound::Clients>,
    candidate: Candidate,
    seat: String,
    target: rpc::Target,
    legacy: Option<LegacyAccount>,
}

struct Receipt {
    answer: Answer,
    rotated: Option<String>,
}

impl Bound {
    async fn checkin(&self, end: Instant) -> std::result::Result<Receipt, rpc::Error> {
        let Some(old) = &self.legacy else {
            let mut reward = self.host.checkin(self.target.clone(), end).await?;
            return Ok(Receipt {
                rotated: reward.rotated_binding.take(),
                answer: Answer::from(reward),
            });
        };
        let result = self
            .host
            .legacy_checkin(self.target.clone(), old.tag.as_hex().into(), end)
            .await?;
        use rpc::CheckinOutcome as New;
        use rpc::LegacyOutcome as Old;
        let outcome = match result.outcome {
            Old::OwnApp => checkins::Outcome::App(checkins::OwnApp::Required),
            Old::Claimed => checkins::Outcome::Standard(New::Claimed),
            Old::Done => checkins::Outcome::Standard(New::Done),
            Old::Inactive => checkins::Outcome::Standard(New::Inactive),
            Old::Ineligible => checkins::Outcome::Standard(New::Ineligible),
            Old::Failed => checkins::Outcome::Standard(New::Failed),
        };
        let answer = Answer {
            outcome,
            credit: result.credit,
            streak: result.streak,
            until: result.until.parse().ok(),
            failure: result.failure.map(|reason| match reason {
                rpc::LegacyFailure::Unanswered => checkins::FailureReason::Unanswered,
                rpc::LegacyFailure::SignInRequired => checkins::FailureReason::SignInRequired,
            }),
        };
        Ok(Receipt {
            answer,
            rotated: result.rotated_binding,
        })
    }

    fn check_same(&self, next: &Self, rotated: Option<&str>) -> Result<()> {
        if self.host.same_generation(&next.host)
            && Arc::ptr_eq(&self.clients, &next.clients)
            && self.candidate.same_identity(&next.candidate)
            && self.candidate.target().user == next.candidate.target().user
            && self.target.provider == next.target.provider
            && self.target.account == next.target.account
            && self.seat == next.seat
            && self.target.proxy == next.target.proxy
            && self
                .host
                .confirms_checkin(&self.target, &next.target.binding, rotated)
        {
            Ok(())
        } else {
            Err(Error::Changed)
        }
    }
}

struct Runner<P> {
    runtime: Arc<Runtime>,
    pin: P,
}

impl<P> Runner<P>
where
    P: Fn(&Runtime) -> Arc<Frame> + Clone + Send + Sync + 'static,
{
    async fn automatic(&self, mut stop: Signal) {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = self.runtime.plugins.listening() => (),
        }
        let mut beats = interval_at(Instant::now() + FIRST, EVERY);
        beats.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = stop.changed() => return,
                _ = beats.tick() => (),
            }
            let job = Job {
                stop: stop.clone(),
                end: Instant::now() + AUTOMATIC_BUDGET,
                mode: Mode::Automatic,
            };
            self.beat(job).await;
        }
    }

    async fn beat(&self, job: Job) {
        let Ok(inventory) = self.block(&job, Inventory::read).await else {
            return;
        };
        let keys: Vec<_> = inventory
            .eligible(job.mode)
            .into_iter()
            .map(|row| row.target().key.clone())
            .collect();
        drop(inventory);
        let mut failure = None;
        for key in keys {
            if job.check().is_err() {
                break;
            }
            let problem = match self.attempt(key, job.clone()).await {
                Ok(ResultRow::Asked(done)) => done.saved.err(),
                Err(Error::State(problem)) if problem != checkins::Error::Busy => Some(problem),
                _ => None,
            };
            failure = failure.or(problem);
        }
        if let Some(problem) = failure {
            moepie_core::termsafe::diagnostic(format_args!("gateway: check-in state: {problem}"));
        }
    }

    async fn manual(&self, mut requests: mpsc::Receiver<Request>, mut stop: Signal) {
        loop {
            let request = tokio::select! {
                biased;
                _ = stop.changed() => return,
                request = requests.recv() => request,
            };
            let Some(request) = request else { return };
            if !request.reply.is_closed() {
                let job = Job {
                    stop: stop.clone(),
                    end: request.end,
                    mode: Mode::Manual,
                };
                let result = self.attempt(request.key, job).await;
                let _ = request.reply.send(result);
            }
        }
    }

    async fn attempt(&self, key: AccountKey, mut job: Job) -> Result<ResultRow> {
        let selected = key.clone();
        let (bound, begin) = self
            .block(&job, move |runtime, job, pin| {
                let inventory = Inventory::read(runtime, job, pin)?;
                let bound = inventory.bind(&selected, job.mode)?;
                job.check()?;
                let begin = runtime.checkins.begin(
                    &bound.candidate,
                    &inventory.settings.policy,
                    job.mode,
                    runtime.clock.now(),
                )?;
                Ok((bound, begin))
            })
            .await?;

        let reservation = match begin {
            Begin::Cached(row) => return Ok(ResultRow::Cached(row)),
            Begin::Skipped => return Err(Error::Disabled),
            Begin::Run(reservation) => *reservation,
        };
        let global = if bound.target.proxy.is_empty() {
            job.wait(bound.directory.global_proxy()).await?
        } else {
            None
        };

        let selected = key.clone();
        let mut current = self
            .block(&job, move |runtime, job, pin| {
                Inventory::read(runtime, job, pin)?.bind(&selected, job.mode)
            })
            .await?;
        bound.check_same(&current, None)?;
        current.target.global = global;
        let end = job.end;
        let answer = job.wait(current.checkin(end)).await;
        let answer = match answer {
            Err(Error::Deadline) => return Err(Error::Unconfirmed),
            result => result?.map_err(rpc_problem)?,
        };

        self.record(job, current, reservation, answer).await
    }

    async fn record(
        &self,
        job: Job,
        current: Bound,
        reservation: Attempt,
        receipt: Receipt,
    ) -> Result<ResultRow> {
        self.block(&job, move |runtime, job, pin| {
            let key = &reservation.candidate().target().key;
            let latest = Inventory::read(runtime, job, pin)
                .and_then(|inventory| inventory.bind(key, job.mode))
                .map_err(|_| Error::Unconfirmed)?;
            current
                .check_same(&latest, receipt.rotated.as_deref())
                .map_err(|_| Error::Unconfirmed)?;
            job.check().map_err(|_| Error::Unconfirmed)?;
            Ok(ResultRow::Asked(reservation.finish(receipt.answer)?))
        })
        .await
    }

    async fn block<T: Send + 'static>(
        &self,
        job: &Job,
        work: impl FnOnce(&Runtime, &Job, &P) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let runtime = self.runtime.clone();
        let pin = self.pin.clone();
        let job = job.clone();
        // The worker owns the join even during shutdown. An atomic write that
        // has already started must finish before the host reports shutdown.
        spawn_blocking(move || work(&runtime, &job, &pin))
            .await
            .map_err(|_| Error::Unavailable)?
    }
}

fn rpc_problem(err: rpc::Error) -> Error {
    match err {
        rpc::Error::Operation(ErrorCode::Unsupported | ErrorCode::AuthUnsupported) => {
            Error::Unsupported
        }
        rpc::Error::Operation(ErrorCode::AccountChanged) => Error::Changed,
        rpc::Error::Operation(ErrorCode::Proxy) => Error::Proxy,
        rpc::Error::Operation(ErrorCode::AuthBusy) | rpc::Error::Host(HostFailure::Busy) => {
            Error::Busy
        }
        _ => Error::Unconfirmed,
    }
}
