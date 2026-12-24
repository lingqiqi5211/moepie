#[path = "catalog/server.rs"]
mod server;
use jiff::Timestamp;
use moepie_core::{
    catalog::{Fetcher, Metadata, Preferences, Snapshot},
    providers::{ProviderSet, ProviderSettings, presets},
};
use serde_json::{Value, value::to_raw_value};
use server::{Local, Server, ok};
use std::collections::HashMap;

#[tokio::test]
async fn only_peer_classifiers_take_conversation_overrides_and_probes_use_one_listing() {
    for peer in [true, false] {
        let page = r#"{"data":[{"id":"judge","kind":"decision","capabilities":["decisions"],"context_length":8192},{"id":"talk"}]}"#;
        let mut responses = vec![ok(page)];
        if !peer {
            responses.push(ok(page));
        }
        if peer {
            responses.push(ok(r#"{"answers":{"ok":true}}"#));
        }
        let s = Server::new(responses).await;
        let mut p = if peer {
            let mut p = ProviderSettings::from_preset("remote-magpie", None).unwrap();
            p.endpoints.chat = Some(s.base.clone());
            p.add_key("example-peer", None).unwrap();
            ProviderSet::parse(
                &serde_json::to_vec(&ProviderSet {
                    version: 1,
                    providers: vec![p],
                })
                .unwrap(),
            )
            .unwrap()
            .providers
            .remove(0)
        } else {
            presets()
                .get("mlx-serve")
                .unwrap()
                .at_address(&s.base)
                .unwrap()
        };
        p.discovery.insert(
            "contexts".into(),
            to_raw_value(&serde_json::json!({"judge":32768})).unwrap(),
        );
        let mut prefs = Preferences::default();
        prefs
            .model_names
            .insert(format!("{}/judge", p.id), "Renamed".into());
        let db = Metadata::default();
        let now = Timestamp::UNIX_EPOCH;
        let live = Fetcher::new(&Local)
            .fetch(&p, &db, None, now)
            .await
            .unwrap()
            .live;
        let snap = Snapshot::build(
            &ProviderSet {
                version: 1,
                providers: vec![p.clone()],
            },
            &prefs,
            db,
            &HashMap::from([(p.id.clone(), live)]),
            now,
        )
        .unwrap();
        let list = snap.listing(&p.id).unwrap();
        let judge = &list.decision("judge").unwrap().model;
        assert_eq!(judge.name, if peer { "Renamed" } else { "judge" });
        assert_eq!(judge.context, if peer { 32768 } else { 8192 });
        let probes = list.endpoint_probes(&p, &prefs).unwrap();
        assert_eq!(probes.len(), 3);
        for request in probes {
            let body: Value =
                serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
            assert_eq!(body["model"], "talk");
            assert!(matches!(
                request.url().path(),
                "/v1/chat/completions" | "/v1/responses" | "/v1/messages"
            ));
        }
        assert!(list.decision_probe(&p, "talk", &prefs).is_err());
        let req = list.decision_probe(&p, "judge", &prefs).unwrap();
        let body: Value = serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(body["model"], "judge");
        assert_eq!(body["questions"]["ok"]["type"], "noul");
        assert_eq!(req.url().path(), "/v1/systemone");
        if peer {
            p.send_remote(&Local, p.keys.first(), req, Default::default())
                .await
                .unwrap();
        }
        prefs.disabled_models.push("judge".into());
        assert!(list.decision_probe(&p, "judge", &prefs).is_err());
        let requests = s.finish().await;
        if peer {
            assert!(
                requests[1].starts_with("post /v1/systemone ")
                    && requests[1].contains("x-api-key: example-peer")
            );
        }
    }
}
