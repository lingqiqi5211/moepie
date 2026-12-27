use super::*;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error, Message, client::IntoClientRequest},
};

pub(super) fn restrict(h: &TestSandbox, id: &str, browser: bool) {
    let path = h.home().join("v2").join(access::FILE_NAME);
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let key = doc["keys"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|r| r["key"]["id"] == id)
        .unwrap();
    key["key"]["readOnly"] = true.into();
    key["key"]["browser"] = browser.into();
    key["key"]["issues"] = false.into();
    std::fs::write(path, serde_json::to_vec(&doc).unwrap()).unwrap();
}

#[tokio::test]
async fn pin_wire_rejection_follows_auth_and_skips_read_routes() {
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let s = TestServer::start(&h, environment()).await;
    let id = s
        .control
        .keys()
        .add("reader", NewKey::Custom(KEY))
        .unwrap()
        .key
        .id;
    let bad = |method, path: &str| {
        s.request(method, path).header(
            "x-magpie-account",
            reqwest::header::HeaderValue::from_bytes(b"bad-\xff").unwrap(),
        )
    };
    expect(
        bad(Method::POST, CHAT).bearer_auth("sk-magpie-key-missing"),
        401,
    )
    .await;
    expect(bad(Method::POST, CHAT).bearer_auth(KEY), 400).await;
    expect(bad(Method::GET, "/v1/models").bearer_auth(KEY), 200).await;
    restrict(&h, &id, false);
    let denied = reply(bad(Method::POST, CHAT).bearer_auth(KEY), 403).await;
    assert_eq!(denied["error"]["code"], "gateway_key_read_only");
    expect(
        bad(Method::GET, "/v1/magpie/accounts").bearer_auth(KEY),
        200,
    )
    .await;
    s.end().await;
}

#[tokio::test]
async fn read_only_review_me_hides_choices() {
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let s = TestServer::start(&h, environment()).await;
    let id = s
        .control
        .keys()
        .add("reader", NewKey::Custom(KEY))
        .unwrap()
        .key
        .id;
    let get = || s.remote("/v1/magpie/me").bearer_auth(KEY);
    let ordinary = reply(get(), 200).await;
    assert!(!ordinary["models"].as_array().unwrap().is_empty());
    restrict(&h, &id, false);
    let me = reply(get(), 200).await;
    assert_eq!(me["models"], json!([]));
    assert_eq!(me["tiers"], json!({}));
    assert_eq!(me["readOnly"], true);
    assert_eq!(ordinary["readOnly"], false);
    assert_eq!(me["usage"], ordinary["usage"]);
    s.end().await;
}

#[tokio::test]
async fn read_only_review_browser_requires_the_exact_get_pattern() {
    use axum::{Router, routing::any};
    use moepie_gateway::guard::{Guard, Policy};
    const EXT: &str = "/v1/magpie/browser/extension";
    let h = shared();
    let keys = KeyStore::new(h.path("v2/gateway-keys.json"));
    let id = keys.add("extension", NewKey::Custom(KEY)).unwrap().key.id;
    restrict(&h, &id, true);
    for pattern in [EXT, "/v1/magpie/browser/{action}"] {
        let guard = Guard {
            policy: Arc::new(Policy::new(None, "")),
            keys: keys.clone(),
            clock: Arc::new(SystemClock),
            throttle: Default::default(),
        };
        let routes = Router::new().route(pattern, any(|| async { "extension" }));
        let server = guard
            .wrap(routes)
            .into_make_service_with_connect_info::<SocketAddr>();
        let peer = socket().await;
        let at = address(&peer);
        let task = tokio::spawn(async move { axum::serve(peer, server).await.unwrap() });
        let http = client();
        let get = |method, path: &str| {
            http.request(method, format!("http://{at}{path}"))
                .bearer_auth(KEY)
        };
        expect(
            get(Method::GET, EXT),
            if pattern == EXT { 200 } else { 403 },
        )
        .await;
        for method in [Method::HEAD, Method::POST, Method::DELETE] {
            expect(get(method, EXT), 403).await;
        }
        expect(get(Method::GET, "/v1/magpie/accounts"), 403).await;
        task.abort();
        let _ = task.await;
    }
}

