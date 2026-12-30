use super::{
    Actor, Case, LIMIT, LockFileId, ORIGINAL, QUICK, Rig, STALL, assert_busy, assert_lock_held,
    finish, pause,
};
use crate::{
    accounts::Error,
    clock::SystemClock,
    plugins::{SignIn, listed::Published, rpc::SignInNotice},
};
use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::time::{Instant, sleep, timeout};

async fn observation(case: &Case) -> (Actor, Arc<Published>, SignInNotice) {
    let mut observer = Actor::new(case, "seed", true).await;
    let published = observer.list().await;
    let [notice] = exactly_one(&published).await;
    assert_eq!(notice.said, SignIn::Expired);
    assert_eq!(notice.account, "seed");
    (observer, published, notice)
}

async fn exactly_one(published: &Published) -> [SignInNotice; 1] {
    timeout(LIMIT, async {
        loop {
            let notices = published.take_sign_in();
            if !notices.is_empty() {
                return notices
                    .try_into()
                    .ok()
                    .expect("expected exactly one sign-in notice");
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("expected a real sign-in notification")
}

fn apply(case: &Case, published: &Arc<Published>, notice: &SignInNotice) -> Result<bool, Error> {
    published.note_sign_in(&case.root, Arc::new(SystemClock), notice, || true)
}

#[tokio::test]
async fn rust_lapse_cannot_commit_after_a_confirmed_bun_relogin() {
    let scenario = Rig::new();
    let case = &scenario.case;
    let lapse = scenario.spawn("lapse-first", "lapse");
    let login = scenario.spawn("login-after-lapse", "");
    case.wait("a-ready").await;
    case.wait("b-ready").await;
    case.signal("start-a");
    case.wait("paused").await;
    let identity = LockFileId::of(&case.lock_file());
    let bytes = case.before_replace("lapse");
    sleep(STALL).await;
    case.signal("try-b");
    case.wait("b-busy").await;
    assert_lock_held(case, &identity);
    assert_eq!(case.bytes(), bytes);
    assert!(!case.lapsed());
    case.signal("release");
    case.wait("lapse-applied").await;
    assert!(case.lapsed());
    case.signal("fresh-b");
    finish(login).await;
    assert_eq!(case.auth()["seed"]["key"], "synthetic-new");
    assert!(
        !case.lapsed(),
        "real renewed notice did not clear the lapse"
    );
    case.signal("check-old");
    finish(lapse).await;
    assert!(!case.lapsed(), "old notice expired the confirmed re-login");
}

async fn lapse_first(case: &Case) {
    let (observer, published, notice) = observation(case).await;
    case.signal("a-ready");
    case.wait("start-a").await;
    let checks = AtomicUsize::new(0);
    // The second serving check is inside write_lapse after matching the old
    // credential version and before atomically updating logins.json.
    let result = published.note_sign_in(&case.root, Arc::new(SystemClock), &notice, || {
        if checks.fetch_add(1, Ordering::Relaxed) == 1 {
            pause(&case.root, "lapse");
        }
        true
    });
    assert!(result.unwrap());
    case.signal("lapse-applied");
    case.wait("check-old").await;
    assert!(matches!(
        apply(case, &published, &notice),
        Err(Error::Conflict)
    ));
    observer.stop().await;
}

async fn login_after_lapse(case: &Case) {
    let mut writer = Actor::new(case, "seed", false).await;
    writer.list().await;
    let handle = writer.prepare("synthetic-new").await;
    case.signal("b-ready");
    case.wait("try-b").await;
    assert_busy(&writer, handle).await;
    case.signal("b-busy");
    case.wait("fresh-b").await;
    let handle = writer.prepare("synthetic-new").await;
    assert_eq!(writer.commit(handle).await.as_deref(), Ok("seed"));
    let publication = writer.list().await;
    let [renewed] = exactly_one(&publication).await;
    assert_eq!(renewed.said, SignIn::Renewed);
    assert_eq!(renewed.account, "seed");
    assert!(
        case.lapsed(),
        "the lapse disappeared before applying renewed"
    );
    assert!(apply(case, &publication, &renewed).unwrap());
    writer.stop().await;
}

#[tokio::test]
async fn bun_holding_the_commit_lock_excludes_rust_lapse() {
    let scenario = Rig::new();
    let case = &scenario.case;
    let login = scenario.spawn("login-first", "replace");
    let lapse = scenario.spawn("lapse-during-login", "");
    case.wait("a-ready").await;
    case.wait("b-ready").await;
    case.signal("start-a");
    case.wait("paused").await;
    let identity = LockFileId::of(&case.lock_file());
    let bytes = case.before_replace("replace");
    sleep(STALL).await;
    case.signal("try-lapse");
    case.wait_for("lapse-retry-ready", Duration::from_secs(2))
        .await;
    assert_lock_held(case, &identity);
    assert_eq!(case.bytes(), bytes);
    assert!(!case.lapsed());
    case.signal("release");
    finish(login).await;
    assert_eq!(case.auth()["seed"]["key"], "synthetic-new");
    case.signal("retry-lapse");
    finish(lapse).await;
    assert!(
        !case.lapsed(),
        "queued old notice expired the confirmed re-login"
    );
}

async fn login_first(case: &Case) {
    let mut writer = Actor::new(case, "seed", false).await;
    writer.list().await;
    let handle = writer.prepare("synthetic-new").await;
    case.signal("a-ready");
    case.wait("start-a").await;
    assert_eq!(writer.commit(handle).await.as_deref(), Ok("seed"));
    writer.stop().await;
}

async fn lapse_during_login(case: &Case) {
    let (observer, published, notice) = observation(case).await;
    case.signal("b-ready");
    case.wait("try-lapse").await;
    let start = Instant::now();
    assert!(matches!(
        apply(case, &published, &notice),
        Err(Error::Conflict)
    ));
    assert!(
        start.elapsed() < QUICK,
        "lapse write waited on the credential lock"
    );
    let [retry] = exactly_one(&published).await;
    assert_eq!(retry.said, notice.said);
    assert_eq!(retry.account, notice.account);
    assert_eq!(retry.provider, notice.provider);
    assert_eq!(
        serde_json::to_value(&retry.proof).unwrap(),
        serde_json::to_value(&notice.proof).unwrap()
    );
    case.signal("lapse-retry-ready");
    case.wait("retry-lapse").await;
    assert!(matches!(
        apply(case, &published, &retry),
        Err(Error::Conflict)
    ));
    observer.stop().await;
}

#[tokio::test]
async fn same_bytes_relogin_advances_version_and_rejects_the_old_notice() {
    let scenario = Rig::new();
    finish(scenario.spawn("same-bytes", "")).await;
}

async fn same_bytes(case: &Case) {
    let mut writer = Actor::new(case, "seed", false).await;
    let (observer, published, notice) = observation(case).await;
    let binding =
        |rows: Arc<Published>| rows.serving("seed").unwrap().1.accounts[0].binding.clone();
    let prior = binding(writer.list().await);
    let auth = case.root.join("plugin-auth.json");
    let before = fs::metadata(&auth).unwrap().modified().unwrap();
    assert_eq!(
        writer
            .commit(writer.prepare("synthetic-old").await)
            .await
            .as_deref(),
        Ok("seed")
    );
    let after = fs::metadata(&auth).unwrap().modified().unwrap();
    assert!(after > before);
    assert_ne!(prior, binding(writer.list().await));
    assert_eq!(fs::read(&auth).unwrap(), ORIGINAL.as_bytes());
    assert!(matches!(
        apply(case, &published, &notice),
        Err(Error::Conflict)
    ));
    assert!(!case.lapsed());
    observer.stop().await;
    writer.stop().await;
}

pub(super) async fn worker(case: &Case, role: &str) {
    match role {
        "lapse-first" => lapse_first(case).await,
        "login-after-lapse" => login_after_lapse(case).await,
        "login-first" => login_first(case).await,
        "lapse-during-login" => lapse_during_login(case).await,
        "same-bytes" => same_bytes(case).await,
        _ => panic!("unexpected Rust test worker role"),
    }
}
