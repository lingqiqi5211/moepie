//! Cross-process regression for a writer which outlives the legacy marker.
//! Only the first Bun loads the pause hooks. Both use the embedded host, its
//! actual login RPC and the same sandbox. Never manufacture a stale mtime.
use super::*;
use moepie_core::plugins::{
    Host, Init, Plugin, SignIn, Snapshot,
    environment::Environment,
    listed::{Listed, Published},
    rpc::{self, SignInNotice, login::Form},
};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::time::{Instant, sleep, timeout};

const STALL: Duration = Duration::from_millis(10_450);
const LIMIT: Duration = Duration::from_secs(30);
const ORIGINAL: &str = r#"{"seed":{"type":"api","key":"synthetic-old"}}"#;
const PROVIDER: &str = r#"export default (_, {id, expired}) => ({
    auth: {provider: id, methods: [{type: 'api'}], same: () => true},
    provider: {id, models() {
        if (expired) throw Object.assign(new Error('fixture'), {signIn:'expired'});
        return {demo: {}};
    }},
});"#;

fn sandbox() -> TestSandbox {
    let s = TestSandbox::new();
    fs::create_dir(s.path("data")).unwrap();
    fs::write(s.path("data/plugin-auth.json"), ORIGINAL).unwrap();
    fs::write(s.path("fixture.ts"), PROVIDER).unwrap();
    fs::write(s.path("pause.ts"), include_bytes!("auth_pause.ts")).unwrap();
    s
}

fn read(s: &TestSandbox, name: &str) -> Value {
    serde_json::from_slice(&fs::read(s.path(name)).unwrap()).unwrap()
}

struct Actor {
    host: Host,
    snapshot: Snapshot,
    listing: Listed,
    id: &'static str,
}

impl Actor {
    async fn new(
        s: &TestSandbox,
        id: &'static str,
        pause: Option<&'static str>,
        expired: bool,
    ) -> Self {
        let env = Environment {
            root: s.path("data"),
            cache: s.path("cache"),
            vars: s.environment(),
        };
        let exe: std::path::PathBuf = std::env::var_os("MOEPIE_TEST_BUN")
            .unwrap_or_else(|| "bun".into())
            .into();
        let mut launch = env
            .launch(
                exe.clone(),
                Arc::new(|line| assert!(!line.contains("synthetic-"))),
            )
            .unwrap();
        let init = Init {
            plugins: vec![Plugin {
                spec: id.into(),
                target: s.path("fixture.ts").to_string_lossy().into_owned(),
                options: Some(serde_json::from_value(json!({"id":id,"expired":expired})).unwrap()),
            }],
            directory: s.home().to_string_lossy().into_owned(),
            config: Default::default(),
            prefer: Default::default(),
            provider_options: Default::default(),
            serial: false,
            heavy_mb: 0,
            gateway: None,
        };
        let listing = Listed::new(&env.root, &init);
        if let Some(point) = pause {
            let preload = s.path("pause.ts");
            let main = env.cache.join("plugin-host/v1/main.ts");
            launch.command = Arc::new(move || {
                env.command(&exe, &env.root)
                    .env("MOEPIE_TEST_PAUSE", point)
                    .args(["--no-install", "--preload"])
                    .arg(&preload)
                    .arg(&main)
            });
        }
        let host = Host::new(launch, init);
        let snapshot = host.get().await.unwrap();
        assert!(snapshot.plugins[0].ok && snapshot.pid.is_some());
        Self {
            host,
            snapshot,
            listing,
            id,
        }
    }

    async fn list(&mut self) -> Arc<Published> {
        assert!(
            self.listing
                .start(&self.host, Default::default(), Some(Instant::now() + LIMIT))
        );
        self.listing.finish().await.unwrap()
    }

    async fn prepare(&self, key: &str) -> String {
        let mut form = Form {
            provider: self.id.into(),
            proxy: "direct".into(),
            ..Default::default()
        };
        if let Some((_, provider)) = self.listing.current().serving(self.id) {
            let slot = &provider.accounts[0];
            form.account.clone_from(&slot.key);
            form.binding.clone_from(&slot.binding);
        }
        let prepared = self
            .snapshot
            .api_key(form, key.into(), Instant::now() + LIMIT)
            .await
            .unwrap();
        assert_eq!(prepared.account, self.id);
        prepared.handle
    }

