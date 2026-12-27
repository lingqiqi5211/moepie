use super::{flows::*, *};
use moepie_core::accounts::{Library, Login, Source, Store};
use moepie_server::{
    management::login::{LoginInput, LoginMethod, LoginProxy, LoginState},
    signin::{Method, Scope, SignIns},
};
use tokio::{net::TcpStream, sync::Semaphore, time::timeout};

const LIMIT: Duration = Duration::from_secs(15);

fn input() -> LoginInput {
    LoginInput {
        method: LoginMethod::Browser,
        proxy: None,
    }
}

const TEAM: &str = "me@example.com · Team";
const SECOND: &str = "me@example.com · Team · ws-two";

#[tokio::test]
async fn second_seat_and_repeat_use_the_same_final_workspace_for_proxy_and_login() {
    // Same names and seats as 0.1.17 TestCodexWorkspacesOfOneEmail.
    let mut data: Value = serde_json::from_str(TWO).unwrap();
    data.as_array_mut().unwrap().pop();
    data[0]["user"] = json!(TEAM);
    data[0]["auth"]["seat"] = json!("ws-one");
    let (h, rt) = setup(&data.to_string(), |p| {
        p.accounts.insert(
            "accountProxies".into(),
            to_raw_value(&json!({"me@example.com · team":"direct"})).unwrap(),
        );
    });
    let mut fake = Vendor::fake().await;
    fake.identity = "ws-two";
    fake.user = TEAM;
    let v = Arc::new(fake);
    let host = v.host(&rt);
    let mut owner = scope();
    for choice in [LoginProxy::Global {}, LoginProxy::Direct {}] {
        let first = owner.target == key("a");
        let a = host
            .start(
                owner.clone(),
                revision(&rt),
                LoginInput {
                    proxy: Some(choice),
                    ..input()
                },
            )
            .await
            .unwrap();
        host.submit(&owner, &a.login_id, &callback(&v, &a)).unwrap();
        let result = timeout(LIMIT, async {
            loop {
                let s = host.status(&owner, &a.login_id).unwrap();
                if !matches!(s.state, LoginState::Pending) {
                    break s;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(matches!(result.state, LoginState::Connected));
        if first {
            assert_ne!(result.account_id, "a");
            owner.target = key(&result.account_id);
        }
        assert_eq!(result.account_id, owner.target.id);
        let actual = rows(&h);
        assert_eq!(actual.as_array().unwrap().len(), 2);
        assert_eq!(actual[0], data[0]);
        assert_eq!(actual[1]["id"], result.account_id);
        assert_eq!(actual[1]["user"], SECOND);
        assert_eq!(actual[1]["auth"]["seat"], "ws-two");
        rt.reload().unwrap();
        let f = rt.pin();
        let p = f.generation.providers.get("pool").unwrap();
        assert_eq!(
            Route::choose(p, Some(TEAM), None).unwrap().choice(),
            Some("direct")
        );
        let route = Route::choose(p, Some(SECOND), None).unwrap();
        if first {
            assert_eq!(
                p.accounts["accountProxySources"].get(),
                r#"{"me@example.com · team · ws-two":"global"}"#
            );
            assert!(route.choice().is_none());
        } else {
            assert_eq!(route.choice(), Some("direct"));
            assert!(!p.accounts.contains_key("accountProxySources"));
        }
    }
    host.shutdown().await;
}

#[tokio::test]
async fn cli_restores_a_hidden_disambiguated_name_even_when_base_is_free() {
    let mut data: Value = serde_json::from_str(TWO).unwrap();
    data[1]["user"] = json!(SECOND);
    data[1]["auth"]["seat"] = json!("ws-two");
    data[1]["hidden"] = json!("removed");
    let (h, rt) = setup(&data.to_string(), |_| {});
    let mut fake = Vendor::fake().await;
    fake.identity = "ws-two";
    fake.user = TEAM;
    let v = Arc::new(fake);
    let host = v.host(&rt);
    let cli = Scope {
        target: key(""),
        ..scope()
    };
    let a = host.add(cli.clone(), Some(Method::Browser)).await.unwrap();
    host.submit(&cli, &a.login_id, &callback(&v, &a)).unwrap();
    timeout(LIMIT, async {
        loop {
            let s = host.status(&cli, &a.login_id).unwrap();
            if !matches!(s.state, LoginState::Pending) {
                assert!(matches!(s.state, LoginState::Connected));
                assert_eq!(s.account_id, "b");
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    host.shutdown().await;
    let actual = rows(&h);
    assert_eq!(actual.as_array().unwrap().len(), 2);
    assert_eq!(actual[0]["user"], SECOND);
    assert!(actual[0].get("hidden").is_none());
    assert_eq!(actual[0]["auth"]["token"], "new");
    assert_eq!(actual[1], data[0]);
}

#[test]
fn only_verified_cli_relogin_restores_hidden_seat_without_touching_sibling() {
    let mut data: Value = serde_json::from_str(TWO).unwrap();
    for field in ["hidden", "refused", "lapsed"] {
        data[0][field] = json!("previous");
        data[1][field] = json!("other");
    }
    let (h, rt) = setup(&data.to_string(), |_| {});
    let begin = |id| {
        Ticket::begin(
            rt.pin().accounts.clone().unwrap(),
            key(id),
            revision(&rt),
            None,
        )
    };
    assert!(matches!(begin("a"), Err(Error::Conflict)));
    for (id, user) in [("gamma", "Test"), ("alpha", "Other")] {
        assert!(matches!(
            begin("")
                .unwrap()
                .commit(connection(id, user), NOW, seat, || panic!()),
            Err(Error::Conflict)
        ));
    }
    assert_eq!(rows(&h), data);
    let saved = begin("")
        .unwrap()
        .commit(connection("alpha", "Test"), NOW, seat, || true)
        .unwrap();
    assert_eq!(saved.key, key("a"));
    assert!(begin("a").is_ok());
    data[0]["auth"]["token"] = json!("new");
    for field in ["hidden", "refused", "lapsed"] {
        data[0].as_object_mut().unwrap().remove(field);
    }
    assert_eq!(rows(&h), data);
}

#[test]
fn fresh_login_omits_empty_history_fields() {
    let (h, rt) = setup("[]", |_| {});
    Ticket::begin(
        rt.pin().accounts.clone().unwrap(),
        key(""),
        revision(&rt),
        None,
    )
    .unwrap()
    .commit(connection("alpha", "Test"), NOW, seat, || true)
    .unwrap();
    let saved = rows(&h);
    for field in ["hidden", "refused", "lapsed"] {
        assert!(saved[0].get(field).is_none(), "{field}");
    }
}

struct Alias;
impl Source for Alias {
    fn provider(&self) -> &str {
        "pool"
    }
    fn agent(&self) -> &str {
        "local"
    }
    fn logins(
        &self,
        saved: &[SavedLogin],
        _: Timestamp,
    ) -> Result<Vec<Login>, moepie_core::accounts::Error> {
        Ok(saved.iter().map(|r| r.login.clone()).collect())
    }
}
#[test]
fn storage_agent_can_differ_from_provider() {
    let (h, rt) = setup(&TWO.replace("pool", "local"), |_| {});
    let lib =
        Arc::new(Library::new(h.home(), Arc::new(SystemClock), vec![Arc::new(Alias)]).unwrap());
    lib.reload(NOW).unwrap();
    let saved = Ticket::begin(lib, key("a"), revision(&rt), None)
        .unwrap()
        .commit(connection("alpha", "Test"), NOW, seat, || true)
        .unwrap();
    assert_eq!(saved.key, key("a"));
    assert_eq!(rows(&h)[0]["agent"], "local");
    assert_eq!(rows(&h)[0]["auth"]["token"], "new");
}

#[test]
fn same_proxy_skips_replacing_provider_files_and_stale_revision_changes_nothing() {
    use std::time::SystemTime;
    let (h, rt) = setup(TWO, |p| {
        p.accounts.insert(
            "accountProxies".into(),
            to_raw_value(&json!({"test":"direct"})).unwrap(),
        );
    });
    let open = || {
        Ticket::begin(
            rt.pin().accounts.clone().unwrap(),
            key("a"),
            revision(&rt),
            Some(Choice::Direct),
        )
        .unwrap()
    };
    let files = [
        "v2/providers.json",
        "v2/providers.json.bak",
        "logins.json",
        "logins.json.bak",
    ];
    let snapshots = || {
        files.map(|name| {
            let file = h.path(name);
            (
                fs::read(&file).unwrap(),
                fs::metadata(&file).unwrap().modified().unwrap(),
            )
        })
    };
    fs::write(h.path("logins.json.bak"), b"[]").unwrap();
    // write_atomic also skips identical private bytes. A group-readable dummy
    // file distinguishes a skipped provider edit from an actual replacement.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(h.path(files[0]), fs::Permissions::from_mode(0o640)).unwrap();
    }
    for name in files {
        fs::File::options()
            .write(true)
            .open(h.path(name))
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000))
            .unwrap();
    }
    let before = snapshots();
    let saved = open()
        .commit(connection("alpha", "Test"), NOW, seat, || true)
        .unwrap();
    assert_eq!(saved.warning, None);
    assert_eq!(&snapshots()[..2], &before[..2]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = || fs::metadata(h.path(files[0])).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o640);
        // The ordinary update API still enforces private permissions.
        provider(&h)
            .update("pool", &revision(&rt), |_| Ok(()))
            .unwrap();
        assert_eq!(mode(), 0o600);
        assert_eq!(snapshots()[1], before[1]);
    }
    assert_eq!(rows(&h)[0]["auth"]["token"], "new");
    let ticket = open();
    provider(&h)
        .update("pool", &revision(&rt), |p| {
            p.name = "changed".into();
            Ok(())
        })
        .unwrap();
    let changed = snapshots();
    assert!(matches!(
        ticket.commit(connection("alpha", "Test"), NOW, seat, || panic!()),
        Err(Error::Revision)
    ));
    assert_eq!(snapshots(), changed);
}

#[tokio::test]
async fn reserved_loopback_is_held_through_authorization_and_released_on_every_exit() {
    use std::{net::Ipv4Addr, sync::atomic::Ordering::SeqCst};
    for name in ["localhost", "127.0.0.1"] {
        let (_h, rt) = setup(TWO, |_| {});
        let mut fake = Vendor::fake().await;
        fake.bound = Some(name);
        let v = Arc::new(fake);
        let host = v
            .host(&rt)
            .with_listener(|_| panic!("rebound the reserved port"));
        let start = host.start(scope(), revision(&rt), input()).await;
        let port = u16::try_from(v.port.load(SeqCst)).unwrap();
        assert_ne!(port, 0);
        let addr = (Ipv4Addr::LOCALHOST, port);
        if name == "localhost" {
            assert!(matches!(start, Err(Error::Callback)));
            drop(std::net::TcpListener::bind(addr).unwrap());
        } else {
            let first = start.unwrap();
            assert_eq!(first.callback_port, Some(port));
            assert!(std::net::TcpListener::bind(addr).is_err());
            host.cancel(&scope(), &first.login_id).unwrap();
            drop(std::net::TcpListener::bind(addr).unwrap());
            let a = browser(&host, &rt, None).await;
            let port = a.callback_port.unwrap();
            let query = a.sign_in_url.as_ref().unwrap().split_once('?').unwrap().1;
            assert!(query.ends_with(&format!("&port={port}")));
            let url = format!("http://127.0.0.1:{port}/auth/callback?code=code-private&{query}");
            let client = reqwest::Client::builder()
                .no_proxy()
                .timeout(LIMIT)
                .build()
                .unwrap();
            let response = client.get(url).send().await.map_err(|_| ()).unwrap();
            assert_eq!(response.status(), 200);
            assert!(matches!(
                finish(&host, &a.login_id).await.state,
                LoginState::Connected
            ));
        }
        host.shutdown().await;
    }
}

#[tokio::test]
async fn mismatched_bound_port_is_rejected_and_released() {
    let (_h, rt) = setup(TWO, |_| {});
    let mut fake = Vendor::fake().await;
    let held = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    fake.redirect = format!("http://{}/cb", held.local_addr().unwrap());
    let host = Arc::new(fake).host(&rt).with_listener(|_| {
        let other = std::net::TcpListener::bind("127.0.0.1:0")?;
        other.set_nonblocking(true)?;
        tokio::net::TcpListener::from_std(other)
    });
    let reply = host.start(scope(), revision(&rt), input()).await;
    host.shutdown().await;
    assert!(matches!(reply, Err(Error::Callback)));
}

#[tokio::test]
async fn cancel_releases_the_listener_before_the_next_poll() {
    let (_h, rt) = setup(TWO, |_| {});
    let v = Arc::new(Vendor::fake().await);
    let host = v.host(&rt);
    let a = browser(&host, &rt, None).await;
    assert!(a.callback_blocked.is_none());
    let address = (std::net::Ipv4Addr::LOCALHOST, a.callback_port.unwrap());
    host.cancel(&scope(), &a.login_id).unwrap();
    drop(std::net::TcpListener::bind(address).unwrap());
    let b = browser(&host, &rt, Some(LoginProxy::Direct {})).await;
    assert!(b.callback_blocked.is_none());
    assert_eq!(a.callback_port, b.callback_port);
    assert_eq!(b.proxy_label, "direct");
    host.shutdown().await;
}

#[tokio::test]
async fn idle_preconnect_does_not_delay_the_complete_http_response() {
    let (_h, rt) = setup(TWO, |_| {});
    let v = Arc::new(Vendor::fake().await);
    let host = v.host(&rt);
    let a = browser(&host, &rt, None).await;
    assert!(a.callback_blocked.is_none());
    let idle = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, a.callback_port.unwrap()))
        .await
        .unwrap();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let reply = timeout(Duration::from_secs(2), async {
        let res = client.get(callback(&v, &a)).send().await.map_err(|_| ())?;
        assert_eq!(res.status(), 200);
        res.text().await.map_err(|_| ())
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(reply, "Return to Moepie to check sign-in.");
    drop(idle);
    assert!(matches!(
        finish(&host, &a.login_id).await.state,
        LoginState::Connected
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn paste_trims_edges_only_and_keeps_the_input_budget() {
    let (_h, rt) = setup(TWO, |_| {});
    let v = Arc::new(Vendor::fake().await);
    let host = v.host(&rt);
    let a = browser(&host, &rt, None).await;
    let url = callback(&v, &a);
    for bad in [
        url.replace("code-", "code -"),
        url.replace("code-", "code\t-"),
        format!("{}{}", " ".repeat(16384), url),
    ] {
        assert!(matches!(
            host.submit(&scope(), &a.login_id, &bad),
            Err(Error::Callback)
        ));
    }
    host.submit(&scope(), &a.login_id, &format!("\t {url} \r\n"))
        .unwrap();
    assert!(host.submit(&scope(), &a.login_id, &url).is_err());
    assert!(matches!(
        finish(&host, &a.login_id).await.state,
        LoginState::Connected
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn cli_uses_latest_provider_but_management_keeps_explicit_revision() {
    let (h, rt) = setup(TWO, |_| {});
    let host = Arc::new(Vendor::fake().await).host(&rt);
    let stale = revision(&rt);
    provider(&h)
        .update("pool", &stale, |p| {
            p.name = "changed".into();
            Ok(())
        })
        .unwrap();
    let cli = Scope {
        target: key(""),
        ..scope()
    };
    let a = host.add(cli.clone(), Some(Method::Browser)).await.unwrap();
    host.cancel(&cli, &a.login_id).unwrap();
    assert!(matches!(
        host.start(scope(), stale, input()).await,
        Err(Error::Revision)
    ));
    host.shutdown().await;
}

async fn paused_begin(
    rt: &Arc<Runtime>,
) -> (
    Arc<Vendor>,
    Arc<SignIns>,
    tokio::task::JoinHandle<Result<moepie_server::management::login::AccountLogin, Error>>,
) {
    let mut fake = Vendor::fake().await;
    fake.begin_gate = Semaphore::new(0);
    let v = Arc::new(fake);
    let host = Arc::new(v.host(rt));
    let h = host.clone();
    let rev = revision(rt);
    let first = tokio::spawn(async move { h.start(scope(), rev, input()).await });
    timeout(LIMIT, v.beginning.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    (v, host, first)
}

#[tokio::test]
async fn same_scope_excludes_a_second_begin_and_drop_releases_reservation() {
    let (_h, rt) = setup(TWO, |_| {});
    let (v, host, first) = paused_begin(&rt).await;
    let result = timeout(LIMIT, async {
        tokio::select! {
            second = host.start(scope(), revision(&rt), input()) => second,
            _ = v.beginning.acquire() => panic!("concurrent begin"),
        }
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(Error::Busy)));
    first.abort();
    assert!(first.await.is_err());
    v.begin_gate.add_permits(1);
    let a = browser(&host, &rt, None).await;
    host.cancel(&scope(), &a.login_id).unwrap();
    host.shutdown().await;
}

#[tokio::test]
async fn shutdown_drains_in_progress_begin_and_prevents_publication() {
    let (h, rt) = setup(TWO, |_| {});
    let (v, host, first) = paused_begin(&rt).await;
    let mut shutdown = Box::pin(host.shutdown());
    assert!(futures_util::poll!(&mut shutdown).is_pending());
    // Keep the gate closed. Shutdown must interrupt begin before the vendor
    // answers, then wait until the reservation has actually been dropped.
    timeout(LIMIT, shutdown).await.unwrap();
    assert_eq!(v.begin_gate.available_permits(), 0);
    assert!(matches!(first.await.unwrap(), Err(Error::Unavailable)));
    assert!(matches!(
        host.start(scope(), revision(&rt), input()).await,
        Err(Error::Unavailable)
    ));
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), TWO);
}
