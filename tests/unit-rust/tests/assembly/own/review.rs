use super::*;
use moepie_core::routes::groups::GroupFile;

fn groups(h: &TestSandbox, cfg: Value) {
    let f = GroupFile::open(&h.home().join("v2/groups.json")).unwrap();
    f.replace(
        &f.snapshot().revision(),
        serde_json::from_value(cfg).unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn gemini_uses_visible_ids_once() {
    for off in [true, false] {
        let h = shared();
        let peer = socket().await;
        providers(&h, address(&peer));
        groups(
            &h,
            json!({"noAutoGroups":off,"groups":[{"id":"left","name":"Left","members":["visible/m"]},{"id":"right","name":"Right","members":["secretprovider/m"]}]}),
        );
        let s = TestServer::start(&h, environment()).await;
        restricted(&s);
        for held in [false, true] {
            let get = |path| {
                if held {
                    s.remote(path).bearer_auth(KEY)
                } else {
                    s.request(Method::GET, path)
                }
            };
            let open = reply(get("/v1/models"), 200).await;
            let google = reply(get("/v1beta/models"), 200).await;
            let expected: Vec<_> = open["data"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| format!("models/{}", e["id"].as_str().unwrap()))
                .collect();
            let mut ids = std::collections::BTreeSet::new();
            for m in google["models"].as_array().unwrap() {
                let id = m["name"].as_str().unwrap();
                // A real auto group keeps its public ID. Never synthesize another.
                assert!(!id.starts_with("models/auto/") || id == "models/auto/m");
                assert!(ids.insert(id.to_owned()));
                assert!(!m["displayName"].as_str().unwrap().is_empty());
                if id == "models/group/left" {
                    assert_eq!(m["displayName"], "Left");
                }
            }
            assert!(ids.contains("models/group/left"));
            assert_eq!(ids.contains("models/group/right"), !held);
            assert_eq!(ids.contains("models/auto/m"), !off && !held);
            assert_eq!(ids, expected.into_iter().collect());
        }
        s.end().await;
    }
}

#[tokio::test]
async fn headers_before_body() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let h = shared();
    let s = TestServer::start(&h, environment()).await;
    restricted(&s);
    for (path, held, status) in [
        ("keys", true, 403),
        ("usage/requests", true, 403),
        ("usage/requests", false, 415),
        ("quotas/refresh", false, 200),
        ("keys/oidc", false, 401),
    ] {
        let mut stream = tokio::net::TcpStream::connect(s.at()).await.unwrap();
        let auth = if held {
            format!("{PAGE}: 1\r\nAuthorization: Bearer {KEY}\r\n")
        } else if path.ends_with("oidc") {
            "Authorization: Bearer fixture.oidc.token\r\n".into()
        } else {
            String::new()
        };
        let headers = format!(
            "POST {ROOT}{path} HTTP/1.1\r\nHost: {}\r\n{auth}Content-Type: text/plain\r\nContent-Length: 50\r\nExpect: 100-continue\r\n\r\n",
            s.at()
        );
        stream.write_all(headers.as_bytes()).await.unwrap();
        let mut line = String::new();
        timeout(
            Duration::from_secs(3),
            BufReader::new(stream).read_line(&mut line),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            line.starts_with(&format!("HTTP/1.1 {status} ")),
            "{path}: {line}"
        );
    }
    s.end().await;
}

#[tokio::test]
async fn endpoint_read_errors() {
    let h = shared();
    let s = TestServer::start(&h, environment()).await;
    for path in [
        "/api/chat",
        "/api/generate",
        "/api/show",
        "/v1/magpie/usage/requests",
        "/v1/magpie/keys",
    ] {
        let request = s
            .request(Method::POST, path)
            .header("content-encoding", "bogus")
            .json(&json!({}));
        let v = reply(request, 415).await;
        if path.starts_with("/api/") {
            assert!(v["error"].is_string());
        } else {
            assert!(v["error"]["message"].is_string());
        }
    }
    s.end().await;
}

#[tokio::test]
async fn first_issue_only_when_missing() {
    let h = TestSandbox::new();
    Inputs::initialize(h.home(), Default::default()).unwrap();
    let path = h.home().join("v2").join(access::FILE_NAME);
    let s = TestServer::start(&h, environment()).await;
    assert!(!path.exists());
    let issue = || {
        s.request(Method::POST, "/v1/magpie/keys")
            .json(&json!({"ttl":300}))
    };
    let first = reply(issue(), 201).await;
    assert_eq!(s.control.keys().list().unwrap().keys[0].id, first["id"]);
    std::fs::write(&path, b"broken").unwrap();
    assert!(!issue().send().await.unwrap().status().is_success());
    assert_eq!(std::fs::read(&path).unwrap(), b"broken");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    expect(issue(), 503).await;
    assert!(path.is_dir());
    s.end().await;
}

#[test]
fn first_cli_add_is_atomic() {
    let h = TestSandbox::new();
    let store = KeyStore::new(h.path(access::FILE_NAME));
    std::thread::scope(|scope| {
        for label in ["first", "second"] {
            let store = store.clone();
            scope.spawn(move || store.add(label, NewKey::Generated).unwrap());
        }
    });
    let list = store.list().unwrap();
    assert_eq!(list.keys.len(), 2);
    assert_ne!(list.keys[0].id, list.keys[1].id);
    assert!(h.path("gateway-keys.json.bak").is_file());
}

#[tokio::test]
async fn group_with_unlisted_member() {
    let h = shared();
    let listener = socket().await;
    let mut p = ProviderSettings::new("visible");
    p.endpoints.chat = Some(format!("http://{}/v1", address(&listener)));
    p.add_keys(&["fixture"], None).unwrap();
    p.models.push("m".into());
    p.discovery.insert(
        "unlisted".into(),
        serde_json::value::to_raw_value(&true).unwrap(),
    );
    ProviderFile::open(&h.home().join("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    groups(
        &h,
        json!({"groups":[{"id":"team","members":["visible/m"]}]}),
    );
    let app=axum::Router::new().route(CHAT,axum::routing::post(||async {axum::Json(json!({"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}))}));
    let peer = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let s = TestServer::start(&h, environment()).await;
    restricted(&s);
    let ans = reply(
        s.request(Method::POST, CHAT)
            .header(PAGE, "1")
            .bearer_auth(KEY)
            .json(&json!({"model":"group/team","messages":[{"role":"user","content":"hi"}]})),
        200,
    )
    .await;
    assert_eq!(ans["choices"][0]["message"]["content"], "ok");
    let v = reply(s.remote("/models").bearer_auth(KEY), 200).await;
    assert_eq!(v["data"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["data"][0]["id"], "group/team");
    s.end().await;
    peer.abort();
}

#[tokio::test]
async fn normalized_disabled() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    groups(
        &h,
        json!({"groups":[{"id":"empty","members":["visible/m"]}]}),
    );
    let s = TestServer::start(&h, environment()).await;
    disable(&s, &h);
    let (mut ws, _) = connect_async(format!("ws://{}/v1/responses", s.at()))
        .await
        .unwrap();
    for name in [
        "visible/m:off",
        "visible/m:OFF[1m]",
        "anthropic/visible/m:off",
        "anthropic/visible/m",
        "group/empty:off",
    ] {
        for path in [CHAT, &format!("/v1beta/models/{name}:countTokens")] {
            let v=reply(s.request(Method::POST,path).json(&json!({"model":name,"messages":[{"role":"user","content":"hi"}],"contents":[{"parts":[{"text":"hi"}]}]})),403).await;
            assert!(
                v["error"]["message"].as_str().unwrap().contains("disabled"),
                "{v}"
            );
        }
        ws.send(Message::Text(
            json!({"type":"response.create","model":name,"generate":false,"input":"hi"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
        let msg = timeout(Duration::from_secs(3), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_slice(&msg.into_data()).unwrap();
        assert_eq!(v["status"], 403, "{v}");
    }
    ws.close(None).await.unwrap();
    s.end().await;
}

#[tokio::test]
async fn current_provider_billing() {
    use moepie_core::{
        clock::TimeZone,
        usage::{Record, SqliteLedger},
    };
    let h = shared();
    let file = ProviderFile::open(&h.home().join("v2/providers.json")).unwrap();
    let db = SqliteLedger::open(&h.home().join("v2")).unwrap();
    for (id, host) in [
        ("paid", "old.invalid"),
        ("free", "current.invalid"),
        ("sub", "current.invalid"),
    ] {
        let mut p = ProviderSettings::new(id);
        p.endpoints.chat = Some("https://current.invalid/v1".into());
        p.models.push("m".into());
        p.add_keys(&["test-fixture"], None).unwrap();
        if id == "free" {
            p.billing.insert(
                "countFree".into(),
                serde_json::value::to_raw_value(&true).unwrap(),
            );
        }
        if id == "sub" {
            p.keys[0].plan = Some("coding".into());
        }
        file.insert(p).unwrap();
        let row = Record {
            agent: "test".into(),
            provider: id.into(),
            host: host.into(),
            model: "m".into(),
            status: 200,
            input: 8,
            output: 2,
            cost: Some(0.25),
            ..Record::start(SystemClock.now(), &TimeZone::UTC)
        };
        db.try_append(row.recorded().unwrap()).unwrap();
    }
    db.flush().unwrap();
    drop(db);
    let s = TestServer::start(&h, environment()).await;
    let v = reply(s.request(Method::GET, "/v1/magpie/usage?period=all"), 200).await;
    assert_eq!(v["calls"], 3, "{v}");
    for id in ["free/m", "sub/m", "paid/m @ old.invalid"] {
        assert!(
            v["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["id"] == id),
            "{v}"
        );
    }
    assert_eq!(v["billing"]["sub_calls"], 1);
    assert_eq!(v["billing"]["actual_calls"], 2);
    assert_eq!(v["billing"]["actual_cost"], 0.25);
    s.end().await;
}

#[tokio::test]
async fn usage_requests_compare_wire_names_after_reload() {
    use moepie_core::{
        clock::TimeZone,
        usage::{Record, SqliteLedger},
    };
    let h = shared();
    let db = SqliteLedger::open(&h.home().join("v2")).unwrap();
    for served in ["original", "wire-original", "another"] {
        let row = Record {
            agent: "test".into(),
            provider: "one".into(),
            model: "local".into(),
            served: served.into(),
            status: 200,
            input: 8,
            output: 2,
            ..Record::start(SystemClock.now(), &TimeZone::UTC)
        };
        db.try_append(row.recorded().unwrap()).unwrap();
    }
    db.close().unwrap();
    let s = TestServer::start(&h, environment()).await;
    let rows = async || {
        let v = reply(s.request(Method::GET, "/v1/magpie/usage/requests"), 200).await;
        let rows = v["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        rows.iter()
            .filter(|r| r["swapped"] == true)
            .map(|r| r["served"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(rows().await.len(), 3);
    let file = GatewayFile::open(h.home()).unwrap();
    let old = file.snapshot();
    let mut cfg = old.settings.clone();
    cfg.preferences
        .model_ids
        .insert("one/local".into(), "original".into());
    cfg.preferences
        .model_wires
        .insert("one/*".into(), "wire-*".into());
    file.replace(&old.revision(), cfg).unwrap();
    s.runtime.reload().unwrap();
    assert_eq!(rows().await, [json!("another")]);
    s.end().await;
}

// The summary counts both IDs as one model. Request rows keep the ID used.
#[tokio::test]
async fn usage_alias_in_summary_only() {
    use moepie_core::{
        clock::TimeZone,
        usage::{Record, SqliteLedger},
    };
    let h = shared();
    let db = SqliteLedger::open(&h.home().join("v2")).unwrap();
    for model in ["old-name", "new-name"] {
        let row = Record {
            agent: "test".into(),
            provider: "one".into(),
            model: model.into(),
            status: 200,
            input: 8,
            output: 2,
            ..Record::start(SystemClock.now(), &TimeZone::UTC)
        };
        db.try_append(row.recorded().unwrap()).unwrap();
    }
    db.flush().unwrap();
    drop(db);
    let s = TestServer::start(&h, environment()).await;
    let ids = async |path: &str, list: &str, field: &str| {
        let v = reply(s.request(Method::GET, path), 200).await;
        let mut ids: Vec<_> = v[list]
            .as_array()
            .unwrap_or_else(|| panic!("{v}"))
            .iter()
            .map(|e| e[field].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    };
    let summary = "/v1/magpie/usage?period=all";
    assert_eq!(
        ids(summary, "models", "id").await,
        ["one/new-name", "one/old-name"]
    );
    let file = GatewayFile::open(h.home()).unwrap();
    let old = file.snapshot();
    let mut cfg = old.settings.clone();
    cfg.preferences
        .set_usage_alias("old-name", Some("new-name"))
        .unwrap();
    file.replace(&old.revision(), cfg).unwrap();
    s.runtime.reload().unwrap();
    assert_eq!(ids(summary, "models", "id").await, ["one/new-name"]);
    assert_eq!(
        ids("/v1/magpie/usage/requests", "rows", "model").await,
        ["new-name", "old-name"]
    );
    s.end().await;
}

#[tokio::test]
async fn immediate_prune() {
    let h = shared();
    let store = KeyStore::new(h.home().join("v2").join(access::FILE_NAME));
    let keep = store.add("permanent", NewKey::Generated).unwrap();
    store
        .issue(
            None,
            access::Issue {
                ttl: access::MIN_TTL,
                ..Default::default()
            },
            SystemClock.now() - Duration::from_secs(7200),
        )
        .unwrap();
    assert_eq!(store.list().unwrap().keys.len(), 2);
    let s = TestServer::start(&h, environment()).await;
    s.end().await;
    let listed = store.list().unwrap();
    assert_eq!(listed.keys.len(), 1);
    assert_eq!(listed.keys[0].id, keep.key.id);
}

#[tokio::test]
async fn route_header_order() {
    let h = shared();
    let s = TestServer::start(&h, environment()).await;
    let names = [
        "x-magpie-session",
        "x-opencode-session",
        "x-session-affinity",
        "x-session-id",
        "session_id",
        "session-id",
        "x-claude-code-session-id",
        "x-conversation-id",
        "x-deepseek-harness-session-id",
    ];
    for i in 0..names.len() {
        let mut r = s.request(Method::GET, "/v1/magpie/route");
        for &k in &names[i..] {
            r = r.header(k, k);
        }
        assert_eq!(reply(r, 200).await["session"], names[i]);
    }
    assert_eq!(
        reply(
            s.request(Method::GET, "/v1/magpie/route?session=query")
                .header(names[0], "explicit"),
            200
        )
        .await["session"],
        "query"
    );
    s.end().await;
}

#[tokio::test]
async fn lifted_null_then_map() {
    use moepie_gateway::{Gateway, Services, live::Frame, routes};
    let frame = Arc::new(Frame::explicit(Default::default()));
    let g = Gateway::listen(
        move || frame.clone(),
        Default::default(),
        client(),
        Services::memory(Arc::new(SystemClock)),
    );
    let app = routes(g.clone()).into_make_service_with_connect_info::<SocketAddr>();
    let peer = socket().await;
    let addr = address(&peer);
    let server = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let http = client();
    let get = || http.get(format!("http://{addr}/v1/magpie/trace"));
    assert_eq!(reply(get(), 200).await.get("lifted"), Some(&Value::Null));
    let now = SystemClock.now();
    g.services().with(|r, _| r.lift("p", now));
    assert_eq!(
        reply(get(), 200).await["lifted"],
        json!({"p":now.to_string()})
    );
    server.abort();
}

#[tokio::test]
async fn routing_edges_and_delegation() {
    let h = shared();
    let mut env = environment();
    env.agents.ids = vec![("cli".into(), "cli".into())];
    let s = TestServer::start(&h, env).await;
    let keys = s.control.keys();
    let browser = keys.add("browser", NewKey::Browser).unwrap();
    for path in [
        "/api/version",
        "/v1/magpie/keys",
        "/v1/magpie/usage",
        "/models",
    ] {
        expect(s.remote(path).bearer_auth(browser.secret()), 403).await;
        expect(s.request(Method::OPTIONS, path), 404).await;
        expect(s.request(Method::OPTIONS, path).header(PAGE, "1"), 401).await;
        let head = s.request(Method::HEAD, path).send().await.unwrap();
        assert_eq!(head.status(), 200, "{path}");
        assert!(head.bytes().await.unwrap().is_empty());
        expect(s.request(Method::GET, &format!("{path}/")), 404).await;
    }
    assert_eq!(
        reply(s.request(Method::GET, "/agent/cli/api/version"), 200).await["version"],
        "0.12.6"
    );
    let path = "/v1/magpie/keys";
    let parent = keys.add("issuer", NewKey::Generated).unwrap();
    keys.edit(
        &parent.key.id,
        &keys.list().unwrap().revision,
        Edit::Issues(true),
        SystemClock.now(),
    )
    .unwrap();
    let request = |method, path| {
        s.request(method, path)
            .header(PAGE, "1")
            .bearer_auth(parent.secret())
    };
    let child = reply(request(Method::POST, path).json(&json!({"ttl":300})), 201).await;
    assert_eq!(child["issuer"], parent.key.id);
    let bearer = child["key"].as_str().unwrap();
    expect(s.remote("/models").bearer_auth(bearer), 200).await;
    expect(
        s.request(Method::POST, path)
            .header(PAGE, "1")
            .bearer_auth(bearer)
            .json(&json!({"ttl":120})),
        403,
    )
    .await;
    assert_eq!(
        reply(request(Method::GET, path), 200).await["keys"][0]["id"],
        child["id"]
    );
    let url = format!("{path}/{}", child["id"].as_str().unwrap());
    assert_eq!(
        reply(request(Method::DELETE, &url), 200).await["revoked"],
        child["id"]
    );
    expect(s.remote("/models").bearer_auth(bearer), 401).await;
    s.end().await;
}

#[tokio::test]
async fn oversized_posts() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let h = shared();
    let s = TestServer::start(&h, environment()).await;
    for (path, limit) in [
        ("/v1/magpie/keys", 1 << 20),
        ("/v1/magpie/usage/requests", 32 << 20),
        ("/api/show", 512 << 20),
    ] {
        let mut stream = tokio::net::TcpStream::connect(s.at()).await.unwrap();
        let headers = format!(
            "POST {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            s.at(),
            limit + 1
        );
        stream.write_all(headers.as_bytes()).await.unwrap();
        let mut raw = String::new();
        timeout(Duration::from_secs(3), stream.read_to_string(&mut raw))
            .await
            .unwrap()
            .unwrap();
        assert!(raw.starts_with("HTTP/1.1 413 "), "{path} {raw}");
        let value: Value = serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
        if path.starts_with("/api/") {
            assert!(value["error"].is_string())
        } else {
            assert!(value["error"]["message"].is_string())
        }
    }
    s.end().await;
}
