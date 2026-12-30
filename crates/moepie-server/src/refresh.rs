//! Owned by the serving listener only. No task starts on a configuration read.
mod commit;
mod keys;
use crate::live::{Frame, Runtime};
use crate::signin::Renewals;
use commit::{GoogleSource, ListError, refresh_list};
use moepie_core::{
    catalog::{
        FIRST_LIST_CHECK, FetchError, Fetcher, LIST_CHECK, Live, LiveCache, METADATA_CHECK,
        MetadataCache, Refresh, Schedule,
    },
    clock::{Clock, Timestamp},
    providers::{ProviderError, ProviderFile, ProviderSettings, ProviderStore},
};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    runtime::Handle,
    sync::{Notify, watch},
    task::{JoinHandle, JoinSet, spawn_blocking},
    time::{Instant, sleep, timeout},
};

const SECOND: Duration = Duration::from_secs(1);
const INITIAL: Duration = Duration::from_secs(15);
const FIRST_GOOGLE_RELIST: Duration = Duration::from_secs(120);
const GOOGLE_RELIST: Duration = Duration::from_secs(3600);
const GOOGLE_LIST_AGE: Duration = Duration::from_secs(45 * 60);
type Stop = watch::Receiver<()>;
type GoogleRenewals = Arc<OnceLock<Arc<Renewals>>>;

fn google_account(p: &ProviderSettings) -> bool {
    p.account_only && crate::gateway::google::owns(&p.id)
}

fn google_list_due(last: Option<Timestamp>, now: Timestamp) -> bool {
    last.is_none_or(|at| {
        at > now || now.as_nanosecond() - at.as_nanosecond() >= GOOGLE_LIST_AGE.as_nanos() as i128
    })
}

/// One stop signal and one coalescing notification. Shutdown joins the disk
/// workers too. Dropping a handle without shutdown still signals cancellation.
pub struct Workers {
    stop: watch::Sender<()>,
    wake: Arc<Notify>,
    tasks: Vec<JoinHandle<()>>,
    problems: watch::Receiver<Option<String>>,
    google_renewals: GoogleRenewals,
}
impl Workers {
    pub fn start(runtime: Arc<Runtime>) -> Self {
        Self::with_metadata(runtime, MetadataCache::API.to_owned())
    }
    /// `api` is a trusted service endpoint supplied by the embedding host.
    pub fn with_metadata(runtime: Arc<Runtime>, api: String) -> Self {
        let (stop, signal) = watch::channel(());
        let report = Arc::new(Reports::default());
        let problems = report.output.subscribe();
        report.update(&runtime, |_| ());
        let wake = Arc::new(Notify::new());
        let google_renewals = GoogleRenewals::default();
        let tasks = vec![
            tokio::spawn(watch_files(
                runtime.clone(),
                wake.clone(),
                report.clone(),
                signal.clone(),
            )),
            tokio::spawn(lists(
                runtime.clone(),
                wake.clone(),
                report.clone(),
                signal.clone(),
                google_renewals.clone(),
            )),
            tokio::spawn(metadata(runtime, api, wake.clone(), report, signal)),
        ];
        Self {
            stop,
            wake,
            tasks,
            problems,
            google_renewals,
        }
    }
    pub(crate) fn google_renewals(&self, host: Arc<Renewals>) {
        let _ = self.google_renewals.set(host);
    }
    pub(crate) fn plugins(
        &self,
        runtime: Arc<Runtime>,
        client: reqwest::Client,
    ) -> Option<crate::plugins::Serving> {
        crate::plugins::Serving::start(runtime, self.wake.clone(), client)
    }
    pub fn changed(&self) {
        self.wake.notify_one();
    }
    pub fn problems(&self) -> watch::Receiver<Option<String>> {
        self.problems.clone()
    }
    pub fn probes(&mut self, clock: Arc<dyn Clock>, host: Arc<impl ProbeHost>) {
        self.tasks
            .push(tokio::spawn(probe_loop(clock, host, self.stop.subscribe())));
    }
    pub async fn shutdown(self) -> Result<(), tokio::task::JoinError> {
        drop(self.stop);
        let mut result = Ok(());
        for task in self.tasks {
            if let Err(e) = task.await {
                result = Err(e);
            }
        }
        result
    }
}
async fn wait(stop: &mut Stop, delay: Duration) -> bool {
    tokio::select! { biased; _ = stop.changed() => false, _ = sleep(delay) => true }
}
fn stopping(stop: &Stop) -> bool {
    stop.has_changed().unwrap_or(true)
}