    async fn commit(&self, handle: String) -> Result<String, rpc::Error> {
        self.snapshot
            .commit_login(handle, Instant::now() + LIMIT)
            .await
    }
}

async fn stop(a: &Actor, b: &Actor) {
    let (left, right) = tokio::join!(a.host.shutdown(), b.host.shutdown());
    left.unwrap();
    right.unwrap();
    assert_ne!(a.snapshot.pid, b.snapshot.pid);
}

async fn paused(s: &TestSandbox, point: &str) {
    timeout(LIMIT, async {
        while fs::read_to_string(s.path("data/paused")).as_deref().ok() != Some(point) {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("writer missed its pause point");
    let lock = s.path("data/plugin-auth.json.lock");
    let owner = fs::read(&lock).unwrap();
    assert!(!owner.is_empty());
    let started = Instant::now();
    sleep(STALL).await;
    assert_eq!(fs::read(&lock).unwrap(), owner);
    let age = lock
        .metadata()
        .unwrap()
        .modified()
        .unwrap()
        .elapsed()
        .unwrap();
    eprintln!(
        "pause={point} stalled={:?} marker_age={age:?}",
        started.elapsed()
    );
    assert!(age >= Duration::from_secs(10));
}

fn release(s: &TestSandbox) {
    fs::write(s.path("data/release"), b"1").unwrap();
}

async fn double_save(point: &'static str) {
    let s = sandbox();
    let a = Actor::new(&s, "slow", Some(point), false).await;
    let b = Actor::new(&s, "peer", None, false).await;
    let first = a.prepare("synthetic-slow").await;
    let second = b.prepare("synthetic-peer").await;
    let (slow, peer) = tokio::join!(a.commit(first), async {
        paused(&s, point).await;
        let saved = b.commit(second).await;
        let confirmed = read(&s, "data/plugin-auth.json")["peer"]["key"] == "synthetic-peer";
        eprintln!("{point} before release: peer={saved:?} confirmed_on_disk={confirmed}");
        release(&s);
        (saved, confirmed)
    });
    stop(&a, &b).await;
    let file = read(&s, "data/plugin-auth.json");
    let backup = read(&s, "data/plugin-auth.json.bak");
    let present = |data: &Value| ["seed", "peer", "slow"].map(|id| data.get(id).is_some());
    eprintln!(
        "{point} after release: slow={slow:?} [seed,peer,slow] main={:?} backup={:?}",
        present(&file),
        present(&backup)
    );
    assert_eq!(peer, (Ok("peer".into()), true));
    assert_eq!(file["seed"]["key"], "synthetic-old");
    assert!(
        file["peer"]["key"] == "synthetic-peer",
        "{point}: lost acknowledged peer login"
    );
    assert_eq!(slow.as_deref(), Ok("slow"));
    assert_eq!(file["slow"]["key"], "synthetic-slow");
}

#[tokio::test]
async fn preserves_peer_after_read() {
    double_save("read").await;
}
#[tokio::test]
async fn preserves_peer_before_backup() {
    double_save("backup").await;
}
#[tokio::test]
async fn preserves_peer_before_replace() {
    double_save("replace").await;
}

async fn observation(s: &TestSandbox) -> (Actor, Arc<Published>, SignInNotice) {
    let mut observer = Actor::new(s, "seed", None, true).await;
    let published = observer.list().await;
    let notices = published.take_sign_in();
    assert_eq!(notices.len(), 1, "missing real model refusal");
    let notice = notices.into_iter().next().unwrap();
    assert_eq!(notice.said, SignIn::Expired);
    assert_eq!(notice.account, "seed");
    (observer, published, notice)
}

fn lapsed(s: &TestSandbox) -> bool {
    if !s.path("data/logins.json").exists() {
        return false;
    }
    let rows = read(s, "data/logins.json");
    rows.as_array()
        .unwrap()
        .iter()
        .any(|row| row["home"] == "seed" && row["lapsed"].is_string())
}

// The second serving check is inside write_lapse, after checking the observed
// credential revision and before the atomic update of logins.json.
fn hold_rust(root: &Path, checks: &AtomicUsize) -> bool {
    if checks.fetch_add(1, Ordering::SeqCst) == 1 {
        fs::write(root.join("paused"), "rust").unwrap();
        let end = std::time::Instant::now() + LIMIT;
        while !root.join("release").is_file() {
            assert!(std::time::Instant::now() < end, "Rust was never released");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    true
}

#[tokio::test]
async fn rust_lapse_cannot_commit_after_a_confirmed_bun_relogin() {
    let s = sandbox();
    let (observer, published, notice) = observation(&s).await;
    let mut writer = Actor::new(&s, "seed", None, false).await;
    writer.list().await;
    let handle = writer.prepare("synthetic-new").await;
    let root = s.path("data");
    let lapse = tokio::task::spawn_blocking(move || {
        let checks = AtomicUsize::new(0);
        published.note_sign_in(&root, Arc::new(SystemClock), &notice, || {
            hold_rust(&root, &checks)
        })
    });
    paused(&s, "rust").await;
    let saved = writer.commit(handle).await;
    let newer = read(&s, "data/plugin-auth.json")["seed"]["key"] == "synthetic-new";
    let before = lapsed(&s);
    release(&s);
    let applied = lapse.await.unwrap();
    stop(&observer, &writer).await;
    eprintln!(
        "Rust first: login={saved:?} confirmed_on_disk={newer} lapsed_before={before} old_write={applied:?} lapsed_after={}",
        lapsed(&s)
    );
    assert_eq!(saved.as_deref(), Ok("seed"));
    assert!(newer && !before);
    assert!(!lapsed(&s), "an older notice expired a confirmed re-login");
}

#[tokio::test]
async fn bun_holding_the_marker_excludes_rust_lapse() {
    let s = sandbox();
    let (observer, published, notice) = observation(&s).await;
    let mut writer = Actor::new(&s, "seed", Some("replace"), false).await;
    writer.list().await;
    let handle = writer.prepare("synthetic-new").await;
    let (saved, (write, stolen)) = tokio::join!(writer.commit(handle), async {
        paused(&s, "replace").await;
        let old = published.note_sign_in(&s.path("data"), Arc::new(SystemClock), &notice, || true);
        let removed = !s.path("data/plugin-auth.json.lock").try_exists().unwrap();
        release(&s);
        (old, removed)
    });
    stop(&observer, &writer).await;
    let newer = read(&s, "data/plugin-auth.json")["seed"]["key"] == "synthetic-new";
    eprintln!(
        "Bun first: old_write={write:?} marker_removed={stolen} login={saved:?} new_bytes={newer} lapsed_after={}",
        lapsed(&s)
    );
    assert!(
        !stolen && !matches!(write, Ok(true)),
        "Rust took the active Bun writer's lock"
    );
    assert_eq!(saved.as_deref(), Ok("seed"));
    assert!(newer && !lapsed(&s));
}

#[tokio::test]
async fn same_bytes_relogin_advances_version_and_rejects_the_old_notice() {
    let s = sandbox();
    let (observer, published, notice) = observation(&s).await;
    let mut writer = Actor::new(&s, "seed", None, false).await;
    let binding =
        |rows: Arc<Published>| rows.serving("seed").unwrap().1.accounts[0].binding.clone();
    let prior = binding(writer.list().await);
    let file = s.path("data/plugin-auth.json");
    let before = fs::metadata(&file).unwrap().modified().unwrap();
    let saved = writer.commit(writer.prepare("synthetic-old").await).await;
    let after = fs::metadata(&file).unwrap().modified().unwrap();
    let current = binding(writer.list().await);
    let applied = published.note_sign_in(&s.path("data"), Arc::new(SystemClock), &notice, || true);
    stop(&observer, &writer).await;
    eprintln!(
        "same bytes: version_advanced={} binding_changed={} old_write={applied:?} lapsed={}",
        after > before,
        prior != current,
        lapsed(&s)
    );
    assert_eq!(saved.as_deref(), Ok("seed"));
    assert_eq!(fs::read(&file).unwrap(), ORIGINAL.as_bytes());
    assert!(after > before && prior != current);
    assert!(matches!(
        applied,
        Err(moepie_core::accounts::Error::Conflict)
    ));
    assert!(!lapsed(&s));
}
