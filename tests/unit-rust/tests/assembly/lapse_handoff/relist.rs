//! Publish from the runtime's own notification, between installing the frame
//! and returning from reload. This orders the race without sleeps or hooks.
use super::*;
use crate::plugins::login::Bound;
use moepie_core::{
    accounts::AccountKey,
    logins::Error,
    plugins::rpc::login::ConfigRevision,
    providers::{ProviderFile, ProviderStore},
};
use std::task::{Context, Wake, Waker};

fn key() -> AccountKey {
    AccountKey {
        provider: "p".into(),
        id: SEAT.into(),
    }
}

struct Relist {
    directory: watch::Sender<Option<Arc<Publication>>>,
    answer: Arc<Publication>,
}

impl Wake for Relist {
    fn wake(self: Arc<Self>) {
        self.directory.send_replace(Some(self.answer.clone()));
    }
}

async fn during_reload<T>(f: &mut Fixture, operation: impl Future<Output = T>) -> T {
    let runtime = f.worker.runtime.clone();
    let directory = runtime.plugins.current.clone();
    let original = directory.borrow().clone();
    f.worker.start().await;
    Fixture::answer(&mut f.worker).await;
    // Stage the completed answer. Re-publishing the old snapshot forces the
    // incoming operation to assemble it and send a publication notification.
    let answer = directory.send_replace(original).unwrap();
    let delivered = directory.subscribe();
    let waker = Waker::from(Arc::new(Relist { directory, answer }));
    let mut publications = runtime.publications();
    let mut changed = std::pin::pin!(publications.changed());
    assert!(
        changed
            .as_mut()
            .poll(&mut Context::from_waker(&waker))
            .is_pending()
    );
    let result = operation.await;
    assert!(
        delivered.has_changed().unwrap(),
        "did not inject the relist"
    );
    result
}

fn revision(runtime: &Runtime) -> String {
    runtime
        .pin()
        .generation
        .providers
        .get("p")
        .unwrap()
        .revision()
}

#[tokio::test]
async fn a_relist_during_each_login_step_sends_each_write_once() {
    let mut f = Fixture::new("login-relist", false).await;
    let runtime = f.worker.runtime.clone();
    runtime.reload().unwrap();
    let rev = revision(&runtime);
    let start = runtime.plugin_login(LoginTarget::Existing(key()), &rev, 0);
    let mut login = during_reload(&mut f, start).await.unwrap();
    let stage = login.api_key(Default::default(), "synthetic".into());
    during_reload(&mut f, stage).await.unwrap();
    during_reload(&mut f, login.commit()).await.unwrap();
    let logout = during_reload(&mut f, runtime.plugin_sign_out(key(), &rev)).await;
    f.worker.host.shutdown().await.unwrap();
    logout.unwrap();
    assert_eq!(
        fs::read_to_string(runtime.root.join("login-calls")).unwrap(),
        "apiKey\ncommitLogin\nsignOut\n"
    );
}

#[tokio::test]
async fn a_second_publication_during_the_recheck_rejects_the_operation() {
    let mut f = Fixture::new("login-relist", false).await;
    let runtime = f.worker.runtime.clone();
    runtime.reload().unwrap();
    let original = runtime.pin();
    let rev = revision(&runtime);
    let config = ConfigRevision::read(&runtime.root).unwrap();
    let result = during_reload(&mut f, async {
        assert!(original.plugins.changed());
        Bound::resolve(
            &runtime,
            &original,
            &LoginTarget::Existing(key()),
            &rev,
            config,
        )
    })
    .await;
    f.worker.host.shutdown().await.unwrap();
    assert!(runtime.pin().plugins.changed());
    assert!(matches!(result, Err(Error::Revision)));
}

#[tokio::test]
async fn sign_out_cannot_follow_an_identical_listing_from_another_live_host() {
    let mut f = Fixture::new("login-relist", false).await;
    let runtime = f.worker.runtime.clone();
    runtime.reload().unwrap();
    let rev = revision(&runtime);
    let replacement = Host::new(f.launch.clone(), f.worker.files.init.clone());
    let first = std::mem::replace(&mut f.worker.host, replacement);
    let result = during_reload(&mut f, runtime.plugin_sign_out(key(), &rev)).await;
    let old = first.get().await.unwrap();
    let new = f.worker.host.get().await.unwrap();
    first.shutdown().await.unwrap();
    f.worker.host.shutdown().await.unwrap();
    assert!(!old.same_generation(&new));
    assert!(matches!(result, Err(LoginError::Login(Error::Revision))));
    assert!(!runtime.root.join("login-calls").try_exists().unwrap());
}

#[tokio::test]
async fn sign_out_rejects_a_disappearing_seat_before_the_rpc() {
    let mut f = Fixture::new("login-relist", false).await;
    let runtime = f.worker.runtime.clone();
    runtime.reload().unwrap();
    let rev = revision(&runtime);
    fs::write(runtime.root.join("drop-seat"), b"drop").unwrap();
    let result = during_reload(&mut f, runtime.plugin_sign_out(key(), &rev)).await;
    f.worker.host.shutdown().await.unwrap();
    assert!(matches!(result, Err(LoginError::Login(Error::Conflict))));
    assert!(!runtime.root.join("login-calls").try_exists().unwrap());
}

#[tokio::test]
async fn changing_only_the_seat_route_during_a_relist_rejects_the_old_target() {
    let mut f = Fixture::new("login-relist", false).await;
    let runtime = f.worker.runtime.clone();
    let mut provider = ProviderSettings::new("p");
    provider.account_only = true;
    provider.accounts =
        serde_json::from_value(json!({"accountProxies":{"moved":"direct"}})).unwrap();
    ProviderFile::open(&runtime.root.join("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
    runtime.reload().unwrap();
    let pinned = runtime.pin();
    let rev = revision(&runtime);
    let config = ConfigRevision::read(&runtime.root).unwrap();
    let routes = |frame: &crate::live::Frame| {
        frame
            .plugins
            .projection
            .as_ref()
            .unwrap()
            .proxies(&frame.generation.providers)
    };
    assert_eq!(routes(&pinned)["p"]["p"], "");
    let mut seats = f.prefs();
    seats[0]["user"] = json!("moved");
    fs::write(runtime.root.join("logins.json"), seats.to_string()).unwrap();
    f.worker.start().await;
    Fixture::answer(&mut f.worker).await;
    assert!(pinned.plugins.changed());
    let result = Bound::resolve(
        &runtime,
        &pinned,
        &LoginTarget::Existing(key()),
        &rev,
        config.clone(),
    );
    f.worker.host.shutdown().await.unwrap();
    assert_eq!(revision(&runtime), rev);
    assert!(ConfigRevision::read(&runtime.root).unwrap() == config);
    assert_eq!(routes(&runtime.pin())["p"]["p"], "direct");
    assert!(matches!(result, Err(Error::Revision)));
}
