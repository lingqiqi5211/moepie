//! Exercise the real Rust commit worker and embedded Bun host with isolated data.
#[path = "auth_contention_lapse.rs"]
mod lapse;
#[path = "auth_late.rs"]
mod late;
#[path = "auth_service.rs"]
mod service;
#[path = "auth_contention_support.rs"]
mod support;

use super::{OBSERVER, Step};
use crate::plugins::{ErrorCode, rpc};
use std::{
    env, fs,
    fs::TryLockError,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant as WallClock},
};
use support::{Actor, LockFileId, POINT, ROLE, Rig, finish, signal, wait_for_signal};
use tokio::time::{Instant, sleep, timeout};

const STALL: Duration = Duration::from_millis(10_450);
const LIMIT: Duration = Duration::from_secs(30);
const QUICK: Duration = Duration::from_millis(700);
const ORIGINAL: &str = r#"{"seed":{"type":"api","key":"synthetic-old"}}"#;

struct Case {
    root: PathBuf,
    control: PathBuf,
}

struct Pause {
    root: PathBuf,
    point: String,
    control: PathBuf,
    claimed: AtomicBool,
}

// Only the re-executed test worker installs a pause for its own data directory.
static PAUSE: OnceLock<Pause> = OnceLock::new();

impl Pause {
    fn install(case: &Case, point: String) {
        OBSERVER.set(observe).unwrap();
        assert!(
            PAUSE
                .set(Self {
                    root: case.root.canonicalize().unwrap(),
                    point,
                    control: case.control.clone(),
                    claimed: AtomicBool::new(false),
                })
                .is_ok()
        );
    }

    fn owns(&self, root: &Path) -> bool {
        self.root == root || root.canonicalize().is_ok_and(|path| path == self.root)
    }
}