// One report per worker, so a clean poll cannot hide an outstanding write failure.
#[derive(Clone, Copy)]
struct FailedSave {
    previous: Option<Timestamp>,
}
impl FailedSave {
    fn replaced(self, current: Option<Timestamp>) -> bool {
        current.is_some() && current != self.previous
    }
}

#[derive(Default)]
struct Failures {
    assembly: Option<String>,
    metadata: Option<FailedSave>,
    listings: HashMap<String, FailedSave>,
    providers: HashMap<String, FailedSave>,
}
struct Reports {
    failures: Mutex<Failures>,
    output: watch::Sender<Option<String>>,
}
impl Default for Reports {
    fn default() -> Self {
        Self {
            failures: Mutex::default(),
            output: watch::channel(None).0,
        }
    }
}
impl Reports {
    fn start_beat(&self, runtime: &Runtime, providers: &moepie_core::providers::ProviderSet) {
        // One settings file for all providers. Probe it at most once per beat,
        // outside the report lock and only while a settings error is pending.
        let pending = !self.failures.lock().unwrap().providers.is_empty();
        let writable = pending
            && ProviderFile::check_writable(&runtime.root.join("v2/providers.json")).is_ok();
        let now = runtime.clock.now();
        self.update(runtime, |errors| {
            let active = |id: &String| {
                providers.get(id).is_some_and(|p| {
                    p.enabled && (Schedule::initial_only(p) || Schedule::interval(p, now).is_some())
                })
            };
            errors.listings.retain(|id, _| active(id));
            errors.providers.retain(|id, _| !writable && active(id));
        });
    }

    fn clear_repaired(&self, runtime: &Runtime, p: &ProviderSettings, primary: Option<&Live>) {
        let (listing, provider) = {
            let errors = self.failures.lock().unwrap();
            (
                errors.listings.get(&p.id).copied(),
                errors.providers.get(&p.id).copied(),
            )
        };
        if listing.is_none() && provider.is_none() {
            return;
        }
        // Ignore backoff, which can suppress a request even though the
        // original problem is unresolved. Initial-only rows also need facts.
        let now = runtime.clock.now();
        let last = primary.and_then(Live::timestamp);
        let mut schedule = Schedule::default();
        let (clear_listing, clear_provider) = if google_account(p) {
            let repaired =
                |failure: FailedSave| !google_list_due(last, now) && failure.replaced(last);
            (
                listing.is_some_and(repaired),
                provider.is_some_and(repaired),
            )
        } else if Schedule::initial_only(p) {
            let done = !schedule.initial_due(p, primary, p.ready(now), now);
            (done, done)
        } else {
            if schedule.list_due(p, last, now) {
                return;
            }
            let replaced = |failure: FailedSave| failure.replaced(last);
            (
                listing.is_some_and(replaced),
                provider.is_some_and(replaced),
            )
        };
        self.update(runtime, |errors| {
            if clear_listing {
                errors.listings.remove(&p.id);
            }
            if clear_provider {
                errors.providers.remove(&p.id);
            }
        });
    }
    /// Return whether the listener should reload persisted changes. A provider
    /// write can fail after the listing has already been saved.
    fn listing_finished(
        &self,
        runtime: &Runtime,
        id: &str,
        previous: Option<Timestamp>,
        result: Result<(), ListError>,
    ) -> bool {
        match result {
            Ok(()) => {
                self.update(runtime, |errors| {
                    errors.listings.remove(id);
                    errors.providers.remove(id);
                });
                true
            }
            Err(ListError::Fetch(FetchError::Cache)) => {
                self.update(runtime, |errors| {
                    errors
                        .listings
                        .insert(id.to_owned(), FailedSave { previous });
                });
                false
            }
            Err(ListError::Provider(written)) => {
                // Do not mistake the pair's own save for an external repair.
                let previous = written.or(previous);
                self.update(runtime, |errors| {
                    errors.listings.remove(id);
                    errors
                        .providers
                        .insert(id.to_owned(), FailedSave { previous });
                });
                true
            }
            Err(_) => false,
        }
    }

