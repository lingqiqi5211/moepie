use super::*;
use moepie_core::{
    catalog::{Live, LiveCache, Model},
    providers::Protocol,
};
use serde_json::value::to_raw_value;

const PATH: &str = "/v1/magpie/accounts";
const FIRST: &str = "fixture-only-first";
const NEXT: &str = "fixture-only-second";
const OFF: &str = "fixture-only-stopped";

fn wide(h: &TestSandbox, addr: SocketAddr) -> ProviderSettings {
    let mut p = ProviderSettings::new("wide");
    p.name = "Wide".into();
    p.endpoints.chat = Some(format!("http://{addr}/v1"));
    p.add_key(FIRST, None).unwrap();
    let id = p.add_key(NEXT, Some("北冥".into())).unwrap();
    p.set_key_models(&id, &["m3".into(), "m29".into()]).unwrap();
    p.add_key(OFF, Some("stopped".into())).unwrap();
    p.keys[2].enabled = false;
    p.keys[2].models = Some(vec!["not-listed".into()]);
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(p.clone())
        .unwrap();
    let mut models: Vec<_> = (0..30)
        .map(|i| Model {
            id: format!("m{i}"),
            name: format!("Model {i}"),
            context: 200000 + i,
            output: 32000,
            efforts: vec!["low".into(), "high".into()],
            ..Default::default()
        })
        .collect();
    models.push(Model {
        id: "wrong-api".into(),
        apis: vec![Protocol::Messages],
        ..Default::default()
    });
    LiveCache::new(&h.path("v2"), "wide")
        .store(Live {
            models,
            fetched_at: Some(SystemClock.now().to_string()),
            ..Default::default()
        })
        .unwrap();
    p
}

#[tokio::test]
async fn pin_review_discovery_advertises_accounts_once() {
    let h = shared();
    let s = TestServer::start(&h, environment()).await;
    for path in ["/v1", "/v1/"] {
        let info = reply(s.request(Method::GET, path), 200).await;
        assert_eq!(
            info["apis"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|p| *p == PATH)
                .count(),
            1
        );
    }
    s.end().await;
}

