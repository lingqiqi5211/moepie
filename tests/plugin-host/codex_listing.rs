use super::*;
use moepie_core::access::{self, AccountRef};
use moepie_gateway::codex::host::Catalog;

struct CachedCatalog;

impl Accounts for CachedCatalog {
    fn catalog(&self, _: &str, _: &axum::http::HeaderMap, _: &str) -> Catalog {
        Catalog {
            cached: vec![
                json!({"slug":"stale-native-record","display_name":"Cached native","visibility":"list"}),
            ],
            ..Default::default()
        }
    }

    fn readings<'a>(&'a self, _: &'a Generation, _: Timestamp) -> BoxFuture<'a, Option<Readings>> {
        Box::pin(async { Some(Readings::default()) })
    }
}

async fn models(base: &str, token: &str) -> Vec<String> {
    let reply = client()
        .get(format!("{base}/backend-api/codex/models"))
        .header("x-api-key", token)
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    reply.json::<Value>().await.unwrap()["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["slug"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn codex_models_use_current_plugin_seats_and_limit_alias_grants_and_native_cache() {
    let sandbox = TestSandbox::new();
    let host = host(&sandbox);
    let native = Arc::new(Native::default());
    let (initial, _) = frame(&sandbox, &host, native.clone(), 1).await;
    let state = Arc::new(RwLock::new(initial));
    let source = state.clone();
    let mut services = Services::memory(Arc::new(SystemClock));
    services.accounts = Some(Arc::new(CachedCatalog));
    let gateway = Gateway::listen(
        move || source.read().unwrap().clone(),
        Default::default(),
        client(),
        services,
    );
    let keys = KeyStore::create(&sandbox.path("codex-keys.json")).unwrap();
    let all = keys.add("all", NewKey::Generated).unwrap();
    keyed::edit(&keys, &all, Edit::Quotas(true), SystemClock.now());
    let limited = keys.add("one", NewKey::Generated).unwrap();
    let (base, task) = listen(keyed::routes(&gateway, keys.clone())).await;

    let visible = models(&base, all.secret()).await;
    for id in [
        "fixture/left",
        "fixture/right",
        "ordinary/m",
        "stale-native-record",
    ] {
        assert!(
            visible.iter().any(|slug| slug == id),
            "missing model {id}: {visible:?}"
        );
    }
    let json = client()
        .get(format!(
            "{base}/v1/magpie/accounts?models=1&provider=fixture"
        ))
        .header("x-api-key", all.secret())
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let references: Vec<_> = json["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| AccountRef {
            provider: row["provider"].as_str().unwrap(),
            id: row["id"].as_str().unwrap(),
            label: row["label"].as_str().unwrap(),
        })
        .collect();
    let selection = access::Accounts::resolve(&["fixture/Left seat".into()], &references).unwrap();
    keyed::edit(
        &keys,
        &limited,
        Edit::Accounts(selection),
        SystemClock.now(),
    );
    let visible = models(&base, limited.secret()).await;
    assert!(visible.iter().any(|slug| slug == "fixture/left"));
    for denied in ["fixture/right", "stale-native-record"] {
        assert!(
            !visible.iter().any(|slug| slug == denied),
            "unexpected model {denied}"
        );
    }

    let path = sandbox.path("data/plugin-auth.json");
    let mut slots: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let slots = slots.as_object_mut().unwrap();
    slots.remove("fixture");
    slots.remove("fixture#b");
    fs::write(path, serde_json::to_vec(slots).unwrap()).unwrap();
    let (empty, _) = frame(&sandbox, &host, native.clone(), 2).await;
    *state.write().unwrap() = empty;
    for token in [all.secret(), limited.secret()] {
        let visible = models(&base, token).await;
        assert!(!visible.iter().any(|slug| slug.starts_with("fixture/")));
    }
    assert_eq!(native.0.load(Ordering::SeqCst), 0);
    task.abort();
    gateway.services().shutdown().await.unwrap();
    host.shutdown().await.unwrap();
}