    fn update(&self, runtime: &Runtime, change: impl FnOnce(&mut Failures)) {
        let now = runtime.clock.now();
        let mut errors = self.failures.lock().unwrap();
        change(&mut errors);
        let frame = runtime.pin();
        // Do not use the worker's retry timer to infer freshness. A failed
        // write can leave a readable but stale primary throughout backoff.
        if errors
            .metadata
            .is_some_and(|error| error.replaced(frame.fetched))
            && !Schedule::default().metadata_due(frame.fetched, !frame.has_labs, now)
        {
            errors.metadata = None;
        }
        let mut messages = Vec::new();
        messages.extend(errors.assembly.as_deref());
        if !frame.skipped.is_empty() {
            messages.push("invalid provider rows, new models were not automatically added");
        }
        if !errors.providers.is_empty() {
            messages.push("cannot save provider settings, new models were not automatically added");
        }
        if frame.metadata_problem || errors.metadata.is_some() {
            messages.push("cannot read or save model metadata");
        }
        if frame.listing_problem || !errors.listings.is_empty() {
            messages.push("cannot read or save provider listing");
        }
        let message = (!messages.is_empty()).then(|| messages.join(", "));
        self.output.send_if_modified(|old| {
            if *old == message {
                return false;
            }
            *old = message;
            true
        });
    }
}

async fn watch_files(
    runtime: Arc<Runtime>,
    wake: Arc<Notify>,
    report: Arc<Reports>,
    mut stop: Stop,
) {
    let interval = if runtime.codex.is_some() {
        Duration::from_secs(10).min(LIST_CHECK)
    } else {
        LIST_CHECK
    };
    let mut verify = Instant::now() + interval;
    loop {
        let now = runtime.clock.now();
        let delay = runtime.pin().deadline().map_or(SECOND, |at| {
            let remaining = (at.as_nanosecond() - now.as_nanosecond()).clamp(0, 1_000_000_000);
            Duration::from_nanos(remaining as u64)
        });
        let forced = tokio::select! { biased;
            _ = stop.changed() => break,
            _ = wake.notified() => true,
            _ = sleep(delay) => Instant::now() >= verify,
        };
        if forced {
            verify = Instant::now() + interval;
        }
        let source = runtime.clone();
        let signal = stop.clone();
        let result = spawn_blocking(move || source.refresh(forced, || stopping(&signal))).await;
        let problem = match result {
            Ok(Ok(_)) => None,
            Ok(Err(e)) => Some(e.to_string()),
            Err(_) => Some("gateway assembly worker failed".into()),
        };
        let failed = problem.is_some();
        report.update(&runtime, |errors| errors.assembly = problem);
        if failed && !wait(&mut stop, SECOND).await {
            break;
        }
    }
}

// The cache APIs do blocking reads and atomic writes around their HTTP future.
// Drive that future on a blocking thread. Cancellation drops the HTTP exchange,
// but never detaches a write that already started.
fn run<T>(stop: &mut Stop, op: impl Future<Output = T>) -> Option<T> {
    Handle::current().block_on(async {
        tokio::select! { biased; _ = stop.changed() => None, result = op => Some(result) }
    })
}

fn current_frame(runtime: &Runtime, frame: &Frame, stop: &Stop) -> Result<Arc<Frame>, FetchError> {
    runtime
        .refresh(true, || stopping(stop))
        .map_err(|_| FetchError::Conflict)?;
    let latest = runtime.pin();
    if stopping(stop) || !Arc::ptr_eq(&latest.connections, &frame.connections) {
        return Err(FetchError::Conflict);
    }
    Ok(latest)
}

