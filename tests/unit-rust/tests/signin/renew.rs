use super::*;
use axum::{Router, routing::post};
use moepie_core::{
    accounts::{Edit, Setting, Store},
    fs_store::FileLock,
    logins::{Observed, Secret, rotation_lock},
};
use moepie_server::signin::{
    Credential, Material, Network, Operation, Refresh, Renewals, Rotation,
};
use std::{
    future::IntoFuture,
    process::Stdio,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
};
use tokio::{io::AsyncWriteExt, sync::Semaphore, time::timeout};
const LIMIT: Duration = Duration::from_secs(15);
fn old() -> Observed {
    Observed::new("alpha".into(), b"old").unwrap()
}
struct Fake(String);
impl Refresh for Fake {
    fn inspect(&self, row: &SavedLogin) -> Result<Credential, Error> {
        let data: Value = serde_json::from_str(row.record.get()).map_err(|_| Error::Conflict)?;
        if data["refused"]
            .as_str()
            .is_some_and(|s| s.starts_with("revoked:"))
            || data["held"] == true
            || data["accessOnly"] == true
        {
            return Err(Error::Refused);
        }
        let token = data["auth"]["token"]
            .as_str()
            .ok_or(Error::Conflict)?
            .as_bytes();
        Ok(Credential {
            observed: Observed::new(seat(row)?, token)?,
            access: Secret(token.to_vec()),
        })
    }
    fn refresh<'a>(&'a self, net: &'a Network, _: &'a SavedLogin) -> Operation<'a, Rotation> {
        Box::pin(async move {
            let (status, bytes) = net
                .send(reqwest::Request::new(
                    reqwest::Method::POST,
                    self.0.parse().unwrap(),
                ))
                .await?;
            if status != 200 {
                return Err(Error::Refused);
            }
            Ok(Rotation {
                material: Material::Auth {
                    auth: to_raw_value(&json!({"seat":"alpha","token":"fresh"})).unwrap(),
                    plan: Some("Team".into()),
                },
                credential: Credential {
                    observed: Observed::new("alpha".into(), &bytes)?,
                    access: Secret(bytes),
                },
            })
        })
    }
}
pub(super) fn service(rt: Arc<Runtime>, url: String, wait: Duration) -> Arc<Renewals> {
    let adapter: Arc<dyn Refresh> = Arc::new(Fake(url));
    Renewals::with_wait(rt, [("pool".into(), adapter)].into(), wait)
}
struct Upstream {
    url: String,
    count: Arc<AtomicUsize>,
    entered: Arc<Semaphore>,
    release: Arc<Semaphore>,
}
impl Upstream {
    async fn start(status: u16) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Semaphore::new(0));
        let release = Arc::new(Semaphore::new(0));
        let (calls, arrived, go) = (count.clone(), entered.clone(), release.clone());
        let router = Router::new().route(
            "/token",
            post(move || {
                let gate = go.clone();
                calls.fetch_add(1, SeqCst);
                arrived.add_permits(1);
                async move {
                    gate.acquire().await.unwrap().forget();
                    (
                        reqwest::StatusCode::from_u16(status).unwrap(),
                        if status == 200 {
                            "fresh"
                        } else {
                            "private-vendor-error"
                        },
                    )
                }
            }),
        );
        tokio::spawn(axum::serve(listener, router).into_future());
        Self {
            url,
            count,
            entered,
            release,
        }
    }
    async fn wait(&self) {
        timeout(LIMIT, self.entered.acquire())
            .await
            .expect("no vendor call")
            .unwrap()
            .forget();
    }
    fn complete(&self) {
        self.release.add_permits(25);
    }
    fn host(&self, rt: Arc<Runtime>) -> Arc<Renewals> {
        service(rt, self.url.clone(), LIMIT)
    }
}
fn run(host: Arc<Renewals>) -> tokio::task::JoinHandle<Result<Arc<Credential>, Error>> {
    tokio::spawn(async move { host.renew(key("a"), old()).await })
}
#[tokio::test]
async fn twenty_callers_share_success_and_failure_and_shutdown_drains() {
    for status in [200, 401] {
        let (h, rt) = setup(TWO, |_| {});
        let up = Upstream::start(status).await;
        let host = up.host(rt);
        let mut calls: Vec<_> = (0..20)
            .map(|_| Box::pin(host.renew(key("a"), old())))
            .collect();
        for call in &mut calls {
            assert!(futures_util::poll!(call).is_pending());
        }
        up.wait().await;
        drop(calls.remove(0));
        let mut stop = Box::pin(host.shutdown());
        assert!(futures_util::poll!(&mut stop).is_pending());
        assert!(matches!(
            host.renew(key("a"), old()).await,
            Err(Error::Unavailable)
        ));
        up.complete();
        timeout(LIMIT, stop).await.unwrap();
        let mut first = None;
        for call in calls {
            let result = call.await;
            if status == 200 {
                let token = result.unwrap();
                assert_eq!(token.access.0, b"fresh");
                assert!(Arc::ptr_eq(
                    first.get_or_insert_with(|| token.clone()),
                    &token
                ));
            } else {
                let error = result.err().unwrap();
                assert_eq!(error, Error::Refused);
                assert!(!format!("{error:?} {error}").contains("private"));
            }
        }
        assert_eq!(up.count.load(SeqCst), 1);
        if status == 200 {
            assert_eq!(rows(&h)[0]["plan"], "Team");
            assert_eq!(rows(&h)[0]["auth"]["token"], "fresh");
        } else {
            assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
        }
    }
}
#[tokio::test]
async fn shutdown_drains_a_blocked_persistence_even_after_the_waiter_leaves() {
    let (h, rt) = setup(TWO, |_| {});
    let up = Upstream::start(200).await;
    let host = up.host(rt);
    let waiter = run(host.clone());
    up.wait().await;
    let lock = FileLock::take(&h.path("logins.json.lock"), LIMIT).unwrap();
    waiter.abort();
    let _ = waiter.await;
    up.complete();
    let mut drain = Box::pin(host.shutdown());
    assert!(futures_util::poll!(&mut drain).is_pending());
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
    drop(lock);
    timeout(LIMIT, drain).await.unwrap();
    assert_eq!(up.count.load(SeqCst), 1);
    assert_eq!(rows(&h)[0]["auth"]["token"], "fresh");
}
#[tokio::test]
async fn unrelated_write_retries_persistence_only_and_caller_can_leave() {
    let (h, rt) = setup(TWO, |_| {});
    let up = Upstream::start(200).await;
    let host = up.host(rt.clone());
    let task = run(host.clone());
    up.wait().await;
    task.abort();
    let _ = task.await;
    let store = rt.pin().accounts.clone().unwrap();
    tokio::task::spawn_blocking(move || {
        store.edit(
            Edit::Set {
                key: key("b"),
                setting: Setting::Off,
            },
            NOW,
        )
    })
    .await
    .unwrap()
    .unwrap();
    let before = fs::read_to_string(h.path("logins.json")).unwrap();
    let untouched = serde_json::from_str::<Vec<Box<serde_json::value::RawValue>>>(&before)
        .unwrap()
        .remove(1);
    assert_eq!(rows(&h)[1]["on"], false);
    up.complete();
    timeout(LIMIT, host.shutdown()).await.unwrap();
    let after = fs::read_to_string(h.path("logins.json")).unwrap();
    let updated = serde_json::from_str::<Vec<Box<serde_json::value::RawValue>>>(&after).unwrap();
    assert_eq!(updated[1].get(), untouched.get());
    assert_eq!(rows(&h)[0]["auth"]["token"], "fresh");
    assert_eq!(up.count.load(SeqCst), 1);
}
#[tokio::test]
async fn write_retry_survives_a_new_proxy_conflict_but_next_exchange_rejects_it() {
    let (h, rt) = setup(TWO, |_| {});
    let up = Upstream::start(200).await;
    let host = up.host(rt.clone());
    let task = run(host.clone());
    up.wait().await;
    let changed = TWO.replace("other", "edited");
    fs::write(h.path("logins.json"), &changed).unwrap();
    provider(&h)
        .update("pool", &revision(&rt), |p| {
            p.accounts.insert(
                "accountProxies".into(),
                to_raw_value(&json!({"test":"direct"})).unwrap(),
            );
            p.accounts.insert(
                "accountProxySources".into(),
                to_raw_value(&json!({"test":"global"})).unwrap(),
            );
            Ok(())
        })
        .unwrap();
    let before = fs::read(h.path("v2/providers.json")).unwrap();
    up.complete();
    let token = timeout(LIMIT, task).await.unwrap().unwrap().unwrap();
    assert_eq!(token.access.0, b"fresh");
    assert_eq!(rows(&h)[0]["auth"]["token"], "fresh");
    let sibling = |bytes: &str| {
        serde_json::from_str::<Vec<Box<serde_json::value::RawValue>>>(bytes)
            .unwrap()
            .remove(1)
    };
    let after = fs::read_to_string(h.path("logins.json")).unwrap();
    assert_eq!(sibling(&after).get(), sibling(&changed).get());
    assert!(matches!(
        host.renew(key("a"), token.observed.clone()).await,
        Err(Error::Proxy)
    ));
    host.shutdown().await;
    assert_eq!(up.count.load(SeqCst), 1);
    assert_eq!(fs::read(h.path("v2/providers.json")).unwrap(), before);
}
#[tokio::test]
async fn conflicts_cannot_retarget_or_repair_a_replaced_backup() {
    for case in [
        "same",
        "revoke",
        "whitespace",
        "off",
        "remove",
        "backup",
        "recovered",
        "stale",
        "restored",
    ] {
        let backup = matches!(case, "backup" | "recovered" | "restored");
        let (h, mut rt) = setup(TWO, |_| {});
        let path = h.path("logins.json");
        let bak = h.path("logins.json.bak");
        if backup {
            fs::write(&bak, TWO).unwrap();
            fs::write(&path, "damaged").unwrap();
            rt = Arc::new(Runtime::open(h.home(), Arc::new(SystemClock)).unwrap());
        }
        let up = Upstream::start(200).await;
        let host = up.host(rt);
        let task = run(host.clone());
        up.wait().await;
        match case {
            "same" => fs::write(&path, TWO.replace("old", "rotated")).unwrap(),
            "revoke" => fs::write(
                &path,
                TWO.replace("\"extra\":42", "\"refused\":\"revoked:fixture\""),
            )
            .unwrap(),
            "whitespace" => fs::write(&path, TWO.replace("\"extra\":42", "\"extra\": 42")).unwrap(),
            "off" => fs::write(h.path("settings.json"), r#"{"noAccountDiscovery":true}"#).unwrap(),
            "remove" => fs::write(&path, "[]").unwrap(),
            "backup" => fs::write(&bak, TWO.replace("other", "replaced")).unwrap(),
            "stale" => fs::write(&path, "damaged").unwrap(),
            "restored" => fs::write(&path, TWO).unwrap(),
            _ => {}
        }
        let before = fs::read(&path).unwrap();
        let kept = fs::read(&bak).ok();
        up.complete();
        let result = timeout(LIMIT, task).await.unwrap().unwrap();
        if case == "recovered" {
            assert_eq!(result.unwrap().access.0, b"fresh");
            assert_eq!(rows(&h)[0]["plan"], "Team");
        } else {
            assert!(result.is_err(), "{case}");
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        assert_eq!(fs::read(&bak).ok(), kept);
        assert_eq!(up.count.load(SeqCst), 1);
        host.shutdown().await;
    }
}
#[tokio::test]
async fn bounded_lock_and_identity_check_precede_network() {
    let (h, rt) = setup(TWO, |_| {});
    let up = Upstream::start(200).await;
    let host = service(rt, up.url.clone(), Duration::ZERO);
    let guard = rotation_lock(h.home(), LIMIT).unwrap();
    assert!(h.path("logins.json.renew.lock").is_file());
    up.complete();
    assert!(matches!(
        host.renew(key("a"), old()).await,
        Err(Error::Busy)
    ));
    drop(guard);
    assert!(matches!(
        host.renew(key("b"), old()).await,
        Err(Error::Conflict)
    ));
    for field in [
        r#""refused":"revoked:fake""#,
        r#""held":true"#,
        r#""accessOnly":true"#,
    ] {
        fs::write(h.path("logins.json"), TWO.replace("\"extra\":42", field)).unwrap();
        assert!(matches!(
            host.renew(key("a"), old()).await,
            Err(Error::Refused)
        ));
    }
    fs::write(h.path("logins.json"), TWO.replace("old", "already")).unwrap();
    let current = host.renew(key("a"), old()).await.unwrap();
    assert_eq!(current.access.0, b"already");
    assert_eq!(up.count.load(SeqCst), 0);
}
#[tokio::test]
async fn renewal_uses_the_verified_workspace_proxy_after_reload() {
    let proxy = Upstream::start(200).await;
    let other = Upstream::start(401).await;
    let (h, rt) = setup(TWO, |p| {
        p.proxy = Some(other.url.trim_end_matches("/token").into());
        p.accounts.insert("accountProxies".into(),to_raw_value(&json!({"test":proxy.url.trim_end_matches("/token"),"test · b":other.url.trim_end_matches("/token")})).unwrap());
    });
    let host = service(rt, "http://192.0.2.2/token".into(), LIMIT);
    proxy.complete();
    other.complete();
    assert_eq!(
        host.renew(key("a"), old()).await.unwrap().access.0,
        b"fresh"
    );
    assert!(matches!(
        host.renew(key("b"), Observed::new("beta".into(), b"other").unwrap())
            .await,
        Err(Error::Refused)
    ));
    assert_eq!(proxy.count.load(SeqCst), 1);
    assert_eq!(other.count.load(SeqCst), 1);
    assert_eq!(rows(&h)[1]["auth"]["token"], "other");
    host.shutdown().await;
}
// Keep startup independent of the lock wait. A slow sandbox may need longer
// to launch a second test binary than a whole exchange normally takes.
fn barrier(role: &str) -> bool {
    fs::write(format!("{role}.ready"), []).unwrap();
    // Parent exit closes the pipes. Only the explicit release starts work.
    let mut command = String::new();
    std::io::stdin().read_line(&mut command).unwrap();
    command == "go\n"
}
pub(super) fn helper(role: &str) {
    let root = std::env::current_dir().unwrap();
    if role == "hold" {
        let _guard = rotation_lock(&root, LIMIT).unwrap();
        barrier(role);
        return;
    }
    let rt = Arc::new(Runtime::open(&root, Arc::new(SystemClock)).unwrap());
    let host = service(
        rt,
        fs::read_to_string("target-url").unwrap(),
        Duration::from_secs(60),
    );
    assert!(matches!(
        rotation_lock(&root, Duration::ZERO),
        Err(Error::Busy)
    ));
    if !barrier(role) {
        return;
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let token = host.renew(key("a"), old()).await.unwrap();
            assert_eq!(token.access.0, b"fresh");
            host.shutdown().await;
        });
}
async fn ready(h: &TestSandbox, role: &str) {
    let path = h.path(&format!("{role}.ready"));
    timeout(Duration::from_secs(60), async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{role} did not reach the rotation barrier"));
}
#[tokio::test]
async fn killed_owner_releases_lock_and_two_processes_spend_once() {
    let (h, _) = setup(TWO, |_| {});
    let up = Upstream::start(200).await;
    fs::write(h.path("target-url"), &up.url).unwrap();
    let spawn = |role| h.helper(role).stdin(Stdio::piped()).spawn().unwrap();
    let mut holder = spawn("hold");
    ready(&h, "hold").await;
    assert!(h.path("logins.json.renew.lock").is_file());
    let mut one = spawn("one");
    let mut two = spawn("two");
    tokio::join!(ready(&h, "one"), ready(&h, "two"));
    assert!(matches!(
        rotation_lock(h.home(), Duration::ZERO),
        Err(Error::Busy)
    ));
    assert_eq!(up.count.load(SeqCst), 0);
    for child in [&mut one, &mut two] {
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(b"go\n")
            .await
            .unwrap();
    }
    holder.kill().await.unwrap();
    assert!(!holder.wait().await.unwrap().success());
    up.wait().await;
    let ordinary = FileLock::take(&h.path("logins.json.lock"), Duration::ZERO).unwrap();
    let providers = FileLock::take(&h.path("v2/providers.json.lock"), Duration::ZERO).unwrap();
    assert!(rotation_lock(h.home(), Duration::ZERO).is_err());
    drop(providers);
    drop(ordinary);
    up.complete();
    for child in [&mut one, &mut two] {
        assert!(
            timeout(LIMIT, child.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
    assert_eq!(up.count.load(SeqCst), 1);
    assert_eq!(rows(&h)[0]["auth"]["token"], "fresh");
    assert_eq!(rows(&h)[1]["auth"]["token"], "other");
    let home = h.home().to_path_buf();
    drop(h);
    assert!(!home.exists());
}
