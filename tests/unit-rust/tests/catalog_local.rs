#[path = "catalog/server.rs"]
mod server;
use jiff::Timestamp;
use moepie_core::{
    catalog::{FetchError, Fetcher, Live, Metadata, Snapshot},
    providers::{ProviderSet, presets},
};
use server::{Local, Server, ok, reply};
use std::collections::HashMap;

const NOW: Timestamp = Timestamp::UNIX_EPOCH;
const CHAT: &str = r#"{"data":[{"id":"talk"},{"id":"judge"},{"id":"jev-router"}]}"#;
async fn fetch(preset: &str, chat: &str, feed: Option<String>) -> (Snapshot, Live, Vec<String>) {
    let s = Server::new(std::iter::once(ok(chat)).chain(feed)).await;
    let p = presets().get(preset).unwrap().at_address(&s.base).unwrap();
    let result = Fetcher::new(&Local)
        .fetch(&p, &Metadata::default(), None, NOW)
        .await
        .unwrap();
    assert!(result.failures.is_empty(), "{:?}", result.failures);
    let snapshot = Snapshot::build(
        &ProviderSet {
            version: 1,
            providers: vec![p],
        },
        &Default::default(),
        Metadata::default(),
        &HashMap::from([(preset.into(), result.live.clone())]),
        NOW,
    )
    .unwrap();
    let requests = s.finish().await;
    assert!(requests[0].starts_with("get /v1/models "));
    assert!(!requests.iter().any(|r| r.contains("authorization:")));
    (snapshot, result.live, requests)
}

#[tokio::test]
async fn ollama_uses_tags_vision_and_exact_tags_without_guessing_jev() {
    let tags = r#"{"models":[{"model":"judge","name":"other","capabilities":["decision",null],"details":{"context_length":8192}},{"name":"vision:one","remote_host":"cloud.invalid","capabilities":["vision","decision"]},{"model":"old"}]}"#;
    let (snap, live, requests) = fetch("ollama", CHAT, Some(ok(tags))).await;
    assert!(requests[1].starts_with("get /api/tags "));
    let list = snap.listing("ollama").unwrap();
    assert_eq!(list.decisions.len(), 2);
    assert_eq!(live.decisions[0].image_input, Some(false));
    assert_eq!(list.decision("judge").unwrap().model.context, 8192);
    let vision = list.decision("vision:one").unwrap();
    assert!(vision.images);
    assert_eq!(vision.model.context, 65536);
    assert!(list.decision("judge:one").is_none());
    assert!(snap.resolve("judge").is_none());
    assert!(snap.resolve("jev-router").is_some());
}

#[tokio::test]
async fn omlx_status_uses_aliases_and_skips_hidden_classifiers() {
    let status = r#"{"models":[{"id":"actual","model_alias":"judge","engine_type":"decision","max_context_window":8192,"model_context_length":4096},{"id":"hidden","model_type":"decision","is_hidden":true},{"id":"other","model_type":"decision","model_context_length":4096}]}"#;
    let (snap, live, requests) = fetch("omlx", CHAT, Some(ok(status))).await;
    assert!(requests[1].starts_with("get /v1/models/status "));
    assert_eq!(live.decisions.len(), 2);
    assert_eq!(live.decisions[1].context, 4096);
    let list = snap.listing("omlx").unwrap();
    assert_eq!(list.decisions[0].model.id, "judge");
    assert!(list.decisions[0].images);
    assert_eq!(list.decisions[0].model.context, 8192);
    assert!(snap.resolve("judge").is_none());
}