async fn metadata(
    runtime: Arc<Runtime>,
    api: String,
    wake: Arc<Notify>,
    report: Arc<Reports>,
    mut stop: Stop,
) {
    let mut schedule = Schedule::default();
    let mut delay = Duration::from_secs(5);
    let cache = Arc::new(MetadataCache::new(&runtime.root.join("v2")));
    let api = Arc::new(api);
    while wait(&mut stop, delay).await {
        let frame = runtime.pin();
        let now = runtime.clock.now();
        delay = METADATA_CHECK;
        if !schedule.metadata_due(
            frame.fetched,
            frame.fetched.is_some() && !frame.has_labs,
            now,
        ) {
            continue;
        }
        let previous = frame.fetched;
        let (cache, api, mut signal) = (cache.clone(), api.clone(), stop.clone());
        let source = runtime.clone();
        let guard = stop.clone();
        let result = spawn_blocking(move || {
            let fetcher = Fetcher::new(frame.connections.clients.as_ref());
            run(
                &mut signal,
                cache.refresh_if(&fetcher, &api, now, || {
                    current_frame(&source, &frame, &guard).map(drop)
                }),
            )
        })
        .await;
        let result = match result {
            Ok(Some(result)) => result,
            Ok(None) => break,
            Err(_) => Err(FetchError::Cache),
        };
        report.update(&runtime, |errors| match result {
            Ok(_) => errors.metadata = None,
            Err(FetchError::Cache) => errors.metadata = Some(FailedSave { previous }),
            Err(_) => (),
        });
        let ok = result.is_ok();
        delay = schedule.metadata_finished(ok);
        if ok {
            wake.notify_one();
        }
    }
}

/// At most one schedule per configured provider id. A removed id is forgotten
/// at the next beat. Requests are serial within a beat, including at startup.
#[derive(Default)]
struct Lists {
    schedules: HashMap<String, Schedule>,
    regular: Option<Instant>,
    google_regular: Option<Instant>,
    google_renewals: GoogleRenewals,
}
async fn lists(
    runtime: Arc<Runtime>,
    wake: Arc<Notify>,
    report: Arc<Reports>,
    mut stop: Stop,
    google_renewals: GoogleRenewals,
) {
    let now = Instant::now();
    let mut state = Lists {
        regular: Some(now + FIRST_LIST_CHECK),
        google_regular: Some(now + FIRST_GOOGLE_RELIST),
        google_renewals,
        ..Default::default()
    };
    while wait(&mut stop, INITIAL).await {
        let (source, mut signal, changed) = (runtime.clone(), stop.clone(), wake.clone());
        let reports = report.clone();
        let job = spawn_blocking(move || {
            state.beat(&source, &mut signal, &changed, &reports);
            state
        });
        let Ok(next) = job.await else {
            break;
        };
        state = next;
    }
}

#[cfg(test)]
#[path = "../../../tests/unit-rust/tests/live_refresh/schedules.rs"]
mod tests;

