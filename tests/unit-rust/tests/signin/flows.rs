use super::*;
use axum::{Router, routing::post};
use moepie_core::{fs_store::FileLock, gateway_settings::GatewayFile, logins::Secret};
use moepie_server::{
    management::login::{
        AccountLogin, CallbackBlocked, LoginInput, LoginMethod, LoginProxy, LoginState,
    },
    signin::{Adapter, Challenge, Grant, Method, Network, Operation, Poll, Scope, SignIns},
};
use std::{
    future::IntoFuture,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};
use tokio::{
    net::TcpListener,
    sync::Semaphore,
    time::{sleep, timeout},
};
const LIMIT: Duration = Duration::from_secs(20);
const LOCAL: &str = "127.0.0.1:0";
const DEST: &str = "http://192.0.2.2";
const PRIVATE: &str = "vendor-poll-private";
pub(super) struct Vendor {
    pub(super) url: String,
    pub(super) redirect: String,
    pub(super) preferred: Method,
    pub(super) paste_only: bool,
    pub(super) bound: Option<&'static str>,
    pub(super) port: AtomicUsize,
    pub(super) identity: &'static str,
    pub(super) user: &'static str,
    pub(super) begin_gate: Semaphore,
    pub(super) beginning: Semaphore,
    ttl: Duration,
    calls: Arc<Mutex<Vec<String>>>,
    polls: AtomicUsize,
    gate: Semaphore,
    entered: Semaphore,
}
impl Vendor {
    pub(super) async fn fake() -> Self {
        let socket = TcpListener::bind(LOCAL).await.unwrap();
        let url = format!("http://{}", socket.local_addr().unwrap());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let router = Router::new().fallback(post(move |uri: axum::http::Uri| {
            log.lock().unwrap().push(uri.path().to_string());
            async { "ok" }
        }));
        tokio::spawn(axum::serve(socket, router).into_future());
        let free = TcpListener::bind(LOCAL).await.unwrap();
        Self {
            url,
            redirect: format!("http://{}/auth/callback", free.local_addr().unwrap()),
            preferred: Method::Device,
            paste_only: false,
            bound: None,
            port: AtomicUsize::new(0),
            identity: "alpha",
            user: "Test",
            begin_gate: Semaphore::new(20),
            beginning: Semaphore::new(0),
            ttl: LIMIT,
            calls,
            polls: AtomicUsize::default(),
            gate: Semaphore::new(20),
            entered: Semaphore::new(0),
        }
    }
    pub(super) fn registry(
        self: &Arc<Self>,
    ) -> std::collections::HashMap<String, Arc<dyn Adapter>> {
        let a: Arc<dyn Adapter> = self.clone();
        [("pool".into(), a)].into()
    }
    pub(super) fn host(self: &Arc<Self>, rt: &Arc<Runtime>) -> SignIns {
        SignIns::new(rt.clone(), self.registry())
    }
    async fn send(&self, net: &Network, path: &str) -> Result<(), Error> {
        let url = format!("{}{path}", self.url).parse().unwrap();
        let (status, body) = net
            .send(reqwest::Request::new(reqwest::Method::POST, url))
            .await?;
        if status != 200 || body != b"ok" {
            return Err(Error::Network);
        }
        Ok(())
    }
    async fn wait(&self) {
        timeout(LIMIT, self.entered.acquire())
            .await
            .unwrap()
            .unwrap()
            .forget();
    }
}
impl Adapter for Vendor {
    fn preferred(&self) -> Method {
        self.preferred
    }
    fn begin<'a>(
        &'a self,
        net: &'a Network,
        method: Method,
        state: &'a str,
    ) -> Operation<'a, Challenge> {
        Box::pin(async move {
            self.beginning.add_permits(1);
            self.begin_gate.acquire().await.unwrap().forget();
            self.send(net, "/begin").await?;
            let url = format!("{}/authorize?state={state}", self.url);
            if let Some(host) = self.bound {
                let listener = moepie_server::signin::Loopback::reserve()?;
                let port = listener.port();
                self.port.store(port.into(), SeqCst);
                assert!(
                    std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).is_err()
                );
                return Ok(Challenge::Bound {
                    url: format!("{url}&port={port}"),
                    redirect: format!("http://{host}:{port}/auth/callback"),
                    link_only: true,
                    verifier: Secret(b"pkce-private".to_vec()),
                    listener,
                });
            }
            Ok(match method {
                Method::Browser => Challenge::Browser {
                    url,
                    redirect: self.redirect.clone(),
                    link_only: true,
                    paste_only: self.paste_only,
                    verifier: Secret(b"pkce-private".to_vec()),
                },
                Method::Device => Challenge::Device {
                    url,
                    code: "VISIBLE".into(),
                    poll: Secret(PRIVATE.as_bytes().to_vec()),
                    interval: Duration::ZERO,
                    expires: self.ttl,
                },
            })
        })
    }
    fn exchange<'a>(
        &'a self,
        net: &'a Network,
        grant: Grant<'a>,
        verifier: Option<&'a Secret>,
    ) -> Operation<'a, Poll> {
        Box::pin(async move {
            self.send(net, "/exchange").await?;
            match grant {
                Grant::Device(s) if s.0 == PRIVATE.as_bytes() && verifier.is_none() => {
                    if self.polls.fetch_add(1, SeqCst) == 0 {
                        return Ok(Poll::Pending);
                    }
                }
                Grant::Code("code-private") if verifier.is_some_and(|v| v.0 == b"pkce-private") => {
                }
                _ => return Err(Error::Refused),
            }
            Ok(Poll::Approved(Secret(b"access-private".to_vec())))
        })
    }
    fn identify<'a>(&'a self, net: &'a Network, token: Secret) -> Operation<'a, Connection> {
        Box::pin(async move {
            if token.0 != b"access-private" {
                return Err(Error::Refused);
            }
            self.send(net, "/identity").await?;
            self.entered.add_permits(1);
            self.gate.acquire().await.unwrap().forget();
            Ok(connection(self.identity, self.user))
        })
    }
    fn seat(&self, row: &SavedLogin) -> Result<String, Error> {
        seat(row)
    }
    fn naming(&self) -> Option<moepie_core::logins::Naming> {
        if self.identity != "ws-two" {
            return None;
        }
        Some(|rows, seat, name| {
            if let Some(saved) = rows.iter().find(|r| r.seat == seat) {
                return Ok(saved.user.into());
            }
            if rows.iter().any(|r| r.user == name) {
                return Ok(format!("{name} · {seat}"));
            }
            Ok(name.into())
        })
    }
}
pub(super) fn scope() -> Scope {
    Scope {
        session: "owner".into(),
        target: key("a"),
    }
}
pub(super) fn callback(v: &Vendor, a: &AccountLogin) -> String {
    format!(
        "{}?code=code-private&{}",
        v.redirect,
        a.sign_in_url.as_ref().unwrap().split_once('?').unwrap().1
    )
}
pub(super) async fn browser(
    host: &SignIns,
    rt: &Runtime,
    proxy: Option<LoginProxy>,
) -> AccountLogin {
    host.start(
        scope(),
        revision(rt),
        LoginInput {
            method: LoginMethod::Browser,
            proxy,
        },
    )
    .await
    .unwrap()
}
pub(super) async fn finish(host: &SignIns, id: &str) -> AccountLogin {
    timeout(LIMIT, async {
        loop {
            let reply = host.status(&scope(), id).unwrap();
            if !matches!(reply.state, LoginState::Pending) {
                assert!(
                    reply.sign_in_url.is_none()
                        && reply.expires_at.is_none()
                        && reply.device_code.is_none()
                        && reply.callback_port.is_none()
                        && reply.callback_blocked.is_none()
                        && !reply.paste_callback
                );
                assert_eq!(
                    reply.failure.is_some(),
                    matches!(reply.state, LoginState::Failed)
                );
                assert!(!serde_json::to_string(&reply).unwrap().contains("private"));
                return reply;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn busy_port_paste_is_exact_scoped_single_use_and_never_fetched() {
    let (h, rt) = setup(TWO, |_| {});
    let mut fake = Vendor::fake().await;
    let taken = TcpListener::bind(LOCAL).await.unwrap();
    let addr = taken.local_addr().unwrap();
    fake.redirect = format!("http://{addr}/auth/callback");
    let v = Arc::new(fake);
    let host = v.host(&rt);
    let a = browser(&host, &rt, None).await;
    let id = &a.login_id;
    assert!(
        a.paste_callback
            && a.link_only
            && matches!(a.callback_blocked, Some(CallbackBlocked::Busy))
    );
    assert_eq!(a.callback_port, Some(addr.port()));
    let url = callback(&v, &a);
    for s in [
        Scope {
            session: "other".into(),
            ..scope()
        },
        Scope {
            target: key("b"),
            ..scope()
        },
    ] {
        assert!(matches!(host.status(&s, id), Err(Error::Missing)));
        assert!(host.cancel(&s, id).is_err());
        assert!(host.submit(&s, id, &url).is_err());
    }
    assert!(v.host(&rt).status(&scope(), id).is_err());
    for bad in [
        url.replace("state=", "state=wrong"),
        url.replace("http:", "https:"),
        url.replace("127.0.0.1", "localhost"),
        url.replace("/auth/", "/foo/../auth/"),
        url.replace("/auth/", "/other/"),
        url.replace(&addr.port().to_string(), "1"),
        url.replace("code=", "other="),
        format!("{url}#fragment"),
        format!("{url}&code=abc"),
        format!("{url}&state=123"),
        format!("{url}&error=bad"),
    ] {
        let e = host.submit(&scope(), id, &bad).err().unwrap();
        assert_eq!(e, Error::Callback);
        assert!(!format!("{e} {e:?}").contains("private"));
    }
    host.submit(&scope(), id, &url).unwrap();
    assert!(host.submit(&scope(), id, &url).is_err());
    let result = finish(&host, id).await;
    assert!(matches!(result.state, LoginState::Connected));
    assert_eq!(result.account_id, "a");
    assert!(matches!(
        host.cancel(&scope(), id).unwrap().state,
        LoginState::Connected
    ));
    assert_eq!(rows(&h)[0]["auth"]["token"], "new");
    assert!(
        timeout(Duration::from_millis(100), taken.accept())
            .await
            .is_err()
    );
    assert_eq!(
        *v.calls.lock().unwrap(),
        ["/begin", "/exchange", "/identity"]
    );
}
#[tokio::test]
async fn reserved_1455_does_not_require_a_socket() {
    let (_h, rt) = setup(TWO, |_| {});
    let mut fake = Vendor::fake().await;
    fake.redirect = "http://localhost:1455/auth/callback".into();
    let v = Arc::new(fake);
    let host = v.host(&rt).with_listener(|port| {
        assert_eq!(port, 1455);
        Err(std::io::ErrorKind::PermissionDenied.into())
    });
    let a = browser(&host, &rt, None).await;
    assert!(matches!(a.callback_blocked, Some(CallbackBlocked::Reserved)) && a.paste_callback);
    assert_eq!(a.callback_port, Some(1455));
    host.submit(&scope(), &a.login_id, &callback(&v, &a))
        .unwrap();
    assert!(matches!(
        finish(&host, &a.login_id).await.state,
        LoginState::Connected
    ));
}
#[tokio::test]
async fn browser_listener_validates_host_and_state_then_closes() {
    let (_h, rt) = setup(TWO, |_| {});
    let v = Arc::new(Vendor::fake().await);
    let host = v.host(&rt);
    let a = browser(&host, &rt, None).await;
    assert!(a.callback_blocked.is_none());
    let url = callback(&v, &a);
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(LIMIT)
        .build()
        .unwrap();
    assert_eq!(
        http.get(&url)
            .header("Host", "fake")
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        http.get(url.replace("state=", "state=bad"))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    let response = http.get(&url).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert!(!response.text().await.unwrap().contains("private"));
    assert!(matches!(
        finish(&host, &a.login_id).await.state,
        LoginState::Connected
    ));
    assert!(http.get(&url).send().await.is_err());
}
#[tokio::test]
async fn cancel_switch_to_device_and_drop_late_callback() {
    let (h, rt) = setup(TWO, |_| {});
    let mut fake = Vendor::fake().await;
    fake.gate = Semaphore::new(0);
    let v = Arc::new(fake);
    let host = v.host(&rt);
    let a = browser(&host, &rt, Some(LoginProxy::Global {})).await;
    host.submit(&scope(), &a.login_id, &callback(&v, &a))
        .unwrap();
    v.wait().await;
    let input = || LoginInput {
        method: LoginMethod::Device,
        proxy: Some(LoginProxy::Direct {}),
    };
    assert!(matches!(
        host.start(scope(), revision(&rt), input()).await,
        Err(Error::Busy)
    ));
    host.cancel(&scope(), &a.login_id).unwrap();
    assert!(matches!(
        finish(&host, &a.login_id).await.state,
        LoginState::Canceled
    ));
    let b = host.start(scope(), revision(&rt), input()).await.unwrap();
    assert_ne!(b.login_id, a.login_id);
    assert_eq!(b.proxy_label, "direct");
    assert_eq!(b.device_code.as_deref(), Some("VISIBLE"));
    assert!(!b.paste_callback && b.callback_port.is_none());
    assert!(!serde_json::to_string(&b).unwrap().contains("private"));
    assert!(
        host.submit(&scope(), &b.login_id, &callback(&v, &a))
            .is_err()
    );
    v.wait().await;
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
    v.gate.add_permits(2);
    assert!(matches!(
        finish(&host, &b.login_id).await.state,
        LoginState::Connected
    ));
    host.shutdown().await;
    assert_eq!(v.polls.load(SeqCst), 2);
    assert!(matches!(
        host.status(&scope(), &a.login_id).unwrap().state,
        LoginState::Canceled
    ));
}
#[tokio::test]
async fn browser_and_device_keep_their_distinct_deadlines() {
    let (h, _) = setup(TWO, |_| {});
    let clock = Arc::new(moepie_unit_tests::ManualClock::at("2026-01-01T00:00:00Z"));
    let rt = Arc::new(Runtime::open(h.home(), clock).unwrap());
    let mut fake = Vendor::fake().await;
    fake.ttl = Duration::from_secs(3600);
    let v = Arc::new(fake);
    let host = v.host(&rt);
    let a = browser(&host, &rt, None).await;
    assert_eq!(a.expires_at.as_deref(), Some("2026-01-01T00:10:00Z"));
    host.cancel(&scope(), &a.login_id).unwrap();
    let device = host
        .start(
            scope(),
            revision(&rt),
            LoginInput {
                method: LoginMethod::Device,
                proxy: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(device.expires_at.as_deref(), Some("2026-01-01T00:15:00Z"));
    host.shutdown().await;
}
#[tokio::test]
async fn device_expiration_and_callback_refusal_clear_challenges() {
    let (h, rt) = setup(TWO, |_| {});
    let mut fake = Vendor::fake().await;
    fake.ttl = Duration::from_millis(50);
    let v = Arc::new(fake);
    let host = v.host(&rt);
    let a = host
        .start(
            scope(),
            revision(&rt),
            LoginInput {
                method: LoginMethod::Device,
                proxy: None,
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        finish(&host, &a.login_id).await.state,
        LoginState::Expired
    ));
    assert_eq!(v.polls.load(SeqCst), 0);
    let b = browser(&host, &rt, None).await;
    let url = callback(&v, &b).replace("code=code-private", "error=error-private");
    host.submit(&scope(), &b.login_id, &url).unwrap();
    assert_eq!(
        finish(&host, &b.login_id).await.failure.unwrap(),
        Error::Refused.to_string()
    );
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
}
#[tokio::test]
async fn approval_rechecks_both_files_and_cancellation_while_waiting_for_login_lock() {
    for action in ["revision", "sibling", "cancel"] {
        let (h, rt) = setup(TWO, |_| {});
        let mut fake = Vendor::fake().await;
        fake.gate = Semaphore::new(0);
        let v = Arc::new(fake);
        let host = v.host(&rt);
        let a = browser(&host, &rt, Some(LoginProxy::Global {})).await;
        host.submit(&scope(), &a.login_id, &callback(&v, &a))
            .unwrap();
        v.wait().await;
        let mut guard = None;
        match action {
            "revision" => {
                provider(&h)
                    .update("pool", &revision(&rt), |p| {
                        p.name = "changed".into();
                        Ok(())
                    })
                    .unwrap();
            }
            "sibling" => {
                fs::write(h.path("logins.json"), TWO.replace("beta", "different")).unwrap()
            }
            _ => guard = Some(FileLock::take(&h.path("logins.json.lock"), LIMIT).unwrap()),
        }
        let before = fs::read(h.path("logins.json")).unwrap();
        let settings = fs::read(h.path("v2/providers.json")).unwrap();
        v.gate.add_permits(1);
        if guard.is_some() {
            timeout(LIMIT, async {
                while FileLock::take(&h.path("v2/providers.json.lock"), Duration::ZERO).is_ok() {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            host.cancel(&scope(), &a.login_id).unwrap();
            drop(guard);
        }
        let reply = finish(&host, &a.login_id).await;
        host.shutdown().await;
        match action {
            "cancel" => assert!(matches!(reply.state, LoginState::Canceled)),
            "revision" => assert_eq!(reply.failure.unwrap(), Error::Revision.to_string()),
            _ => assert_eq!(reply.failure.unwrap(), Error::Conflict.to_string()),
        }
        assert_eq!(fs::read(h.path("logins.json")).unwrap(), before);
        assert_eq!(fs::read(h.path("v2/providers.json")).unwrap(), settings);
    }
}
#[tokio::test]
async fn proxy_disk_failure_stays_connected_and_returns_private_warning() {
    let (h, rt) = setup(TWO, |_| {});
    let v = Arc::new(Vendor::fake().await);
    let host = v.host(&rt);
    let a = browser(&host, &rt, Some(LoginProxy::Direct {})).await;
    let backup = h.path("v2/providers.json.bak");
    if backup.is_file() {
        fs::remove_file(&backup).unwrap();
    }
    fs::create_dir(backup).unwrap();
    host.submit(&scope(), &a.login_id, &callback(&v, &a))
        .unwrap();
    let reply = finish(&host, &a.login_id).await;
    assert!(matches!(reply.state, LoginState::Connected));
    assert_eq!(
        host.warning(&scope(), &a.login_id).unwrap(),
        Some(Warning::ProxyNotSaved)
    );
    assert!(matches!(
        host.cancel(&scope(), &a.login_id).unwrap().state,
        LoginState::Connected
    ));
    assert_eq!(rows(&h)[0]["auth"]["token"], "new");
    assert_eq!(v.calls.lock().unwrap().len(), 3);
    assert!(
        provider(&h)
            .snapshot()
            .get("pool")
            .unwrap()
            .accounts
            .is_empty()
    );
}
#[tokio::test]
async fn cancel_before_device_approval_and_restart_with_new_state() {
    let (h, rt) = setup(TWO, |_| {});
    let v = Arc::new(Vendor::fake().await);
    let host = v.host(&rt);
    let first = browser(&host, &rt, None).await;
    host.cancel(&scope(), &first.login_id).unwrap();
    let second = browser(&host, &rt, None).await;
    assert!(first.callback_blocked.is_none() && second.callback_blocked.is_none());
    assert_ne!(first.sign_in_url, second.sign_in_url);
    assert!(
        host.submit(&scope(), &second.login_id, &callback(&v, &first))
            .is_err()
    );
    assert!(
        host.submit(&scope(), &first.login_id, &callback(&v, &first))
            .is_err()
    );
    host.cancel(&scope(), &second.login_id).unwrap();
    let third = host
        .start(
            scope(),
            revision(&rt),
            LoginInput {
                method: LoginMethod::Device,
                proxy: None,
            },
        )
        .await
        .unwrap();
    host.shutdown().await;
    assert!(matches!(
        host.status(&scope(), &third.login_id).unwrap().state,
        LoginState::Canceled
    ));
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
    assert_eq!(*v.calls.lock().unwrap(), ["/begin", "/begin", "/begin"]);
}
#[tokio::test]
async fn proxy_records_all_stages_for_both_workspaces() {
    let one = Vendor::fake().await;
    let two = Vendor::fake().await;
    let global = Vendor::fake().await;
    let provider_proxy = Vendor::fake().await;
    let (h, rt) = setup(TWO, |p| {
        p.proxy = Some(provider_proxy.url.clone());
        p.accounts.insert(
            "accountProxies".into(),
            to_raw_value(&json!({"test":one.url,"test · b":two.url})).unwrap(),
        );
    });
    let f = GatewayFile::open(h.home()).unwrap();
    f.replace(
        &f.snapshot().revision(),
        GatewaySettings {
            proxy: global.url.clone(),
            ..Default::default()
        },
    )
    .unwrap();
    let mut fake = Vendor::fake().await;
    fake.url = DEST.into();
    let v = Arc::new(fake);
    let host = v.host(&rt);
    for (choice, expected) in [
        (None, &one),
        (
            Some(LoginProxy::Account {
                account_id: "b".into(),
            }),
            &two,
        ),
        (Some(LoginProxy::Provider {}), &provider_proxy),
        (Some(LoginProxy::Global {}), &global),
    ] {
        rt.reload().unwrap();
        let a = browser(&host, &rt, choice).await;
        host.submit(&scope(), &a.login_id, &callback(&v, &a))
            .unwrap();
        assert!(matches!(
            finish(&host, &a.login_id).await.state,
            LoginState::Connected
        ));
        assert_eq!(
            *expected.calls.lock().unwrap(),
            ["/begin", "/exchange", "/identity"]
        );
    }
    rt.reload().unwrap();
    let device = host
        .start(
            scope(),
            revision(&rt),
            LoginInput {
                method: LoginMethod::Device,
                proxy: Some(LoginProxy::Custom {
                    url: one.url.clone(),
                }),
            },
        )
        .await
        .unwrap();
    assert_eq!(device.proxy_label, "custom");
    assert!(!serde_json::to_string(&device).unwrap().contains(&one.url));
    assert!(matches!(
        finish(&host, &device.login_id).await.state,
        LoginState::Connected
    ));
    assert_eq!(
        &one.calls.lock().unwrap()[3..],
        ["/begin", "/exchange", "/exchange", "/identity"]
    );
    rt.reload().unwrap();
    let frame = rt.pin();
    let p = frame.generation.providers.get("pool").unwrap();
    assert_eq!(
        Route::choose(p, Some("Test · B"), None).unwrap().choice(),
        Some(two.url.as_str())
    );
    assert_eq!(
        Route::choose(p, Some("Test"), None).unwrap().choice(),
        Some(one.url.as_str())
    );
}