#[tokio::test]
async fn mlx_capabilities_and_llama_architecture_keep_input_facts() {
    for (id, body) in [
        (
            "mlx-serve",
            r#"{"models":[{"id":"chat.gguf","loaded":false},{"id":"judge","capabilities":["decisions"],"max_model_len":8192,"context_length":4096,"input_modalities":["image","text"]}]}"#,
        ),
        (
            "llamacpp",
            r#"{"models":[{"name":"ignore"}],"data":[{"id":"chat.gguf"},{"id":"judge","architecture":{"output_modalities":["decisions"],"input_modalities":["image","text"]},"meta":{"n_ctx":8192}}]}"#,
        ),
    ] {
        let (snap, live, requests) = fetch(id, body, Some(ok(body))).await;
        assert!(requests[1].starts_with("get /v1/models "));
        assert_eq!(snap.models().len(), 1);
        assert_eq!(snap.models()[0].model.id, "chat.gguf");
        assert_eq!(live.decisions.len(), 1);
        assert_eq!(live.decisions[0].context, 8192);
        assert_eq!(live.decisions[0].image_input, Some(true));
    }
    let (snap, _, requests) = fetch("lmstudio", CHAT, None).await;
    assert_eq!(requests.len(), 1);
    assert_eq!(snap.models().len(), 3);
    assert!(snap.listing("lmstudio").unwrap().decisions.is_empty());
}

/// Ollama and oMLX list under `models` alone, llama.cpp under `data`. Rows under
/// the other name are some other program's.
#[tokio::test]
async fn a_feed_under_the_wrong_name_is_malformed() {
    for (id, wrong) in [
        (
            "ollama",
            r#"{"data":[{"name":"judge","capabilities":["decision"]}]}"#,
        ),
        (
            "omlx",
            r#"{"data":[{"id":"judge","model_type":"decision"}]}"#,
        ),
        (
            "llamacpp",
            r#"{"models":[{"id":"judge","architecture":{"output_modalities":["decisions"]}}]}"#,
        ),
    ] {
        let s = Server::new([ok(CHAT), ok(wrong)]).await;
        let mut p = presets().get(id).unwrap().at_address(&s.base).unwrap();
        p.decide = None;
        let r = Fetcher::new(&Local)
            .fetch(&p, &Metadata::default(), None, NOW)
            .await
            .unwrap();
        assert_eq!(r.failures, [FetchError::Malformed], "{id}");
        assert!(r.live.decisions.is_empty(), "{id}");
        s.finish().await;
    }
}

#[tokio::test]
async fn empty_capabilities_retire_classifiers_but_bad_feeds_cannot_replace_them() {
    for (id, good, empty) in [
        (
            "mlx-serve",
            r#"{"data":[{"id":"judge","capabilities":["decisions"]}]}"#,
            r#"{"data":[]}"#,
        ),
        (
            "omlx",
            r#"{"models":[{"id":"judge","model_type":"decision"}]}"#,
            r#"{"models":[]}"#,
        ),
        (
            "ollama",
            r#"{"models":[{"name":"judge","capabilities":["decision"]}]}"#,
            r#"{"models":[{"name":"old"}]}"#,
        ),
        (
            "llamacpp",
            r#"{"data":[{"id":"judge","architecture":{"output_modalities":["decisions"]}}]}"#,
            r#"{"data":[]}"#,
        ),
    ] {
        let s = Server::new(
            [reply(404, good), ok(good), ok("{"), ok("{}"), ok(empty)]
                .into_iter()
                .flat_map(|r| [ok(CHAT), r]),
        )
        .await;
        let mut p = presets().get(id).unwrap().at_address(&s.base).unwrap();
        p.decide = None;
        let mut old = None;
        for (count, error) in [
            (0, Some(FetchError::Status(404))),
            (1, None),
            (1, Some(FetchError::Malformed)),
            (1, Some(FetchError::Malformed)),
            (0, None),
        ] {
            let r = Fetcher::new(&Local)
                .fetch(&p, &Metadata::default(), old.as_ref(), NOW)
                .await
                .unwrap();
            assert_eq!(r.failures.first().copied(), error);
            assert_eq!(r.live.decisions.len(), count);
            old = Some(r.live);
        }
        s.finish().await;
    }
}