impl Lists {
    fn retain_current(&mut self, providers: &moepie_core::providers::ProviderSet) {
        let present: std::collections::HashSet<_> =
            providers.providers.iter().map(|p| p.id.as_str()).collect();
        self.schedules.retain(|id, _| present.contains(id.as_str()));
    }
    fn beat(&mut self, runtime: &Runtime, stop: &mut Stop, wake: &Notify, report: &Reports) {
        let providers = runtime.pin().generation.providers.clone();
        self.retain_current(&providers);
        report.start_beat(runtime, &providers);
        let beat = Instant::now();
        let regular = self.regular.is_none_or(|at| beat >= at);
        if regular {
            self.regular = Some(beat + LIST_CHECK);
        }
        let google_regular = self.google_regular.is_some_and(|at| beat >= at);
        if google_regular {
            self.google_regular = Some(beat + GOOGLE_RELIST);
        }
        let dir = runtime.root.join("v2");
        for original in &providers.providers {
            if stopping(stop) {
                break;
            }
            // Keep only the work order from the start of the beat. A previous
            // fetch may have taken a minute, long enough for edits or removal.
            let frame = runtime.pin();
            let current = &frame.generation.providers;
            let p = if Arc::ptr_eq(&providers, current) {
                original
            } else if let Some(p) = current.get(&original.id) {
                p
            } else {
                continue;
            };
            if !p.enabled
                || frame
                    .plugins
                    .projection
                    .as_ref()
                    .is_some_and(|d| d.owns(&p.id))
            {
                continue;
            }
            let cache = LiveCache::new(&dir, &p.id);
            let now = runtime.clock.now();
            let loaded = cache.load().ok().flatten();
            let old = loaded.as_ref().map(|v| v.value.as_ref());
            let primary = loaded
                .as_ref()
                .filter(|v| v.problem.is_none())
                .map(|v| v.value.as_ref());
            report.clear_repaired(runtime, p, primary);
            if Schedule::initial_only(p) && loaded.as_ref().is_some_and(|v| v.problem.is_some()) {
                // A failed repair stays visible via the frame. Retry on the
                // regular beat, without using this damage to trigger a fetch.
                if regular && cache.restore_backup().is_ok() {
                    wake.notify_one();
                }
                continue;
            }
            let s = self.schedules.entry(p.id.clone()).or_default();
            let google = google_account(p);
            let ready = if google || (p.account_only && p.id == moepie_core::accounts::copilot::ID)
            {
                crate::gateway::copilot::listing_ready(&frame, p, now)
            } else {
                p.ready(now)
            };
            let first = s.initial_due(p, old, ready, now);
            // A backup is still the auto-include baseline, but its timestamp
            // must not postpone repair. Schedule retains the attempt backoff.
            let last = primary.and_then(Live::timestamp);
            let result = if google {
                let relist = old.is_some_and(|v| !v.models.is_empty())
                    && ready
                    && google_regular
                    && google_list_due(last, now);
                if !first && !relist {
                    continue;
                }
                GoogleSource {
                    runtime,
                    frame: &frame,
                    provider: p,
                }
                .refresh(old, stop, self.google_renewals.get())
            } else {
                if !(first || regular && s.list_due(p, last, now)) {
                    continue;
                }
                refresh_list(runtime, &frame, p, old, stop)
            };
            if report.listing_finished(runtime, &p.id, last, result) {
                wake.notify_one();
            }
        }
    }
}

pub use moepie_core::outage::ProbeQueue;

/// The listener delegates to ProbeQueue and RestTable under a short lock.
/// Only it can resolve a stable rest key to a current credential.
/// On a successful lift it also clears sink state and persists durable rests.
pub trait ProbeHost: Send + Sync + 'static {
    fn due(&self, now: Timestamp, slots: usize) -> Vec<(String, Timestamp)>;
    fn cancel(&self, key: String, until: Timestamp);
    fn ask(&self, key: String) -> impl Future<Output = bool> + Send;
    fn probed(&self, key: &str, until: Timestamp, success: bool, now: Timestamp);
}

/// Poll once a second and refill a saturated batch as soon as a slot opens.
async fn probe_loop(clock: Arc<dyn Clock>, host: Arc<impl ProbeHost>, mut stop: Stop) {
    const SLOTS: usize = 8;
    let mut asks = JoinSet::new();
    let mut tick = tokio::time::interval_at(Instant::now() + SECOND, SECOND);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! { biased;
            _ = stop.changed() => break,
            _ = asks.join_next(), if !asks.is_empty() => (),
            _ = tick.tick() => (),
        }
        if asks.len() == SLOTS {
            continue;
        }
        let slots = SLOTS - asks.len();
        let mut claims = host.due(clock.now(), slots);
        for (key, until) in claims.drain(slots.min(claims.len())..).rev() {
            host.cancel(key, until);
        }
        for (key, until) in claims {
            let (host, clock, mut signal) = (host.clone(), clock.clone(), stop.clone());
            asks.spawn(async move {
                tokio::select! { biased;
                    _ = signal.changed() => host.cancel(key,until),
                    result = timeout(SECOND * 20, host.ask(key.clone())) => {
                        host.probed(&key, until, result.unwrap_or(false), clock.now());
                    }
                }
            });
        }
    }
    while asks.join_next().await.is_some() {}
}
