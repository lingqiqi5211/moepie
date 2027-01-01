use super::*;
use moepie_server::{
    management::login::{
        AccountLogin, CallbackBlocked, LoginInput, LoginMethod, LoginProxy, LoginState,
    },
    signin::{Method, Scope, SignIns},
};
use std::collections::HashMap;
use tokio::{io::AsyncReadExt, time::advance};
fn scope() -> Scope {
    Scope {
        session: "local-test".into(),
        target: key(""),
    }
}
fn tokens() -> (u16, Value) {
    (200, auth("ws-one", "private-access")["tokens"].take())
}
fn params(url: &str) -> HashMap<String, String> {
    reqwest::Url::parse(url)
        .unwrap()
        .query_pairs()
        .into_owned()
        .collect()
}
async fn finish(host: &SignIns, id: &str) -> AccountLogin {
    timeout(LIMIT, host.wait_done(&scope(), id))
        .await
        .unwrap()
        .unwrap();
    host.status(&scope(), id).unwrap()
}
fn redacted(status: &AccountLogin) {
    let status = serde_json::to_string(status).unwrap();
    for secret in [
        "private-access",
        "private-poll",
        "private-verifier",
        "private-grant",
        "auth/callback",
        "deviceauth/callback",
        "private-error",
    ] {
        assert!(!status.contains(secret));
    }
}
#[tokio::test]
async fn browser_pkce_checks_state_exact_redirect_and_exchanges_once() {
    for mode in ["listen", "busy", "reserved", "cancel", "expired"] {
        let h = home();
        let vendor = Vendor::serve(vec![tokens()]).await;
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = socket.local_addr().unwrap().port();
        if mode != "busy" {
            drop(socket)
        }
        let (adapter, rt) = host(h.home(), vendor.addr, port);
        let mut sign = adapter.sign_ins(rt);
        if mode == "reserved" {
            sign = sign.with_listener(|_| Err(std::io::ErrorKind::PermissionDenied.into()));
        }
        let a = sign.add(scope(), Some(Method::Browser)).await.unwrap();
        let id = &a.login_id;
        let query = params(a.sign_in_url.as_deref().unwrap());
        let redirect = format!("http://localhost:{port}/auth/callback");
        assert_eq!(query["redirect_uri"], redirect);
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(a.callback_port, Some(port));
        assert!(a.paste_callback);
        let reply = format!("{redirect}?state={}&code=private-grant", query["state"]);
        for wrong in [
            reply.replace("/auth/", "/wrong/"),
            reply.replace(&query["state"], "bad"),
            format!("{reply}&code=twice"),
        ] {
            assert!(sign.submit(&scope(), id, &wrong).is_err());
        }
        match mode {
            "listen" => {
                let response = reqwest::Client::builder()
                    .no_proxy()
                    .build()
                    .unwrap()
                    .get(reply.replace("localhost", "127.0.0.1"))
                    .header("Host", format!("localhost:{port}"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), 200);
            }
            "cancel" => {
                sign.cancel(&scope(), id).unwrap();
            }
            "expired" => {
                tokio::time::pause();
                advance(Duration::from_secs(599)).await;
                assert!(matches!(
                    sign.status(&scope(), id).unwrap().state,
                    LoginState::Pending
                ));
                advance(Duration::from_secs(1)).await;
                assert!(matches!(
                    sign.status(&scope(), id).unwrap().state,
                    LoginState::Expired
                ));
                tokio::time::resume();
            }
            _ => {
                assert!(matches!(
                    (mode, a.callback_blocked),
                    ("busy", Some(CallbackBlocked::Busy))
                        | ("reserved", Some(CallbackBlocked::Reserved))
                ));
                sign.submit(&scope(), id, &reply).unwrap();
            }
        }
        assert!(sign.submit(&scope(), id, &reply).is_err());
        let result = finish(&sign, id).await;
        redacted(&result);
        sign.shutdown().await;
        let calls = vendor.calls.lock().unwrap();
        if matches!(mode, "cancel" | "expired") {
            assert!(calls.is_empty());
            assert!(!h.path("logins.json").exists());
            continue;
        }
        assert!(matches!(result.state, LoginState::Connected));
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "/oauth/token");
        let form = params(&format!("http://localhost/?{}", calls[0].1));
        assert_eq!(form["code"], "private-grant");
        assert_eq!(form["redirect_uri"], redirect);
        assert_eq!(
            moepie_core::accounts::codex::challenge(form["code_verifier"].as_bytes()),
            query["code_challenge"]
        );
        assert_eq!(
            read(&h, ".codex/auth.json")["tokens"]["access_token"],
            "private-access"
        );
    }
}
#[tokio::test]
async fn managed_codex_login_can_add_a_new_seat_without_reassigning_the_target() {
    use super::super::workspaces::team;
    use moepie_core::logins::proxy::Route;

    for case in [
        "new",
        "same",
        "saved",
        "hidden",
        "local",
        "local-primary",
        "opaque-target",
        "rows-changed",
    ] {
        let h = home();
        let mut provider = moepie_core::accounts::codex::provider();
        let first_user = "a@example.invalid · Team";
        provider.accounts.insert(
            "accountProxySources".into(),
            to_raw_value(&json!({(first_user.to_lowercase()):"global"})).unwrap(),
        );
        providers(&h).insert(provider).unwrap();
        let primary_seat = if case == "local-primary" {
            "ws-two"
        } else {
            "ws-one"
        };
        put(&h, ".codex", team(primary_seat, "primary"));
        let primary = fs::read(h.path(".codex/auth.json")).unwrap();
        let target_auth = if case == "opaque-target" {
            json!({"tokens":{"account_id":"ws-one"}})
        } else {
            team("ws-one", "previous")
        };
        let first = json!({"agent":"codex","id":"first","user":first_user,"auth":target_auth,"custom":"preserve"});
        let mut rows = vec![first.clone()];
        if matches!(case, "saved" | "hidden") {
            rows.push(json!({"agent":"codex","id":"second","user":"B","auth":team("ws-two", "sibling"),"hidden":if case == "hidden" { "kept" } else { "" }}));
        }
        if case == "local" {
            put(&h, ".codex-other", team("ws-two", "local"));
        }
        let other = fs::read(h.path(".codex-other/auth.json")).ok();
        let path = h.path("logins.json");
        let before = serde_json::to_vec_pretty(&rows).unwrap();
        fs::write(&path, &before).unwrap();
        let providers_path = h.path("v2/providers.json");
        let provider_bytes = fs::read(&providers_path).unwrap();
        let version = providers(&h).snapshot().get("codex").unwrap().revision();
        let reply = team(if case == "same" { "ws-one" } else { "ws-two" }, "approved");
        let vendor = Vendor::serve(vec![(200, reply["tokens"].clone())]).await;
        let (adapter, rt) = host(h.home(), vendor.addr, vendor.addr.port());
        let sign = adapter
            .sign_ins(rt)
            .with_listener(|_| Err(std::io::ErrorKind::AddrInUse.into()));
        let scope = Scope {
            session: "management".into(),
            target: key("first"),
        };
        let input = || LoginInput {
            method: LoginMethod::Browser,
            proxy: Some(LoginProxy::Direct {}),
        };
        assert!(matches!(
            sign.start(scope.clone(), "stale".into(), input()).await,
            Err(Error::Revision)
        ));
        let missing = Scope {
            target: key("missing"),
            ..scope.clone()
        };
        assert!(matches!(
            sign.start(missing, version.clone(), input()).await,
            Err(Error::Conflict)
        ));
        let attempt = sign.start(scope.clone(), version, input()).await.unwrap();
        let before = if case == "rows-changed" {
            rows[0]["custom"] = json!("changed while authorizing");
            let edited = serde_json::to_vec_pretty(&rows).unwrap();
            fs::write(&path, &edited).unwrap();
            edited
        } else {
            before
        };
        let query = params(attempt.sign_in_url.as_deref().unwrap());
        let redirect = format!(
            "{}?state={}&code=approved",
            query["redirect_uri"], query["state"]
        );
        let outsider = Scope {
            session: "other-session".into(),
            target: scope.target.clone(),
        };
        assert!(
            sign.submit(&outsider, &attempt.login_id, &redirect)
                .is_err()
        );
        sign.submit(&scope, &attempt.login_id, &redirect).unwrap();
        timeout(LIMIT, sign.wait_done(&scope, &attempt.login_id))
            .await
            .unwrap()
            .unwrap();
        let result = sign.status(&scope, &attempt.login_id).unwrap();
        sign.shutdown().await;
        assert_eq!(vendor.calls.lock().unwrap().len(), 1);
        assert_eq!(fs::read(h.path(".codex-other/auth.json")).ok(), other);
        match case {
            "new" => {
                assert!(matches!(result.state, LoginState::Connected), "{case}");
                assert!(!result.account_id.is_empty());
                assert_ne!(result.account_id, "first");
                let raw_rows = |bytes: &[u8]| {
                    serde_json::from_slice::<Vec<Box<serde_json::value::RawValue>>>(bytes).unwrap()
                };
                let original = raw_rows(&before);
                assert!(
                    raw_rows(&fs::read(&path).unwrap())
                        .iter()
                        .any(|row| row.get() == original[0].get())
                );
                let db = library(&h);
                let saved = db
                    .saved("codex")
                    .unwrap()
                    .get(&key(&result.account_id))
                    .unwrap();
                assert_eq!(saved.login.user, format!("{first_user} · ws-two"));
                let provider = providers(&h).snapshot();
                let provider = provider.get("codex").unwrap();
                assert_eq!(
                    Route::choose(provider, Some(&saved.login.user), None)
                        .unwrap()
                        .choice(),
                    Some("direct")
                );
                let sources: Value =
                    serde_json::from_str(provider.accounts["accountProxySources"].get()).unwrap();
                assert_eq!(sources[first_user.to_lowercase()], "global");
                assert_eq!(fs::read(h.path(".codex/auth.json")).unwrap(), primary);
            }
            "same" => {
                assert!(matches!(result.state, LoginState::Connected));
                assert_eq!(result.account_id, "first");
                assert_eq!(
                    read(&h, ".codex/auth.json")["tokens"]["access_token"],
                    "approved"
                );
                assert_eq!(read(&h, "logins.json")[0]["custom"], "preserve");
            }
            _ => {
                assert!(matches!(result.state, LoginState::Failed), "{case}");
                assert_eq!(
                    result.failure.as_deref(),
                    Some(Error::Conflict.to_string().as_str())
                );
                assert_eq!(fs::read(path).unwrap(), before);
                assert_eq!(fs::read(providers_path).unwrap(), provider_bytes);
                assert_eq!(fs::read(h.path(".codex/auth.json")).unwrap(), primary);
            }
        }
    }
}

