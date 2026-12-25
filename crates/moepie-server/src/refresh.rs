//! Owned by the serving listener only. No task starts on a configuration read.
use crate::live::{Frame, Runtime};
use moepie_core::{
    catalog::{
        FIRST_LIST_CHECK, FetchError, Fetcher, LIST_CHECK, LiveCache, METADATA_CHECK,
        MetadataCache, Schedule,
    },
    clock::{Clock, Timestamp},
    providers::{ProviderFile, ProviderSettings},
};
use std::{collections::HashMap, future::Future, sync::Arc, time::Duration};
use tokio::{
    runtime::Handle,
    sync::{Notify, watch},
    task::{JoinHandle, JoinSet, spawn_blocking},
    time::{Instant, sleep, timeout},
};

const SECOND: Duration = Duration::from_secs(1);
const INITIAL: Duration = Duration::from_secs(15);
type Stop = watch::Receiver<()>;

/// One stop signal and one coalescing notification. Shutdown joins the disk
/// workers too. Dropping a handle without shutdown still signals cancellation.
pub struct Workers {
    stop: watch::Sender<()>,
    wake: Arc<Notify>,
    tasks: Vec<JoinHandle<()>>,
    problems: watch::Receiver<Option<String>>,
}
impl Workers {
    pub fn start(runtime: Arc<Runtime>) -> Self {
        Self::with_metadata(runtime, MetadataCache::API.to_owned())
    }
    /// `api` is a trusted service endpoint supplied by the embedding host.
    pub fn with_metadata(runtime: Arc<Runtime>, api: String) -> Self {
        let (stop, signal) = watch::channel(());
        let (report, problems) = watch::channel(None);
        let wake = Arc::new(Notify::new());
        let tasks = vec![
            tokio::spawn(watch_files(
                runtime.clone(),
                wake.clone(),
                report,
                signal.clone(),
            )),
            tokio::spawn(lists(runtime.clone(), wake.clone(), signal.clone())),
            tokio::spawn(metadata(runtime, api, wake.clone(), signal)),
        ];
        Self {
            stop,
            wake,
            tasks,
            problems,
        }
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

async fn watch_files(
    runtime: Arc<Runtime>,
    wake: Arc<Notify>,
    report: watch::Sender<Option<String>>,
    mut stop: Stop,
) {
    let mut verify = Instant::now() + LIST_CHECK;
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
            verify = Instant::now() + LIST_CHECK;
        }
        let source = runtime.clone();
        let result = spawn_blocking(move || {
            if forced {
                source.reload()
            } else {
                source.poll()
            }
        })
        .await;
        let problem = match result {
            Ok(Ok(_)) => None,
            Ok(Err(e)) => Some(e.to_string()),
            Err(_) => Some("gateway assembly worker failed".into()),
        };
        let failed = problem.is_some();
        report.send_if_modified(|old| {
            if *old == problem {
                return false;
            }
            *old = problem;
            true
        });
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

async fn metadata(runtime: Arc<Runtime>, api: String, wake: Arc<Notify>, mut stop: Stop) {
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
        let (cache, api, mut signal) = (cache.clone(), api.clone(), stop.clone());
        let result = spawn_blocking(move || {
            let fetcher = Fetcher::new(frame.connections.clients.as_ref());
            run(&mut signal, cache.refresh(&fetcher, &api, now)).map(|r| r.is_ok())
        })
        .await;
        let ok = match result {
            Ok(Some(ok)) => ok,
            Ok(None) => break,
            Err(_) => false,
        };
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
}
async fn lists(runtime: Arc<Runtime>, wake: Arc<Notify>, mut stop: Stop) {
    let mut state = Lists {
        regular: Some(Instant::now() + FIRST_LIST_CHECK),
        ..Default::default()
    };
    while wait(&mut stop, INITIAL).await {
        let (source, mut signal, changed) = (runtime.clone(), stop.clone(), wake.clone());
        let job = spawn_blocking(move || {
            state.beat(&source, &mut signal, &changed);
            state
        });
        let Ok(next) = job.await else {
            break;
        };
        state = next;
    }
}
impl Lists {
    fn beat(&mut self, runtime: &Runtime, stop: &mut Stop, wake: &Notify) {
        let frame = runtime.pin();
        let providers = &frame.generation.providers;
        self.schedules.retain(|id, _| providers.get(id).is_some());
        let regular = self.regular.is_none_or(|at| Instant::now() >= at);
        if regular {
            self.regular = Some(Instant::now() + LIST_CHECK);
        }
        let dir = runtime.root.join("v2");
        for p in &providers.providers {
            if stopping(stop) {
                break;
            }
            if !p.enabled {
                continue;
            }
            let cache = LiveCache::new(&dir, &p.id);
            let now = runtime.clock.now();
            let old = cache.load().ok().flatten().map(|v| v.value);
            let s = self.schedules.entry(p.id.clone()).or_default();
            let first = s.initial_due(p, old.as_deref(), p.ready(now), now);
            let last = old.as_ref().and_then(|l| l.timestamp());
            if !(first || regular && s.list_due(p, last, now)) {
                continue;
            }
            let op = refresh_list(runtime, &frame, p, &cache, old.as_deref());
            match run(stop, op) {
                Some(Ok(())) => wake.notify_one(),
                Some(Err(_)) => (), // Schedule already recorded this attempt.
                None => break,
            }
        }
    }
}
async fn refresh_list(
    runtime: &Runtime,
    frame: &Frame,
    p: &ProviderSettings,
    cache: &LiveCache,
    old: Option<&moepie_core::catalog::Live>,
) -> Result<(), FetchError> {
    let fetcher = Fetcher::new(frame.connections.clients.as_ref());
    let result = cache
        .refresh(&fetcher, p, &frame.db, runtime.clock.now())
        .await?;
    let file = ProviderFile::open(&runtime.root.join("v2/providers.json"))
        .map_err(|_| FetchError::Cache)?;
    result
        .apply(
            &file,
            p,
            old,
            &frame.generation.settings.preferences,
            &frame.db,
        )
        .map_err(|_| FetchError::Conflict)
}

/// The listener implements due/probed with RestTable's identically named
/// methods. Only it can resolve a stable rest key to a current credential.
/// On a successful lift it also clears sink state and persists durable rests.
pub trait ProbeHost: Send + Sync + 'static {
    fn due(&self, now: Timestamp) -> Vec<(String, Timestamp)>;
    fn ask(&self, key: String) -> impl Future<Output = bool> + Send;
    fn probed(&self, key: &str, until: Timestamp, success: bool, now: Timestamp);
}

/// Up to eight active probes. A claim belongs to (rest key, exact deadline).
/// Cancellation completes pending claims as failures, never as a lift.
async fn probe_loop(clock: Arc<dyn Clock>, host: Arc<impl ProbeHost>, mut stop: Stop) {
    while wait(&mut stop, SECOND).await {
        let mut asks = JoinSet::new();
        for (key, until) in host.due(clock.now()) {
            if asks.len() >= 8 {
                asks.join_next().await;
            }
            if stopping(&stop) || clock.now() >= until {
                host.probed(&key, until, false, clock.now());
                continue;
            }
            let (host, clock, mut signal) = (host.clone(), clock.clone(), stop.clone());
            asks.spawn(async move {
                let success = tokio::select! { biased;
                    _ = signal.changed() => false,
                    result = timeout(SECOND * 20, host.ask(key.clone())) => result.unwrap_or(false),
                };
                host.probed(&key, until, success, clock.now());
            });
        }
        while asks.join_next().await.is_some() {}
    }
}
