use super::*;
use crate::workspaces::team;
use moepie_core::logins::proxy::{Route, normalize};
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::test]
async fn device_cancel_ignores_late_approval_without_exchange_or_login() {
    let h = home();
    let providers = fs::read(h.path("v2/providers.json")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (adapter, rt) = host(h.home(), addr, addr.port());
    let sign = adapter
        .sign_ins(rt)
        .with_listener(|_| panic!("device must not listen"));
    let server = tokio::spawn(async move {
        respond(&listener, Some((200, code(false)))).await;
        listener
    });
    let a = sign.add(scope(), Some(Method::Device)).await.unwrap();
    let id = &a.login_id;
    let listener = server.await.unwrap();
    let (mut pending, _) = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
    timeout(LIMIT, async {
        let mut request = BufReader::new(&mut pending);
        let mut line = String::new();
        request.read_line(&mut line).await.unwrap();
        assert!(line.starts_with(&format!("POST {DEVICE_POLL} ")));
        // Drain the request before holding back the approval.
        loop {
            line.clear();
            assert_ne!(request.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        let expected = json!({"device_auth_id":"private-poll","user_code":"ABCD"});
        let mut body = vec![0; expected.to_string().len()];
        request.read_exact(&mut body).await.unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
    })
    .await
    .unwrap();
    assert!(matches!(
        sign.status(&scope(), id).unwrap().state,
        LoginState::Pending
    ));
    assert!(matches!(
        sign.cancel(&scope(), id).unwrap().state,
        LoginState::Canceled
    ));
    // The HTTP future may have closed its socket by the time the approval arrives.
    let _ = timeout(LIMIT, write_reply(&mut pending, 200, approved()))
        .await
        .unwrap();
    drop(pending);
    let result = finish(&sign, id).await;
    sign.shutdown().await;
    assert!(matches!(result.state, LoginState::Canceled));
    assert!(result.account_id.is_empty());
    assert!(result.sign_in_url.is_none());
    assert!(result.device_code.is_none());
    // Shutdown has joined the polling task. Inspect the kernel queue directly.
    let socket = listener.into_std().unwrap();
    let next = socket.accept();
    assert!(
        matches!(&next, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
        "unexpected connection after device cancellation: {next:?}"
    );
    assert!(!h.path(".codex/auth.json").exists());
    assert!(!h.path("logins.json").exists());
    assert!(!h.path("logins.json.bak").exists());
    assert!(fs::read_dir(h.home()).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("codex-recovery-")
    }));
    assert_eq!(fs::read(h.path("v2/providers.json")).unwrap(), providers);
}

#[tokio::test]
async fn device_add_for_another_email_inherits_only_the_subscription_proxy() {
    let h = home();
    let first = team("primary", "primary");
    put(&h, ".codex", first.clone());
    let primary = fs::read(h.path(".codex/auth.json")).unwrap();
    let user = "a@example.invalid · Team";
    let original = json!({"agent":"codex","id":"first","user":user,"auth":first,"on":false});
    fs::write(h.path("logins.json"), json!([original]).to_string()).unwrap();
    let mut provider = moepie_core::accounts::codex::provider();
    let subscription = "http://127.0.0.1:10001";
    provider.proxy = Some(subscription.into());
    let sources = json!({(normalize(user)):"global"});
    provider.accounts.insert(
        "accountProxySources".into(),
        to_raw_value(&sources).unwrap(),
    );
    providers(&h).insert(provider).unwrap();
    let before = fs::read(h.path("v2/providers.json")).unwrap();

    let mut other = auth("other", "new")["tokens"].take();
    // Synthetic payload with email new@example.invalid and no plan suffix.
    other["id_token"] = json!("x.eyJlbWFpbCI6Im5ld0BleGFtcGxlLmludmFsaWQifQ.x");
    let issuer = Vendor::serve(vec![(200, code(false)), (200, approved()), (200, other)]).await;
    let (adapter, rt) = host(h.home(), issuer.addr, issuer.addr.port());
    let sign = adapter
        .sign_ins(rt.clone())
        .with_listener(|_| panic!("device must not listen"));
    let login = sign.add(scope(), Some(Method::Device)).await.unwrap();
    assert_eq!(login.proxy_label, "inherited");
    let result = finish(&sign, &login.login_id).await;
    assert!(matches!(result.state, LoginState::Connected));
    assert!(sign.warning(&scope(), &login.login_id).unwrap().is_none());
    sign.shutdown().await;
    assert_primary(&rt, &key("first"));
    let frame = rt.pin();
    let provider = frame.generation.providers.get("codex").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(provider.accounts["accountProxySources"].get()).unwrap(),
        sources
    );
    assert!(!provider.accounts.contains_key("accountProxies"));
    let row = library(&h)
        .saved("codex")
        .unwrap()
        .get(&key(&result.account_id))
        .unwrap();
    assert_eq!(seat(&row).unwrap(), "other");
    assert_eq!(row.login.user, "new@example.invalid");
    for (name, expected) in [(user, None), (row.login.user.as_str(), Some(subscription))] {
        assert_eq!(
            Route::choose(provider, Some(name), None).unwrap().choice(),
            expected
        );
    }
    let rows = read(&h, "logins.json");
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert!(rows.as_array().unwrap().contains(&original));
    assert_eq!(fs::read(h.path(".codex/auth.json")).unwrap(), primary);
    assert_eq!(fs::read(h.path("v2/providers.json")).unwrap(), before);
    assert_eq!(issuer.calls.lock().unwrap().len(), 3);
    issuer.stop().await;
}

async fn add_workspace(
    sign: &SignIns,
    scope: &Scope,
    revision: String,
    proxy: Option<LoginProxy>,
    (workspace, label): (&str, &str),
) -> AccountKey {
    let a = sign
        .start(
            scope.clone(),
            revision,
            LoginInput {
                method: LoginMethod::Device,
                proxy,
            },
        )
        .await
        .unwrap();
    assert_eq!(a.proxy_label, label);
    timeout(LIMIT, sign.wait_done(scope, &a.login_id))
        .await
        .unwrap()
        .unwrap();
    let result = sign.status(scope, &a.login_id).unwrap();
    assert!(
        matches!(result.state, LoginState::Connected),
        "{workspace}: {:?}",
        result.failure
    );
    assert!(!result.account_id.is_empty());
    assert!(sign.warning(scope, &a.login_id).unwrap().is_none());
    key(&result.account_id)
}

fn assert_device_calls(issuer: &Vendor, i: usize) {
    let calls = issuer.calls.lock().unwrap();
    assert_eq!(calls.len(), (i + 1) * 3);
    assert_eq!(
        calls[i * 3..]
            .iter()
            .map(|call| call.0.as_str())
            .collect::<Vec<_>>(),
        [DEVICE_CODE, DEVICE_POLL, TOKEN]
    );
}

const FIRST_USER: &str = "a@example.invalid · Team";
const SIBLING_USER: &str = "a@example.invalid · Team · sibling";

fn existing_seats(h: &TestSandbox, subscription: &str, proxies: &Value) -> (Value, Vec<u8>) {
    let mut provider = moepie_core::accounts::codex::provider();
    provider.proxy = Some(subscription.into());
    provider
        .accounts
        .insert("accountProxies".into(), to_raw_value(proxies).unwrap());
    providers(h).insert(provider).unwrap();
    let primary = team("primary", "primary");
    put(h, ".codex", primary.clone());
    let primary_bytes = fs::read(h.path(".codex/auth.json")).unwrap();
    let original_rows = json!([
        {"agent":"codex","id":"first","user":FIRST_USER,"auth":primary,"on":false},
        {"agent":"codex","id":"second","user":SIBLING_USER,"auth":team("sibling", "sibling"),"on":true}
    ]);
    fs::write(h.path("logins.json"), original_rows.to_string()).unwrap();
    (original_rows, primary_bytes)
}

#[tokio::test]
async fn device_new_workspaces_keep_proxy_choices_and_existing_routes() {
    let h = home();
    let cases = ["omitted", "inherited", "custom"];
    let replies = cases
        .into_iter()
        .flat_map(|workspace| {
            [
                (200, code(false)),
                (200, approved()),
                (200, team(workspace, workspace)["tokens"].clone()),
            ]
        })
        .collect();
    // ChatGpt::fixture uses a loopback issuer, which the outbound client reaches directly.
    let issuer = Vendor::serve(replies).await;
    let [own_url, sibling_url, subscription_url, custom_url] =
        [10001, 10002, 10003, 10004].map(|port| format!("http://127.0.0.1:{port}"));
    let mut expected_proxies = json!({(FIRST_USER):own_url,(SIBLING_USER):sibling_url});
    let (original_rows, primary_bytes) = existing_seats(&h, &subscription_url, &expected_proxies);
    let (adapter, rt) = host(h.home(), issuer.addr, issuer.addr.port());
    let sign = adapter
        .sign_ins(rt.clone())
        .with_listener(|_| panic!("device must not listen"));
    let scope = Scope {
        target: key("first"),
        ..scope()
    };
    let mut routes = vec![
        (key("first"), "primary", own_url.as_str()),
        (key("second"), "sibling", sibling_url.as_str()),
    ];
    let choices = [
        (None, "inherited", subscription_url.as_str()),
        (
            Some(LoginProxy::Provider {}),
            "provider",
            subscription_url.as_str(),
        ),
        (
            Some(LoginProxy::Custom {
                url: custom_url.clone(),
            }),
            "custom",
            custom_url.as_str(),
        ),
    ];
    for (i, (workspace, (proxy, label, effective))) in cases.into_iter().zip(choices).enumerate() {
        let revision = providers(&h).snapshot().get("codex").unwrap().revision();
        let added = add_workspace(&sign, &scope, revision, proxy, (workspace, label)).await;
        assert!(routes.iter().all(|(prior, _, _)| prior != &added));
        let db = library(&h);
        let saved = db.saved("codex").unwrap();
        if workspace == "custom" {
            let row = saved.get(&added).unwrap();
            expected_proxies[normalize(&row.login.user)] = json!(custom_url);
        }
        routes.push((added, workspace, effective));
        assert_primary(&rt, &scope.target);
        let frame = rt.pin();
        let provider = frame.generation.providers.get("codex").unwrap();
        assert_eq!(provider.proxy.as_deref(), Some(subscription_url.as_str()));
        assert_eq!(
            serde_json::from_str::<Value>(provider.accounts["accountProxies"].get()).unwrap(),
            expected_proxies
        );
        assert!(!provider.accounts.contains_key("accountProxySources"));
        for (id, workspace, proxy) in &routes {
            let row = saved.get(id).unwrap();
            assert_eq!(seat(&row).unwrap(), *workspace);
            assert_eq!(
                Route::choose(provider, Some(&row.login.user), None)
                    .unwrap()
                    .choice(),
                Some(*proxy)
            );
        }
        let rows = read(&h, "logins.json");
        for expected in original_rows.as_array().unwrap() {
            assert!(rows.as_array().unwrap().contains(expected));
        }
        assert_eq!(fs::read(h.path(".codex/auth.json")).unwrap(), primary_bytes);
        assert_device_calls(&issuer, i);
    }
    sign.shutdown().await;
    issuer.stop().await;
}