#[tokio::test]
async fn accounts_review_unavailable_is_scoped_and_last_good_survives() {
    use moepie_core::accounts::Discovery;
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let mut p = ProviderSettings::new("pool");
    p.account_only = true;
    p.models.push("m".into());
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    let path = h.path("logins.json");
    std::fs::write(&path, "broken-fixture-data").unwrap();
    let s = TestServer::start(&h, environment()).await;
    let query = format!("{PATH}?provider=POOL");
    let id = restricted(&s);
    let keys = s.control.keys();
    let edit = |e| {
        keys.edit(&id, &keys.list().unwrap().revision, e, SystemClock.now())
            .unwrap()
    };
    expect(s.remote(PATH).bearer_auth(KEY), 403).await;
    edit(Edit::Quotas(true));
    assert_eq!(
        reply(s.remote(&query).bearer_auth(KEY), 200).await["data"],
        json!([])
    );
    assert_eq!(
        reply(s.remote(PATH).bearer_auth(KEY), 200).await["data"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let get = |path: &str| s.request(Method::GET, path);
    assert_eq!(
        reply(get(&format!("{PATH}?provider=visible")), 200).await["data"][0]["provider"],
        "visible"
    );
    assert_eq!(
        reply(get(&format!("{PATH}?provider=missing")), 200).await["data"],
        json!([])
    );
    for target in [PATH, &query] {
        let body = reply(get(target), 503).await;
        assert_eq!(body["error"]["message"], "gateway storage unavailable");
        for hidden in [
            "logins.json",
            "broken-fixture-data",
            "pool",
            "secretprovider",
        ] {
            assert!(!body.to_string().contains(hidden));
        }
    }
    std::fs::write(
        &path,
        r#"[{"agent":"pool","user":"fixture","id":"one","on":true}]"#,
    )
    .unwrap();
    for state in [Discovery::Enabled, Discovery::Stale] {
        if state == Discovery::Stale {
            std::fs::write(&path, "broken-again").unwrap();
        }
        super::super::accounts::wait_for_discovery(&s, state).await;
        assert_eq!(reply(get(&query), 200).await["data"][0]["pin"], "pool/one");
    }
    s.end().await;
}

const POOL: &str = r#"[{"agent":"pool","user":"visible-user","id":"one","on":true},{"agent":"pool","user":"hidden-user","id":"two","on":true}]"#;

fn pool(unlisted: bool, broken: bool) -> TestSandbox {
    let h = shared();
    let mut p = ProviderSettings::new("pool");
    p.account_only = true;
    p.models.push("m".into());
    if unlisted {
        p.discovery
            .insert("unlisted".into(), to_raw_value(&true).unwrap());
    }
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    LiveCache::new(&h.path("v2"), "pool")
        .store(Live {
            models: ["m", "unpublished"]
                .map(|id| Model {
                    id: id.into(),
                    ..Default::default()
                })
                .into(),
            fetched_at: Some(SystemClock.now().to_string()),
            ..Default::default()
        })
        .unwrap();
    std::fs::write(h.path("logins.json"), if broken { "broken" } else { POOL }).unwrap();
    h
}

#[tokio::test]
async fn accounts_subscription_scope_is_limited_to_published_grants() {
    for broken in [false, true] {
        let h = pool(false, broken);
        let s = TestServer::start(&h, environment()).await;
        let keys = s.control.keys();
        let id = keys.add("reader", NewKey::Custom(KEY)).unwrap().key.id;
        let edit = |e| {
            keys.edit(&id, &keys.list().unwrap().revision, e, SystemClock.now())
                .unwrap()
        };
        let get = || {
            s.remote("/v1/magpie/accounts?provider=pool&models=1")
                .bearer_auth(KEY)
        };
        edit(Edit::Limit(
            None,
            moepie_core::budget::Limit {
                tokens: 100,
                ..Default::default()
            },
        ));
        expect(get(), 403).await;
        edit(Edit::Quotas(true));
        let status = if broken { 503 } else { 200 };
        for grant in [None, Some("pool/m"), Some("pool/*")] {
            if let Some(model) = grant {
                edit(Edit::Models(vec![model.into()]));
            }
            let v = reply(get(), status).await;
            if broken {
                assert_eq!(v["error"]["message"], "gateway storage unavailable");
            } else {
                assert_eq!(v["data"].as_array().unwrap().len(), 2, "{grant:?} {v}");
            }
        }
        for model in ["other/*", "pool/unpublished", "group/missing"] {
            edit(Edit::Models(vec![model.into()]));
            assert_eq!(reply(get(), 200).await["data"], json!([]), "{model}");
        }
        edit(Edit::Models(vec![]));
        edit(Edit::Accounts(
            access::Accounts::resolve(
                &["pool/one".into()],
                &[access::AccountRef {
                    provider: "pool",
                    id: "one",
                    label: "visible-user",
                }],
            )
            .unwrap(),
        ));
        if broken {
            expect(get(), 503).await;
            std::fs::write(h.path("logins.json"), POOL).unwrap();
            timeout(Duration::from_secs(15), async {
                while s.runtime.pin().generation.groups.lookup("pool/m").is_none() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .expect("recovered subscription was not published");
        }
        let v = reply(get(), 200).await;
        assert_eq!(v["data"].as_array().unwrap().len(), 1);
        assert_eq!(v["data"][0]["pin"], "pool/one");
        assert!(!v.to_string().contains("hidden-user"));
        s.end().await;
    }
}

#[tokio::test]
async fn accounts_subscription_cold_failure_requires_a_grant() {
    let h = pool(false, true);
    let s = TestServer::start(&h, environment()).await;
    let id = restricted(&s);
    let keys = s.control.keys();
    let edit = |e| {
        keys.edit(&id, &keys.list().unwrap().revision, e, SystemClock.now())
            .unwrap()
    };
    let get = || s.remote(PATH).bearer_auth(KEY);
    edit(Edit::Quotas(true));
    assert_eq!(reply(get(), 200).await["data"], json!([]));
    edit(Edit::Models(vec!["pool/m".into()]));
    let error = reply(get(), 503).await;
    assert_eq!(error["error"]["message"], "gateway storage unavailable");
    assert!(!error.to_string().contains("pool"));
    s.end().await;
}

#[tokio::test]
async fn accounts_subscription_unlisted_requires_a_group() {
    for broken in [true, false] {
        let h = pool(true, broken);
        if !broken {
            let groups =
                moepie_core::routes::groups::GroupFile::open(&h.path("v2/groups.json")).unwrap();
            groups
                .replace(
                    &groups.snapshot().revision(),
                    serde_json::from_value(json!({"groups":[{"id":"team","members":["pool/m"]}]}))
                        .unwrap(),
                )
                .unwrap();
        }
        let s = TestServer::start(&h, environment()).await;
        let id = restricted(&s);
        let keys = s.control.keys();
        let edit = |e| {
            keys.edit(&id, &keys.list().unwrap().revision, e, SystemClock.now())
                .unwrap()
        };
        let get = || s.remote("/v1/magpie/accounts?models=1").bearer_auth(KEY);
        edit(Edit::Quotas(true));
        edit(Edit::Models(vec!["other/*".into()]));
        assert_eq!(reply(get(), 200).await["data"], json!([]));
        if broken {
            edit(Edit::Models(vec!["pool/*".into()]));
            assert_eq!(reply(get(), 200).await["data"], json!([]));
        } else {
            edit(Edit::Models(vec!["group/team".into()]));
            let v = reply(get(), 200).await;
            assert_eq!(v["data"].as_array().unwrap().len(), 2);
            assert!(v["data"][0].get("models").is_none());
        }
        s.end().await;
    }
}

#[tokio::test]
async fn accounts_review_empty_disabled_unicode_and_head() {
    let h = shared();
    let peer = socket().await;
    let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    let mut off = ProviderSettings::new("offline");
    off.endpoints.chat = Some(format!("http://{}/v1", address(&peer)));
    off.models.push("m".into());
    off.add_key("合成凭据不会出现在行内", None).unwrap();
    off.enabled = false;
    file.insert(off).unwrap();
    let mut p = ProviderSettings::new("pool");
    p.account_only = true;
    p.models.push("m".into());
    file.insert(p).unwrap();
    std::fs::write(h.path("logins.json"), "[]").unwrap();
    let s = TestServer::start(&h, environment()).await;
    let body = reply(s.request(Method::GET, PATH), 200).await;
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["on"], false);
    assert_eq!(body["data"][0]["label"], "••••••••");
    assert!(!body.to_string().contains("合成"));
    let head = s.request(Method::HEAD, PATH).send().await.unwrap();
    assert_eq!(head.status(), 200);
    assert!(head.bytes().await.unwrap().is_empty());
    let keys = s.control.keys();
    let id = keys.add("held", NewKey::Custom(KEY)).unwrap().key.id;
    for e in [Edit::Models(vec!["offline/*".into()]), Edit::Quotas(true)] {
        keys.edit(&id, &keys.list().unwrap().revision, e, SystemClock.now())
            .unwrap();
    }
    assert_eq!(
        reply(s.remote(PATH).bearer_auth(KEY), 200).await["data"],
        json!([])
    );
    s.end().await;
}

#[tokio::test]
async fn accounts_list_ids_full_and_login_state() {
    let mut settings = GatewaySettings {
        lan: true,
        ..Default::default()
    };
    settings.preferences.model_prices.insert(
        "wide/m29".into(),
        to_raw_value(&json!({"input":3,"output":4,"cache_read":0,"cache_write":0})).unwrap(),
    );
    let h = home(settings);
    let peer = socket().await;
    let p = wide(&h, address(&peer));
    let mut pool = ProviderSettings::new("pool");
    pool.account_only = true;
    pool.models.push("m".into());
    pool.accounts.insert(
        "accountNames".into(),
        to_raw_value(&json!({"alice":"Same", "bob":"Same"})).unwrap(),
    );
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(pool)
        .unwrap();
    std::fs::write(h.path("logins.json"),json!([
        {"agent":"pool","id":"one","user":"alice","on":true,"plan":"pro","token":"fixture-login-token"},
        {"agent":"pool","id":"two","user":"bob","on":false}
    ]).to_string()).unwrap();
    let s = TestServer::start(&h, environment()).await;
    let get = |q: &str| s.request(Method::GET, &format!("{PATH}{q}"));
    let all = reply(get(""), 200).await;
    assert_eq!(all["object"], "list");
    assert_eq!(all["data"].as_array().unwrap().len(), 5, "{all}");
    for private in [FIRST, NEXT, OFF, "fixture-login-token", &p.keys[0].id] {
        assert!(!all.to_string().contains(private));
    }
    let pool = reply(get("?provider=Pool"), 200).await;
    let users = pool["data"].as_array().unwrap();
    assert_eq!(users.len(), 2);
    assert_eq!(users[0]["label"], "Same");
    assert_eq!(users[1]["label"], "Same");
    assert_ne!(users[0]["id"], users[1]["id"]);
    let a = users.iter().find(|a| a["user"] == "alice").unwrap();
    assert_eq!(
        a,
        &json!({"provider":"pool","providerName":"pool","id":"one","pin":"pool/one","kind":"account","on":true,"label":"Same","user":"alice","plan":"pro"})
    );
    assert!(users.iter().any(|a| a["user"] == "bob" && a["on"] == false));
    assert_eq!(
        reply(get("?provider=missing"), 200).await,
        json!({"object":"list","data":[]})
    );
    let plain = reply(get("?provider=+WiDE+&models=no"), 200).await;
    let id = p.keys[0].legacy_fingerprint();
    assert_eq!(
        plain["data"][0],
        json!({"provider":"wide","providerName":"Wide","id":id,"pin":format!("wide/{id}"),"kind":"key","label":"fixt…irst","on":true})
    );
    assert_eq!(plain["data"][2]["on"], false);
    for q in ["1", "TrUe", "+YES+"] {
        let body = reply(get(&format!("?provider=wide&models={q}")), 200).await;
        let rows = &body["data"];
        assert_eq!(
            rows[0]["models"],
            json!((0..30).map(|i| format!("m{i}")).collect::<Vec<_>>())
        );
        assert_eq!(rows[1]["models"], json!(["m3", "m29"]));
        assert!(rows[2].get("models").is_none());
    }
    let full = reply(get("?provider=wide&models=Full"), 200).await;
    let shown = reply(s.request(Method::GET, "/v1/models"), 200).await;
    let far = &full["data"][1]["models"][1];
    assert_eq!(far["id"], "wide/m29");
    assert_eq!(far["name"], far["display_name"]);
    assert_eq!(far["context_window"], 200029);
    assert_eq!(far["reasoning_levels"], json!(["low", "high"]));
    assert_eq!(far["pricing"]["prompt"], "0.000003");
    let shown: Vec<_> = shown["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["owned_by"] == "wide")
        .collect();
    assert_eq!(shown.len(), 24);
    for (name, val) in shown[3].as_object().unwrap() {
        assert_eq!(&full["data"][1]["models"][0][name], val);
    }
    s.end().await;
}

#[tokio::test]
async fn accounts_remote_pin_round_trip() {
    use axum::{Json, Router, http::HeaderMap, routing::post};
    use std::sync::Mutex;
    let h = shared();
    let peer = socket().await;
    let mut p = ProviderSettings::new("pool");
    p.endpoints.chat = Some(format!("http://{}/v1", address(&peer)));
    p.models.push("m".into());
    p.add_key(FIRST, Some("main".into())).unwrap();
    p.add_key(OFF, Some("spare".into())).unwrap();
    p.keys[1].enabled = false;
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let app = Router::new().route("/v1/chat/completions", post(move |headers: HeaderMap| async move {
        assert!(!headers.contains_key("x-magpie-account"));
        sink.lock().unwrap().push(headers["authorization"].to_str().unwrap().to_owned());
        Json(json!({"id":"r","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}))
    }));
    let task = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let s = TestServer::start(&h, environment()).await;
    let keys = s.control.keys();
    let id = keys.add("caller", NewKey::Custom(KEY)).unwrap().key.id;
    let rows = reply(s.remote(PATH).bearer_auth(KEY), 200).await;
    let row = &rows["data"][1];
    assert_eq!(row["on"], false);
    let pin = row["pin"].as_str().unwrap();
    let send = || {
        s.request(Method::POST, CHAT)
            .header(PAGE, "1")
            .bearer_auth(KEY)
            .json(&json!({"model":"pool/m","messages":[{"role":"user","content":"ping"}]}))
    };
    let header = "x-magpie-account";
    expect(send().header(header, pin), 200).await;
    expect(send(), 200).await;
    keys.edit(
        &id,
        &keys.list().unwrap().revision,
        Edit::Models(vec!["pool/*".into()]),
        SystemClock.now(),
    )
    .unwrap();
    expect(s.remote(PATH).bearer_auth(KEY), 403).await;
    let body = reply(send().header(header, pin), 403).await;
    assert!(body.to_string().contains("turned off"));
    expect(send().header(header, "absent"), 404).await;
    for secret in [OFF, FIRST, KEY] {
        assert!(!rows.to_string().contains(secret) && !body.to_string().contains(secret));
    }
    assert_eq!(
        *seen.lock().unwrap(),
        [format!("Bearer {OFF}"), format!("Bearer {FIRST}")]
    );
    s.end().await;
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn pin_provider_case_uses_only_the_listed_provider() {
    use axum::{Json, Router, http::Uri};
    use std::sync::Mutex;
    let h = shared();
    let peer = socket().await;
    let at = address(&peer);
    let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    for id in ["P", "p"] {
        let mut p = ProviderSettings::new(id);
        p.endpoints.chat = Some(format!("http://{at}/{id}/v1"));
        p.models.push("m".into());
        p.add_key(FIRST, None).unwrap();
        file.insert(p).unwrap();
    }
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    let app = Router::new().fallback(move |uri: Uri| async move {
        sink.lock().unwrap().push(uri.path().to_owned());
        Json(json!({"id":"r","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}))
    });
    let task = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let s = TestServer::start(&h, environment()).await;
    let rows = reply(s.request(Method::GET, PATH), 200).await;
    let pin = |provider: &str| {
        let row = rows["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["provider"] == provider)
            .unwrap();
        row["pin"].as_str().unwrap()
    };
    let ask = |pin: &str| {
        s.request(Method::POST, CHAT)
            .header("x-magpie-account", pin)
            .json(&json!({"model":"p/m","messages":[{"role":"user","content":"ping"}]}))
    };
    let wrong = ask(pin("P")).send().await.unwrap();
    assert_eq!(
        wrong.status(),
        404,
        "upstream paths: {:?}",
        seen.lock().unwrap()
    );
    assert!(seen.lock().unwrap().is_empty());
    expect(ask(pin("p")), 200).await;
    assert_eq!(*seen.lock().unwrap(), ["/p/v1/chat/completions"]);
    s.end().await;
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn accounts_held_reader_and_hidden_prices() {
    let h = shared();
    let peer = socket().await;
    let p = wide(&h, address(&peer));
    let s = TestServer::start(&h, environment()).await;
    expect(s.remote(PATH), 401).await;
    expect(s.remote(PATH).bearer_auth("sk-magpie-unknown"), 401).await;
    let keys = s.control.keys();
    let id = keys.add("read", NewKey::Custom(KEY)).unwrap().key.id;
    read_only::restrict(&h, &id, false);
    let get = || s.remote(&format!("{PATH}?models=full")).bearer_auth(KEY);
    assert_eq!(reply(get(), 200).await["data"].as_array().unwrap().len(), 3);
    let edit = |e| {
        keys.edit(&id, &keys.list().unwrap().revision, e, SystemClock.now())
            .unwrap()
    };
    edit(Edit::Limit(
        None,
        moepie_core::budget::Limit {
            tokens: 100,
            ..Default::default()
        },
    ));
    expect(get(), 403).await;
    edit(Edit::Quotas(true));
    assert_eq!(reply(get(), 200).await["data"].as_array().unwrap().len(), 3);
    edit(Edit::Quotas(false));
    edit(Edit::Models(vec!["wide/m3".into(), "wide/m28".into()]));
    expect(get(), 403).await;
    edit(Edit::Quotas(true));
    let body = reply(get(), 200).await;
    assert_eq!(body["data"].as_array().unwrap().len(), 2);
    assert_eq!(body["data"][0]["models"][1]["id"], "wide/m28");
    assert!(!body.to_string().contains("m29"));
    let kid = &p.keys[1].id;
    edit(Edit::Accounts(
        access::Accounts::resolve(
            &[format!("wide/{kid}")],
            &[access::AccountRef {
                provider: "wide",
                id: kid,
                label: "北冥",
            }],
        )
        .unwrap(),
    ));
    let body = reply(get(), 200).await;
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["id"], p.keys[1].legacy_fingerprint());
    assert_eq!(body["data"][0]["models"].as_array().unwrap().len(), 1);
    edit(Edit::Models(vec!["wide/m4".into()]));
    assert_eq!(reply(get(), 200).await["data"], json!([]));
    expect(s.request(Method::POST, CHAT).bearer_auth(KEY), 403).await;
    read_only::restrict(&h, &id, true);
    expect(get(), 403).await;
    s.end().await;
}