const DEVICE_CODE: &str = "/api/accounts/deviceauth/usercode";
const DEVICE_POLL: &str = "/api/accounts/deviceauth/token";
const TOKEN: &str = "/oauth/token";
const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";

fn approved() -> Value {
    json!({"authorization_code":"private-grant","code_verifier":"private-verifier"})
}
fn code(alias: bool) -> Value {
    if alias {
        json!({"usercode":"ABCD","device_auth_id":"private-poll","interval":"1"})
    } else {
        json!({"user_code":"ABCD","usercode":"wrong","device_auth_id":"private-poll","interval":1})
    }
}
#[tokio::test]
async fn device_requires_no_listener_accepts_both_spellings_and_pending_responses() {
    for alias in [false, true] {
        let h = home();
        let v = Vendor::serve(vec![
            (200, code(alias)),
            (403, Value::Null),
            (404, Value::Null),
            (200, approved()),
            tokens(),
        ])
        .await;
        let (adapter, rt) = host(h.home(), v.addr, v.addr.port());
        let sign = adapter
            .sign_ins(rt.clone())
            .with_listener(|_| panic!("device must not listen"));
        let a = sign.add(scope(), Some(Method::Device)).await.unwrap();
        assert_eq!(a.device_code.as_deref(), Some("ABCD"));
        assert_eq!(
            a.sign_in_url,
            Some(format!("http://{}/codex/device", v.addr))
        );
        assert!(a.callback_port.is_none());
        assert!(!a.paste_callback);
        assert!(matches!(
            sign.submit(
                &scope(),
                &a.login_id,
                "http://localhost/auth/callback?code=synthetic"
            ),
            Err(Error::Callback)
        ));
        redacted(&a);
        let result = finish(&sign, &a.login_id).await;
        sign.shutdown().await;
        redacted(&result);
        assert!(matches!(result.state, LoginState::Connected));
        {
            let calls = v.calls.lock().unwrap();
            assert_eq!(calls.len(), 5);
            assert_eq!(calls[0].0, DEVICE_CODE);
            assert_eq!(
                serde_json::from_str::<Value>(&calls[0].1).unwrap(),
                json!({"client_id":CLIENT_ID})
            );
            for (path, body, _) in &calls[1..4] {
                assert_eq!(path, DEVICE_POLL);
                assert_eq!(
                    serde_json::from_str::<Value>(body).unwrap(),
                    json!({"device_auth_id":"private-poll","user_code":"ABCD"})
                );
            }
            assert!(
                calls
                    .iter()
                    .all(|call| call.2.as_deref() == Some("codex_cli_rs"))
            );
            assert_eq!(calls[4].0, TOKEN);
            let form = params(&format!("http://localhost/?{}", calls[4].1));
            assert_eq!(
                form["redirect_uri"],
                format!("http://{}/deviceauth/callback", v.addr)
            );
            assert_eq!(form["client_id"], CLIENT_ID);
            assert_eq!(form["grant_type"], "authorization_code");
            assert_eq!(form["code_verifier"], "private-verifier");
            assert_eq!(form["code"], "private-grant");
        }
        v.stop().await;
        let key = key(&result.account_id);
        let db = library(&h);
        let saved = db.saved("codex").unwrap().get(&key).unwrap();
        let primary = read(&h, ".codex/auth.json");
        assert_eq!(seat(&saved).unwrap(), "ws-one");
        assert!(!saved.login.on);
        assert_eq!(primary["tokens"]["account_id"], "ws-one");
        assert_eq!(primary["tokens"]["refresh_token"], "rotate-private-access");
        assert_eq!(
            serde_json::from_str::<Value>(saved.record.get()).unwrap()["auth"],
            primary
        );
        assert_primary(&rt, &key);
    }
    let h = home();
    let v = Vendor::serve(vec![(404, json!({"error":"private-error"}))]).await;
    let (a, rt) = host(h.home(), v.addr, v.addr.port());
    let sign = a.sign_ins(rt);
    assert!(matches!(
        sign.add(scope(), Some(Method::Device)).await,
        Err(Error::DeviceUnavailable)
    ));
    sign.shutdown().await;
    assert_eq!(v.calls.lock().unwrap().len(), 1);
    assert!(!h.path("logins.json").exists());
    v.stop().await;
}

