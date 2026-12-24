//! Exercise the shared recovery path through each provider's own parser.
#[path = "catalog/server.rs"]
mod server;
use jiff::Timestamp;
use moepie_core::{
    catalog::{Fetcher, LiveCache, Metadata, Schedule},
    providers::{ProviderSet, ProviderSettings, presets},
};
use serde_json::{json, value::to_raw_value};
use server::{Local, Server, ok};

#[tokio::test]
async fn peer_and_local_lists_recover_with_nullable_fields_after_clock_rollback() {
    for id in [
        "remote-magpie",
        "ollama",
        "omlx",
        "mlx-serve",
        "llamacpp",
        "lmstudio",
    ] {
        let mut responses = vec![ok(
            r#"{"data":[null,{"id":"talk","context_length":null,"magpie_price":null}],"error":""}"#,
        )];
        let feed = match id {
            "ollama" => {
                json!({"models":[null,{"model":null,"name":"judge","details":null,"capabilities":["decision"]}]})
            }
            "omlx" => {
                json!({"models":[null,{"id":"judge","model_alias":null,"is_hidden":null,"model_type":"decision"}]})
            }
            "mlx-serve" => {
                json!({"data":[null,{"id":"judge","input_modalities":null,"max_model_len":null,"capabilities":["decisions"]}]})
            }
            "llamacpp" => {
                json!({"data":[null,{"id":"judge","meta":null,"architecture":{"input_modalities":null,"output_modalities":["decisions"]}}]})
            }
            _ => serde_json::Value::Null,
        };
        if !feed.is_null() {
            let mut doc = feed.clone();
            doc["error"] = json!("");
            responses.push(ok(&doc.to_string()));
        }
        let s = Server::new(responses.iter().cloned().cycle().take(responses.len() * 2)).await;
        let mut p = if id == "remote-magpie" {
            let mut x = ProviderSettings::from_preset(id, None).unwrap();
            x.endpoints.chat = Some(s.base.clone());
            let bytes = serde_json::to_vec(&ProviderSet {
                version: 1,
                providers: vec![x],
            })
            .unwrap();
            ProviderSet::parse(&bytes).unwrap().providers.remove(0)
        } else {
            presets().get(id).unwrap().at_address(&s.base).unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = LiveCache::new(dir.path(), &p.id);
        std::fs::create_dir_all(cache.path().parent().unwrap()).unwrap();
        std::fs::write(cache.path(), "null").unwrap();
        p.discovery
            .insert("refreshEvery".into(), to_raw_value("1h").unwrap());
        assert!(Schedule::default().list_due(&p, Some(Timestamp::MAX), Timestamp::UNIX_EPOCH));
        for now in [Timestamp::MAX, Timestamp::UNIX_EPOCH] {
            let r = cache
                .refresh(&Fetcher::new(&Local), &p, &Metadata::default(), now)
                .await
                .unwrap();
            assert!(r.failures.is_empty(), "{id}");
            let live = cache.load().unwrap().unwrap().value;
            assert_eq!(live.timestamp(), Some(now));
            assert_eq!(live.models[0].id, "talk");
            if !feed.is_null() {
                assert_eq!(live.decisions[0].id, "judge");
            }
        }
        s.finish().await;
    }
}
