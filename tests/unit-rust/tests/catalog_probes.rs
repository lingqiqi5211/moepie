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

#[test]
fn probes_use_manual_picks_before_discovery_without_guessing_a_classifier() {
    for preset in ["ollama", "remote-magpie"] {
        let mut p = ProviderSettings::from_preset(preset, None).unwrap();
        if p.is_remote() {
            p.endpoints.chat = Some("https://peer.invalid".into());
            p.add_key("example-peer", None).unwrap();
        }
        p.models = vec!["typed".into()];
        let set = ProviderSet::parse(
            &serde_json::to_vec(&ProviderSet {
                version: 1,
                providers: vec![p],
            })
            .unwrap(),
        )
        .unwrap();
        let p = &set.providers[0];
        let prefs = Preferences::default();
        let s = Snapshot::build(
            &set,
            &prefs,
            Metadata::default(),
            &HashMap::new(),
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        let l = s.listing(&p.id).unwrap();
        assert!(l.decision_probe(p, "typed", &prefs).is_err());
        let probes = l.endpoint_probes(p, &prefs).unwrap();
        assert!(!probes.is_empty());
        for req in probes {
            assert!(!req.url().path().ends_with("systemone"));
            let body: Value =
                serde_json::from_slice(req.body().unwrap().as_bytes().unwrap()).unwrap();
            assert_eq!(body["model"], "typed");
        }
    }
}
#[tokio::test]
async fn probes_prefer_the_target_family_then_the_first_enabled_id() {
    use moepie_core::providers::Protocol::*;
    let page = r#"{"data":[{"id":"vendor/Claude-demo"},{"id":"other"},{"id":"vendor/O3"},{"id":"Gemini-demo"}]}"#;
    let server = Server::new([ok(page)]).await;
    let mut p = ProviderSettings::from_preset("remote-magpie", None).unwrap();
    p.endpoints.chat = Some(server.base.clone());
    p.add_key("example-peer", None).unwrap();
    let set = ProviderSet::parse(
        &serde_json::to_vec(&ProviderSet {
            version: 1,
            providers: vec![p],
        })
        .unwrap(),
    )
    .unwrap();
    let p = &set.providers[0];
    let mut prefs = Preferences::default();
    let db = Metadata::default();
    let now = Timestamp::UNIX_EPOCH;
    let live = Fetcher::new(&Local)
        .fetch(p, &db, None, now)
        .await
        .unwrap()
        .live;
    server.finish().await;
    let snap = Snapshot::build(
        &set,
        &prefs,
        db,
        &HashMap::from([(p.id.clone(), live)]),
        now,
    )
    .unwrap();
    let list = snap.listing(&p.id).unwrap();
    for (api, want) in [
        (Chat, "other"),
        (Responses, "vendor/O3"),
        (Anthropic, "vendor/Claude-demo"),
        (Gemini, "Gemini-demo"),
    ] {
        assert_eq!(list.probe_model(api, &prefs).unwrap().model.id, want);
    }
    prefs.disabled_models.push("vendor/O3".into());
    assert_eq!(
        list.probe_model(Responses, &prefs).unwrap().model.id,
        "vendor/Claude-demo"
    );
}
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