pub(super) fn pause(root: &Path, point: &str) {
    let Some(pause) = PAUSE
        .get()
        .filter(|pause| pause.point == point && pause.owns(root))
    else {
        return;
    };
    if pause.claimed.swap(true, Ordering::Relaxed) {
        return;
    }
    signal(&pause.control, "paused");
    let until = WallClock::now() + LIMIT;
    while !wait_for_signal(&pause.control, "release") {
        if wait_for_signal(&pause.control, "exit-held") {
            std::process::exit(0);
        }
        assert!(
            WallClock::now() < until,
            "parent missed release for {point}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

fn observe(root: &Path, step: Step) {
    match step {
        Step::Read => pause(root, "read"),
        Step::Backup => pause(root, "backup"),
        Step::Replace => pause(root, "replace"),
        Step::Queued => {
            if let Some(p) = PAUSE.get().filter(|p| p.owns(root))
                && p.claimed.load(Ordering::Acquire)
                && wait_for_signal(&p.control, "observe-queue")
            {
                signal(&p.control, "peer-queued");
            }
        }
        Step::Locked => pause(root, "locked"),
    }
}

fn end() -> Instant {
    Instant::now() + LIMIT
}

async fn assert_busy(actor: &Actor, handle: String) {
    let start = Instant::now();
    assert_eq!(
        actor.commit(handle).await,
        Err(rpc::Error::Operation(ErrorCode::AuthBusy))
    );
    let elapsed = start.elapsed();
    assert!(
        (Duration::from_millis(750)..Duration::from_millis(2500)).contains(&elapsed),
        "expected a roughly one-second lock wait, got {elapsed:?}"
    );
}

fn assert_lock_held(case: &Case, identity: &LockFileId) {
    let named = case.lock_file();
    assert_eq!(
        &LockFileId::of(&named),
        identity,
        "credential lock was replaced"
    );
    assert!(
        matches!(named.try_lock(), Err(TryLockError::WouldBlock)),
        "paused writer lost the OS lock"
    );
}

fn assert_lock_released(case: &Case, identity: &LockFileId) {
    let named = case.lock_file();
    assert_eq!(
        &LockFileId::of(&named),
        identity,
        "credential lock was replaced"
    );
    named.try_lock().expect("writer left its OS lock held");
}

async fn slow(case: &Case, cleanup_bun: bool) {
    let exit = (cleanup_bun && cfg!(unix)).then(|| case.control.join("bun-exited"));
    let actor = Actor::launch(case, "slow", false, exit).await;
    let handle = actor.prepare("synthetic-slow").await;
    case.signal("a-ready");
    case.wait("start-a").await;
    assert_eq!(actor.commit(handle).await.as_deref(), Ok("slow"));
    actor.stop().await;
}

async fn read_seed(actor: &mut Actor) -> String {
    let rows = actor.list().await;
    let (_, seed) = rows.serving("seed").unwrap();
    let [slot] = seed.accounts.as_slice() else {
        panic!("seed should have one account");
    };
    assert_eq!(slot.key, "seed");
    assert!(!slot.binding.is_empty());
    slot.binding.clone()
}

async fn peer(case: &Case, expect_busy: bool) {
    let mut actor = Actor::new(case, "peer", false).await;
    let seed = read_seed(&mut actor).await;
    let pending = if expect_busy {
        Some(actor.prepare("synthetic-peer").await)
    } else {
        None
    };
    case.signal("b-ready");
    case.wait("read-b").await;
    let bytes = case.bytes();
    timeout(QUICK, async {
        for _ in 0..3 {
            assert_eq!(read_seed(&mut actor).await, seed);
            assert_eq!(case.bytes(), bytes);
        }
    })
    .await
    .expect("credential reads waited for the writer's lock");
    case.signal("b-read");
    // A failed login handle is consumed. Retry by preparing a new operation.
    if let Some(handle) = pending {
        case.wait("try-b").await;
        assert_busy(&actor, handle).await;
        case.signal("b-busy");
    }
    case.wait("fresh-b").await;
    let fresh = actor.prepare("synthetic-peer").await;
    assert_eq!(actor.commit(fresh).await.as_deref(), Ok("peer"));
    let rows = actor.list().await;
    assert_eq!(rows.serving("peer").unwrap().1.accounts[0].key, "peer");
    assert_eq!(case.auth()["peer"]["key"], "synthetic-peer");
    actor.stop().await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriterEnd {
    Save,
    Exit,
    Kill,
}

async fn paused_save(point: &str, ending: WriterEnd) {
    let scenario = Rig::new();
    let case = &scenario.case;
    let saves = ending == WriterEnd::Save;
    let mut a = scenario.spawn(if saves { "slow" } else { "stoppable" }, point);
    let b = scenario.spawn(if saves { "peer" } else { "peer-after-stop" }, "");
    assert_ne!(a.id(), b.id());
    case.wait("a-ready").await;
    case.wait("b-ready").await;
    case.signal("start-a");
    case.wait("paused").await;
    let identity = LockFileId::of(&case.lock_file());
    let bytes = case.before_replace(point);
    assert_lock_held(case, &identity);
    if saves {
        let held_since = WallClock::now();
        sleep(STALL + Duration::from_millis(25)).await;
        assert!(held_since.elapsed() > STALL);
    }
    case.signal("read-b");
    case.wait("b-read").await;
    if !saves {
        if ending == WriterEnd::Exit {
            case.signal("exit-held");
            finish(a).await;
        } else {
            assert!(!a.kill().await.unwrap().success());
        }
        assert_eq!(case.bytes(), bytes);
    } else {
        case.signal("try-b");
        case.wait("b-busy").await;
        assert_eq!(
            case.bytes(),
            bytes,
            "peer touched main or backup while A held the lock"
        );
        assert_lock_held(case, &identity);
        case.signal("release");
        finish(a).await;
        assert_eq!(case.auth()["slow"]["key"], "synthetic-slow");
        assert_eq!(case.bytes()[1], ORIGINAL.as_bytes());
    }
    assert_lock_released(case, &identity);
    let previous = case.bytes()[0].clone();
    case.signal("fresh-b");
    finish(b).await;
    let file = case.auth();
    assert_eq!(file["seed"]["key"], "synthetic-old");
    assert_eq!(file["peer"]["key"], "synthetic-peer");
    if saves {
        assert_eq!(file["slow"]["key"], "synthetic-slow");
    } else {
        assert!(file.get("slow").is_none());
    }
    assert_eq!(
        case.bytes()[1],
        previous,
        "backup lost the previous committed map"
    );
    assert_lock_released(case, &identity);
    #[cfg(unix)]
    if !saves {
        case.wait("bun-exited").await;
    }
}

#[tokio::test]
async fn preserves_peer_after_read() {
    paused_save("read", WriterEnd::Save).await;
}

#[tokio::test]
async fn preserves_peer_before_backup() {
    paused_save("backup", WriterEnd::Save).await;
}

#[tokio::test]
async fn preserves_peer_before_replace() {
    paused_save("replace", WriterEnd::Save).await;
}

#[tokio::test]
async fn writer_exit_releases_the_kernel_lock() {
    for point in ["read", "backup", "replace"] {
        paused_save(point, WriterEnd::Exit).await;
    }
}

#[tokio::test]
async fn killed_writer_releases_the_kernel_lock() {
    for point in ["read", "backup", "replace"] {
        paused_save(point, WriterEnd::Kill).await;
    }
}

#[tokio::test]
async fn two_sessions_in_one_service_queue_on_the_same_root() {
    let scenario = Rig::new();
    finish(scenario.spawn("queue", "read")).await;
}

async fn queue(case: &Case) {
    let left = Actor::new(case, "slow", false).await;
    let right = Actor::new(case, "peer", false).await;
    assert_ne!(left.snapshot.pid, right.snapshot.pid);
    assert!(!left.snapshot.same_generation(&right.snapshot));
    let a = left.prepare("synthetic-slow").await;
    let b = right.prepare("synthetic-peer").await;
    case.signal("observe-queue");
    let (saved_a, saved_b, ()) = tokio::join!(
        left.commit(a),
        async {
            case.wait("paused").await;
            right.commit(b).await
        },
        async {
            case.wait("paused").await;
            case.wait_for("peer-queued", QUICK).await;
            case.before_replace("read");
            case.signal("release");
        }
    );
    assert_eq!(saved_a.as_deref(), Ok("slow"));
    assert_eq!(saved_b.as_deref(), Ok("peer"));
    left.stop().await;
    right.stop().await;
    let auth = case.auth();
    let backup: serde_json::Value = serde_json::from_slice(&case.bytes()[1]).unwrap();
    assert_eq!(auth["seed"]["key"], "synthetic-old");
    assert_eq!(auth["slow"]["key"], "synthetic-slow");
    assert_eq!(auth["peer"]["key"], "synthetic-peer");
    assert_eq!(backup["slow"], auth["slow"]);
    assert!(backup.get("peer").is_none());
}

#[tokio::test]
async fn queued_login_rechecks_the_original_config_even_if_length_and_mtime_match() {
    let rig = Rig::new();
    finish(rig.spawn("config", "read")).await;
}

async fn config_changed(case: &Case) {
    let file = case.root.join("plugins.json");
    fs::write(&file, b"[1]").unwrap();
    let stamp = fs::metadata(&file).unwrap().modified().unwrap();
    let actor = Actor::new(case, "peer", false).await;
    let handle = actor.prepare("synthetic-peer").await;
    let config = rpc::login::ConfigRevision::read(&case.root).unwrap();
    let initial = case.bytes();
    let (saved, ()) = tokio::join!(
        actor.snapshot.commit_login_checked(handle, config, end()),
        async {
            case.wait("paused").await;
            fs::write(&file, b"[2]").unwrap();
            let modified = fs::OpenOptions::new().write(true).open(&file).unwrap();
            modified.set_modified(stamp).unwrap();
            let meta = modified.metadata().unwrap();
            assert_eq!((meta.len(), meta.modified().unwrap()), (3, stamp));
            drop(modified);
            case.signal("release");
        }
    );
    assert_eq!(saved, Err(rpc::Error::Operation(ErrorCode::AccountChanged)));
    assert_eq!(case.bytes(), initial);
    actor.stop().await;
}

#[tokio::test]
async fn idle_legacy_host_or_uncertain_marker_refuses_a_real_login() {
    let scenario = Rig::new();
    let case = &scenario.case;
    let actor = Actor::new(case, "peer", false).await;
    let initial = case.bytes();
    let runtime = case.root.join(".moepie-runtime");
    fs::create_dir_all(&runtime).unwrap();
    let lease = fs::File::create_new(runtime.join("run-0123456789abcdef0123456789abcdef")).unwrap();
    lease.try_lock().unwrap();
    let marker = case.root.join("plugin-auth.json.lock");
    for owner in [None, Some("active"), Some("")] {
        if let Some(body) = owner {
            fs::write(&marker, body).unwrap();
            if body.is_empty() {
                lease.unlock().unwrap();
            }
        }
        let handle = actor.prepare("synthetic-peer").await;
        assert_eq!(
            actor.commit(handle).await,
            Err(rpc::Error::Operation(ErrorCode::AuthLegacy))
        );
        assert_eq!(case.bytes(), initial);
        if let Some(body) = owner {
            assert_eq!(fs::read(&marker).unwrap(), body.as_bytes());
        } else {
            assert!(!marker.exists());
        }
    }
    fs::remove_file(marker).unwrap();
    let current =
        fs::File::create_new(runtime.join("run-auth-0123456789abcdef0123456789abcdef")).unwrap();
    current.try_lock().unwrap();
    let fresh = actor.prepare("synthetic-peer").await;
    assert_eq!(actor.commit(fresh).await.as_deref(), Ok("peer"));
    assert_eq!(case.auth()["peer"]["key"], "synthetic-peer");
    assert_eq!(case.bytes()[1], initial[0]);
    actor.stop().await;
}

#[tokio::test]
async fn worker() {
    let Ok(role) = env::var(ROLE) else {
        return;
    };
    let case = Case::open(&env::current_dir().unwrap());
    let point = env::var(POINT).unwrap();
    if !point.is_empty() {
        Pause::install(&case, point);
    }
    match role.as_str() {
        "slow" => slow(&case, false).await,
        "stoppable" => slow(&case, true).await,
        "peer" => peer(&case, true).await,
        "peer-after-stop" => peer(&case, false).await,
        "config" => config_changed(&case).await,
        "queue" => queue(&case).await,
        _ => lapse::worker(&case, &role).await,
    }
}