#[tokio::test]
async fn read_only_parent_disables_an_existing_oidc_rule() {
    use moepie_core::access::oidc;
    let h = shared();
    let s = TestServer::start(&h, environment()).await;
    let keys = s.control.keys();
    let id = keys.add("issuer", NewKey::Custom(KEY)).unwrap().key.id;
    keys.edit(
        &id,
        &keys.list().unwrap().revision,
        Edit::Issues(true),
        SystemClock.now(),
    )
    .unwrap();
    let stale = keys.check(KEY, SystemClock.now()).unwrap();
    oidc::add(
        h.home(),
        oidc::Rule {
            issuer: "https://ci.invalid".into(),
            key: id.clone(),
            claims: [("sub".into(), "project".into())].into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(oidc::rules(h.home()).unwrap().len(), 1);
    restrict(&h, &id, false);
    assert!(oidc::rules(h.home()).unwrap().is_empty());
    assert!(
        keys.issue(
            Some(&stale),
            access::Issue {
                ttl: Duration::from_secs(600),
                ..Default::default()
            },
            SystemClock.now()
        )
        .is_err()
    );
    assert_eq!(keys.list().unwrap().keys.len(), 1);
    s.end().await;
}

#[tokio::test]
async fn read_only_before_intake_and_each_socket_turn() {
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let mut env = environment();
    env.agents.ids.push(("cli".into(), "cli".into()));
    let s = TestServer::start(&h, env).await;
    let keys = s.control.keys();
    let id = keys.add("reader", NewKey::Custom(KEY)).unwrap().key.id;
    keys.edit(
        &id,
        &keys.list().unwrap().revision,
        Edit::Issues(true),
        SystemClock.now(),
    )
    .unwrap();
    let issuer = keys.check(KEY, SystemClock.now()).unwrap();
    let child = keys
        .issue(
            Some(&issuer),
            access::Issue {
                ttl: Duration::from_secs(600),
                ..Default::default()
            },
            SystemClock.now(),
        )
        .unwrap();
    let upgrade = || {
        let mut req = format!("ws://{}/v1/responses", s.at())
            .into_client_request()
            .unwrap();
        req.headers_mut().insert("x-api-key", KEY.parse().unwrap());
        req
    };
    let (mut ws, _) = connect_async(upgrade()).await.unwrap();
    restrict(&h, &id, false);
    assert!(matches!(connect_async(upgrade()).await, Err(Error::Http(r)) if r.status() == 403));
    ws.send(Message::Text(
        json!({"type":"response.create","model":"visible/m","generate":false,"input":"hi"})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let msg = timeout(Duration::from_secs(5), ws.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&msg.into_data()).unwrap()["status"],
        403
    );
    drop(ws);
    assert!(keys.refresh(&issuer, SystemClock.now()).unwrap().read_only);
    expect(
        s.request(Method::POST, CHAT)
            .bearer_auth(child.secret())
            .body("invalid"),
        403,
    )
    .await;
    expect(
        s.request(Method::GET, "/agent/cli/v1/magpie/quotas")
            .bearer_auth(KEY),
        200,
    )
    .await;
    for req in [
        s.remote("/agent/unknown/v1/magpie/quotas"),
        s.request(Method::GET, "/agent/unknown/v1/magpie/quotas"),
    ] {
        assert_eq!(
            reply(req.bearer_auth(KEY), 403).await["error"]["code"],
            "gateway_key_read_only"
        );
    }
    for path in [
        "/",
        "/v1",
        "/v1/",
        "/v1/magpie/quotas",
        "/v1/magpie/quotas/history",
        "/v1/magpie/quotas/cards",
        "/v1/magpie/limit",
        "/v1/magpie/usage",
        "/v1/magpie/usage/requests",
        "/v1/magpie/concurrency",
        "/v1/magpie/me",
        "/agent/cli/v1/magpie/quotas",
    ] {
        expect(s.remote(path).bearer_auth(KEY), 200).await;
    }
    for (method, path) in [
        (Method::GET, "/v1/magpie/quotas/new"),
        (Method::GET, "/v1/magpie/quotas/"),
        (Method::GET, "/v1/magpie/keys"),
        (Method::GET, "/v1/magpie/trace"),
        (Method::GET, "/models"),
        (Method::GET, "/v1/models/visible/m"),
        (Method::POST, "/v1/magpie/usage/requests"),
        (Method::POST, "/v1/magpie/quotas/refresh"),
        (Method::POST, "/v1/magpie/keys"),
        (Method::DELETE, "/v1/magpie/keys/any"),
        (Method::POST, "/agent/cli/chat/completions"),
        (Method::POST, CHAT),
        (Method::POST, "/v1/messages/count_tokens"),
        (Method::POST, "/responses"),
        (Method::POST, "/backend-api/codex/responses"),
        (Method::POST, "/api/chat"),
    ] {
        let denied = reply(
            s.request(method, path)
                .header("x-api-key", KEY)
                .body("invalid"),
            403,
        )
        .await;
        assert_eq!(denied["error"]["code"], "gateway_key_read_only", "{path}");
    }
    expect(
        s.request(Method::POST, CHAT)
            .bearer_auth(KEY)
            .json(&json!({"model":"visible/m","messages":[]})),
        403,
    )
    .await;
    assert!(
        timeout(Duration::from_millis(50), peer.accept())
            .await
            .is_err()
    );
    restrict(&h, &id, true);
    for path in ["/v1/magpie/quotas", "/v1/magpie/browser/extension"] {
        expect(s.request(Method::GET, path).bearer_auth(KEY), 403).await;
    }
    s.end().await;
}
