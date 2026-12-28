use super::*;
use moepie_core::{
    clock::{Clock, TimeZone},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
    usage::{Record, SqliteLedger},
};
use moepie_gateway::codex::host::GENERIC_PROMPT;
use serde_json::Value;

const CATALOG: &str = "/v1/codex/models";

fn provider(h: &TestSandbox, id: &str, names: &[String]) {
    let mut p = ProviderSettings::new(id);
    p.endpoints.responses = Some("http://127.0.0.1:0/v1".into());
    p.models = names.to_vec();
    p.add_keys(&["synthetic-upstream-key"], None).unwrap();
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
}

fn key(h: &TestSandbox, name: &str) -> access::Credential {
    KeyStore::new(h.path("v2").join(access::FILE_NAME))
        .issue(
            None,
            access::Issue {
                name: name.into(),
                ttl: access::MIN_TTL,
                models: vec!["pool/*".into()],
                ..Default::default()
            },
            SystemClock.now(),
        )
        .unwrap()
}

fn ids(body: &Value) -> Vec<&str> {
    body["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["slug"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn catalog_uses_only_current_keys_codex_turns_for_first_hundred() {
    let mut cfg = GatewaySettings {
        lan: true,
        ..Default::default()
    };
    let models: Vec<_> = (0..104).map(|i| format!("m{i:03}")).collect();
    let ordered: Vec<_> = models
        .iter()
        .map(|m| format!("pool/{m}"))
        .chain(["blocked/extra".into()])
        .collect();
    cfg.preferences.default_model_limit = Some(200);
    cfg.preferences
        .picked_models
        .insert("codex".into(), ordered.clone());
    cfg.preferences
        .ordered_models
        .insert("codex".into(), ordered);
    let h = home(cfg);
    provider(&h, "pool", &models);
    provider(&h, "blocked", &["extra".into()]);
    let a = key(&h, "one");
    let b = key(&h, "two");
    let now = SystemClock.now();
    let db = SqliteLedger::open(&h.path("v2")).unwrap();
    for (key, model, kind, source, age) in [
        (&a, "pool/m102", "", "", 0),
        (&b, "pool/m103", "", "", 0),
        (&a, "blocked/extra", "", "", 0),
        (&a, "pool/m101", "", "reported", 0),
        (&a, "pool/m100", "model_list", "probe", 0),
        (&a, "pool/m103", "", "", 31 * 86400),
    ] {
        let mut row = Record::start(now - Duration::from_secs(age), &TimeZone::UTC);
        row.caller_key_id.clone_from(&key.key.id);
        row.agent = "codex".into();
        row.model = model.into();
        row.requested = model.into();
        row.status = 429;
        row.kind = kind.into();
        row.source = source.into();
        db.try_append(row.recorded().unwrap()).unwrap();
    }
    db.flush().unwrap();
    drop(db);
    let server = TestServer::start(&h, environment()).await;
    expect(server.remote(CATALOG), 401).await;
    for (key, promoted, other) in [
        (&a, "pool/m102", "pool/m103"),
        (&b, "pool/m103", "pool/m102"),
    ] {
        let response = server
            .remote(&format!("{CATALOG}?client_version=0.152.0"))
            .bearer_auth(key.secret())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert!(!response.headers().contains_key("x-magpie-left-out"));
        let body: Value = response.json().await.unwrap();
        let ids = ids(&body);
        assert_eq!(ids.len(), 104);
        assert!(ids[..100].contains(&promoted));
        for id in [other, "pool/m100", "pool/m101"] {
            assert!(!ids[..100].contains(&id), "{id}");
        }
        assert!(!ids.contains(&"blocked/extra"));
    }
    server.end().await;
}

#[tokio::test]
async fn api_key_only_catalogs_supply_generic_model_instructions() {
    let h = home(GatewaySettings {
        lan: true,
        ..Default::default()
    });
    provider(&h, "pool", &["model".into()]);
    let key = key(&h, "remote-codex");
    let server = TestServer::start(&h, environment()).await;
    for path in [CATALOG, "/backend-api/codex/models"] {
        let response = server
            .remote(path)
            .bearer_auth(key.secret())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let body: Value = response.json().await.unwrap();
        assert_eq!(ids(&body), ["pool/model"], "{path}");
        assert_eq!(
            body["models"][0]["base_instructions"], GENERIC_PROMPT,
            "{path}"
        );
    }
    server.end().await;
}

#[tokio::test]
async fn catalog_counts_only_authorized_oversized_rows_and_keeps_a_later_small_row() {
    let mut cfg = GatewaySettings {
        lan: true,
        ..Default::default()
    };
    let order: Vec<String> = vec![
        "pool/first".into(),
        "blocked/large".into(),
        "pool/second".into(),
        "pool/last".into(),
    ];
    for id in &order[..3] {
        cfg.preferences
            .model_names
            .insert(id.clone(), "n".repeat(310_000));
    }
    cfg.preferences
        .picked_models
        .insert("codex".into(), order.clone());
    cfg.preferences.ordered_models.insert("codex".into(), order);
    let h = home(cfg);
    provider(
        &h,
        "pool",
        &["first".into(), "second".into(), "last".into()],
    );
    provider(&h, "blocked", &["large".into()]);
    let key = key(&h, "scoped");
    let server = TestServer::start(&h, environment()).await;
    let response = server
        .remote(CATALOG)
        .bearer_auth(key.secret())
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["x-magpie-left-out"], "1");
    assert_eq!(response.headers()["content-type"], "application/json");
    let body = response.bytes().await.unwrap();
    assert!(body.len() <= 1 << 20);
    assert_eq!(
        ids(&serde_json::from_slice::<Value>(&body).unwrap()),
        ["pool/first", "pool/last"]
    );
    server.end().await;
}
