#[path = "live_refresh/probes.rs"]
mod probes;
#[path = "live_refresh/recovery.rs"]
mod recovery;
#[path = "live_refresh/stop.rs"]
mod stop;

use axum::{Router, http::StatusCode};
use moepie_core::{
    clock::{Clock, Timestamp},
    gateway_settings::{GatewayFile, GatewaySettings, Inputs},
    outage::{Options, Reply, RestTable, Target, classify},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_gateway::live::Live;
use moepie_server::{
    live::Runtime,
    refresh::{ProbeHost, ProbeQueue, Workers},
};
use std::{
    future::pending,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    task::yield_now,
    time::{Instant, advance},
};

const SECOND: Duration = Duration::from_secs(1);
struct Time(Instant);
impl Clock for Time {
    fn now(&self) -> Timestamp {
        Timestamp::UNIX_EPOCH + self.0.elapsed()
    }
}
async fn step(seconds: u32) {
    advance(SECOND * seconds).await;
    yield_now().await;
}
// Keep simulated time stationary while real loopback I/O and blocking file
// work drain. Otherwise Tokio can advance straight to the HTTP timeout.
async fn wait_for(label: &str, mut done: impl FnMut() -> bool) {
    // A yield count depends on executor speed. Bound only the real I/O
    // wait here, leaving the simulated schedule and HTTP deadlines frozen.
    let guard = std::time::Instant::now();
    while guard.elapsed() < Duration::from_secs(15) {
        if done() {
            return;
        }
        yield_now().await;
    }
    panic!("worker did not reach {label}");
}
// For publication and later beats, a completed HTTP exchange does not mean
// that the blocking job has returned or that the watcher's retry has fired.
// Throttle the paused clock independently of executor speed. Never catch up
// after descheduling: real I/O must get a turn before each simulated second.
// The 15s guard still covers the entire wait, including advances.
async fn drive_until(label: &str, ready: impl Fn() -> bool) {
    drive_every(Duration::from_millis(80), label, ready).await;
}
/// While a listing request is open, its eight simulated seconds must outlast
/// the whole guard, or slow file work would cost it the reply.
async fn crawl_until(label: &str, ready: impl Fn() -> bool) {
    drive_every(Duration::from_secs(5), label, ready).await;
}
async fn drive_every(real: Duration, label: &str, ready: impl Fn() -> bool) {
    let ticks = async {
        loop {
            let tick = std::time::Instant::now();
            while tick.elapsed() < real {
                yield_now().await;
            }
            step(1).await;
        }
    };
    wait_or_tick(label, ready, ticks).await;
}
async fn wait_or_tick(label: &str, ready: impl Fn() -> bool, ticks: impl Future<Output = ()>) {
    tokio::select! {
        biased;
        () = wait_for(label, ready) => (),
        () = ticks => unreachable!(),
    }
}
#[tokio::test(start_paused = true)]
async fn ready_beat_precedes_an_overdue_tick() {
    let now = Instant::now();
    for _ in 0..128 {
        wait_or_tick("already ready", || true, async {
            step(1).await;
            pending().await
        })
        .await;
        assert_eq!(Instant::now(), now);
    }
}
async fn listener() -> (TcpListener, String) {
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = tcp.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    (tcp, format!("http://{addr}"))
}
#[tokio::test(start_paused = true)]
async fn directory_and_metadata_stagger_retry_and_publish() {
    let (tcp, base) = listener().await;
    let hits = Arc::new(AtomicUsize::new(0));
    let count = hits.clone();
    let app = Router::new()
        .route(
            "/metadata",
            axum::routing::get(move || {
                let n = count.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n == 0 {
                        (StatusCode::SERVICE_UNAVAILABLE, "failed")
                    } else {
                        (
                            StatusCode::OK,
                            r#"{"vendor":{"models":{"fresh":{"limit":{"context":12345}}}}}"#,
                        )
                    }
                }
            }),
        )
        .route(
            "/v1/models",
            axum::routing::get(|| async { r#"{"data":[{"id":"fresh"}]}"# }),
        );
    let server = tokio::spawn(async move {
        axum::serve(tcp, app).await.unwrap();
    });
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let clock = Arc::new(Time(Instant::now()));
    Inputs::initialize(root, GatewaySettings::default()).unwrap();
    // The stagger test needs overdue metadata, not a full bundled catalog
    // rebuild on every forced reload while three test binaries share a CPU.
    std::fs::write(
        root.join("v2/models.dev.json"),
        r#"{"fetched":"1969-12-29T00:00:00Z","api":{"vendor":{"models":{"old":{"limit":{"context":42}}}}}}"#,
    )
    .unwrap();
    let mut p = ProviderSettings::new("p");
    p.endpoints.chat = Some(format!("{base}/v1"));
    p.discovery.insert(
        "refreshEvery".into(),
        serde_json::value::to_raw_value("10m").unwrap(),
    );
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    let runtime = Arc::new(Runtime::open(root, clock).unwrap());
    let workers = Workers::with_metadata(runtime.clone(), format!("{base}/metadata"));
    yield_now().await;
    step(4).await;
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    step(1).await;
    wait_for("first metadata attempt", || {
        hits.load(Ordering::SeqCst) == 1
    })
    .await;
    assert!(runtime.current().catalog.lookup("p/fresh").is_none());
    // The 30s list timer is due. Wait for its own publication signal without
    // moving the independent 120s metadata retry past this assertion.
    step(30).await;
    wait_for("model list publication", || {
        runtime.current().catalog.lookup("p/fresh").is_some()
    })
    .await;
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    let serial = runtime.current().serial;
    step(121).await;
    drive_until("metadata retry", || hits.load(Ordering::SeqCst) == 2).await;
    wait_for("metadata publication", || runtime.current().serial > serial).await;
    let saved = moepie_core::catalog::MetadataCache::new(&root.join("v2"))
        .load()
        .unwrap();
    assert_eq!(saved.metadata.context("fresh"), 12345);
    workers.shutdown().await.unwrap();
    assert_eq!(Arc::strong_count(&runtime), 1);
    step(7200).await;
    assert_eq!(hits.load(Ordering::SeqCst), 2);
    server.abort();
    let _ = server.await;
}

struct Probes {
    state: Mutex<(RestTable, ProbeQueue)>,
    calls: AtomicUsize,
    inflight: AtomicUsize,
    hang: bool,
}
struct Active<'a>(&'a AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}
impl ProbeHost for Probes {
    fn due(&self, now: Timestamp, slots: usize) -> Vec<(String, Timestamp)> {
        let mut state = self.state.lock().unwrap();
        let (table, queue) = &mut *state;
        queue.take(table, now, slots)
    }
    fn cancel(&self, key: String, until: Timestamp) {
        self.state.lock().unwrap().1.cancel(key, until);
    }
    async fn ask(&self, key: String) -> bool {
        assert!(key.starts_with("sample#"));
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.inflight.fetch_add(1, Ordering::SeqCst);
        let _guard = Active(&self.inflight);
        if self.hang { pending().await } else { true }
    }
    fn probed(&self, key: &str, until: Timestamp, success: bool, now: Timestamp) {
        self.state
            .lock()
            .unwrap()
            .0
            .probed(key, until, success, now);
    }
}
fn probes(now: Timestamp, hang: bool) -> Arc<Probes> {
    let t = Target {
        key: "sample#id",
        model: "alpha",
        list_probe: true,
        ..Default::default()
    };
    let mut table = RestTable::default();
    let mut at = now - SECOND * 60;
    for _ in 0..2 {
        let reply = Reply {
            status: 503,
            body: b"down",
            headers: &Default::default(),
            now: at,
        };
        let rest = classify(t, reply, &Options::default(), &table)
            .unwrap()
            .rest
            .unwrap();
        let end = rest.until;
        table.record(rest, at);
        at = end;
    }
    assert_eq!(
        table.get(t.key, now).unwrap().probe,
        Some(now + SECOND * 60)
    );
    Arc::new(Probes {
        state: Mutex::new((table, ProbeQueue::default())),
        calls: AtomicUsize::new(0),
        inflight: AtomicUsize::new(0),
        hang,
    })
}
#[tokio::test(start_paused = true)]
async fn only_a_running_listener_probes_and_shutdown_joins_pending_io() {
    for hang in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(Time(Instant::now()));
        let runtime =
            Arc::new(Runtime::create(dir.path(), Default::default(), clock.clone()).unwrap());
        let host = probes(clock.now(), hang);
        let (tcp, base) = listener().await;
        let accepted = Arc::new(AtomicUsize::new(0));
        let connected = accepted.clone();
        let request = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let (mut stream, _) = tcp.accept().await.unwrap();
            let mut buf = [0; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            assert!(buf[..n].starts_with(b"GET "));
            connected.store(1, Ordering::SeqCst);
            stream.read(&mut buf).await.unwrap()
        });
        assert_eq!(host.calls.load(Ordering::SeqCst), 0);
        let mut workers = Workers::with_metadata(runtime.clone(), format!("{base}/hang"));
        workers.probes(clock.clone(), host.clone());
        yield_now().await;
        step(59).await;
        wait_for("pending request", || accepted.load(Ordering::SeqCst) == 1).await;
        assert_eq!(host.calls.load(Ordering::SeqCst), 0);
        step(1).await;
        wait_for("first probe", || host.calls.load(Ordering::SeqCst) == 1).await;
        workers.shutdown().await.unwrap();
        assert_eq!(request.await.unwrap(), 0);
        assert_eq!(host.inflight.load(Ordering::SeqCst), 0);
        assert_eq!(Arc::strong_count(&host), 1);
        assert_eq!(Arc::strong_count(&runtime), 1);
        assert_eq!(
            host.state
                .lock()
                .unwrap()
                .0
                .get("sample#id", clock.now())
                .is_some(),
            hang
        );
    }
}