fn assert_primary(rt: &Runtime, key: &AccountKey) {
    rt.reload().unwrap();
    let frame = rt.pin();
    let accounts = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, Timestamp::UNIX_EPOCH)
        .unwrap();
    let active: Vec<_> = accounts.accounts["codex"]
        .iter()
        .filter(|row| row.login.active)
        .map(|row| &row.login.key)
        .collect();
    assert_eq!(active, [key]);
}

#[path = "device.rs"]
mod device;

async fn respond(listener: &TcpListener, reply: Option<(u16, Value)>) {
    let (mut stream, _) = timeout(LIMIT, listener.accept()).await.unwrap().unwrap();
    let mut bytes = [0; 8192];
    assert!(
        timeout(LIMIT, stream.read(&mut bytes))
            .await
            .unwrap()
            .unwrap()
            > 0
    );
    if let Some((status, body)) = reply {
        write_reply(&mut stream, status, body).await.unwrap();
    }
}

async fn write_reply(
    stream: &mut tokio::net::TcpStream,
    status: u16,
    body: Value,
) -> std::io::Result<()> {
    let content = body.to_string();
    let text = format!(
        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{content}",
        content.len()
    );
    stream.write_all(text.as_bytes()).await
}
#[tokio::test]
async fn device_stops_after_five_consecutive_transport_failures_but_pending_resets_them() {
    for recover in [false, true] {
        let h = home();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (adapter, rt) = host(h.home(), addr, addr.port());
        let sign = adapter.sign_ins(rt);
        let server = tokio::spawn(async move {
            respond(&listener, Some((200, code(true)))).await;
            for _ in 0..4 {
                respond(&listener, None).await;
            }
            if recover {
                respond(&listener, Some((403, Value::Null))).await;
                respond(&listener, None).await;
                respond(&listener, Some((200, approved()))).await;
                respond(&listener, Some(tokens())).await;
            } else {
                respond(&listener, None).await;
            }
            listener
        });
        let a = sign.add(scope(), Some(Method::Device)).await.unwrap();
        let result = finish(&sign, &a.login_id).await;
        let listener = server.await.unwrap();
        sign.shutdown().await;
        assert!(matches!(
            (recover, result.state),
            (true, LoginState::Connected) | (false, LoginState::Failed)
        ));
        assert!(
            timeout(Duration::from_millis(50), listener.accept())
                .await
                .is_err()
        );
        assert_eq!(h.path("logins.json").exists(), recover);
    }
}
#[tokio::test]
async fn device_expires_while_a_poll_is_in_flight() {
    let h = home();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (adapter, rt) = host(h.home(), addr, addr.port());
    let sign = adapter.sign_ins(rt);
    let server = tokio::spawn(async move {
        let mut body = code(false);
        body["interval"] = json!(885);
        respond(&listener, Some((200, body))).await;
        listener
    });
    let a = sign.add(scope(), Some(Method::Device)).await.unwrap();
    let listener = server.await.unwrap();
    let id = &a.login_id;
    // The exchange runs in a child of the attempt task. Advance in steps so
    // both tasks can install their timers, then wait for an actual request.
    tokio::time::pause();
    for _ in 0..890 {
        advance(Duration::from_secs(1)).await;
        tokio::task::yield_now().await;
    }
    tokio::time::resume();
    let (mut pending, _) = timeout(Duration::from_secs(5), listener.accept())
        .await
        .unwrap()
        .unwrap();
    let mut bytes = [0u8; 8192];
    let n = timeout(Duration::from_secs(3), pending.read(&mut bytes))
        .await
        .unwrap()
        .unwrap();
    assert!(bytes[..n].starts_with(b"POST /api/accounts/deviceauth/token "));
    tokio::time::pause();
    assert!(matches!(
        sign.status(&scope(), id).unwrap().state,
        LoginState::Pending
    ));
    advance(Duration::from_secs(10)).await;
    assert!(matches!(
        sign.status(&scope(), id).unwrap().state,
        LoginState::Expired
    ));
    tokio::time::resume();
    sign.shutdown().await;
    assert!(!h.path("logins.json").exists());
}