#[tokio::test(start_paused = true)]
async fn watcher_rebuilds_at_expiry_without_a_notification() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let clock = Arc::new(Time(Instant::now()));
    let mut settings = GatewaySettings::default();
    settings
        .provider_off_until
        .insert("p".into(), clock.now() + SECOND * 2);
    Inputs::initialize(root, settings).unwrap();
    let (listener, base) = listener().await;
    let mut provider = ProviderSettings::new("p");
    provider.endpoints.chat = Some(format!("{base}/v1"));
    provider.models.push("sample".into());
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
    let runtime = Arc::new(Runtime::open(root, clock).unwrap());
    let before = runtime.current();
    assert!(!before.providers.get("p").unwrap().enabled);
    let workers = Workers::with_metadata(runtime.clone(), base);
    yield_now().await;
    step(2).await;
    wait_for("provider recovery", || runtime.current().serial == 2).await;
    assert!(runtime.current().providers.get("p").unwrap().enabled);
    assert!(runtime.current().catalog.lookup("p/sample").is_some());
    assert!(before.catalog.lookup("p/sample").is_none());
    workers.shutdown().await.unwrap();
    drop(listener);
}

#[tokio::test(start_paused = true)]
async fn watcher_reports_an_unreadable_rule_and_recovers_on_notification() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Arc::new(
        Runtime::create(
            dir.path(),
            Default::default(),
            Arc::new(Time(Instant::now())),
        )
        .unwrap(),
    );
    let (tcp, base) = listener().await;
    let workers = Workers::with_metadata(runtime.clone(), base);
    let problems = workers.problems();
    let path = GatewayFile::path(dir.path());
    let saved = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    workers.changed();
    wait_for("error report", || problems.borrow().is_some()).await;
    assert!(problems.borrow().as_deref().unwrap().contains("missing"));
    assert_eq!(runtime.current().serial, 1);
    moepie_core::fs_store::write_atomic(&path, &saved, moepie_core::fs_store::Access::Private)
        .unwrap();
    workers.changed();
    step(1).await;
    drive_until("repair", || problems.borrow().is_none()).await;
    assert_eq!(runtime.current().serial, 1);
    workers.shutdown().await.unwrap();
    drop(tcp);
}
