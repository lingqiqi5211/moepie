#[path = "catalog/redirect.rs"]
mod redirect;
#[path = "catalog/server.rs"]
mod server;
use jiff::Timestamp;
use moepie_core::{
    catalog::{Fetcher, Kind, Metadata, Preferences, Snapshot},
    providers::{Protocol, ProviderSet, ProviderSettings},
};
use server::{Local, Server, ok, reply};
use std::collections::HashMap;
const NOW: Timestamp = Timestamp::UNIX_EPOCH;
const LIST: &str = r#"{"data":[{"id":"a"}]}"#;
fn provider(s: &Server) -> ProviderSettings {
    let mut p = ProviderSettings::new("vendor");
    p.endpoints.chat = Some(format!("{}/v1", s.base));
    p
}
#[tokio::test]
async fn pages_preserve_query_native_apis_and_kimi_facts() {
    let s=Server::new([ok(r#"{"data":[{"id":"a","display_name":"A","supported_endpoints":["/v1/responses"],"native_endpoints":["/messages"],"reasoning":{"type":"only","effort":{"default":"high"}},"tools":{"dynamic_load":true},"service_tiers":["priority",{"id":"priority"}],"supported_reasoning_levels":[{"effort":"high"}],"modalities":{"input":["image/png"]}}],"has_more":true,"last_id":"a/b"}"#),ok(r#"{"models":[{"id":"m","type_target":"openai"},{"id":"flux-1"},{"id":"text-embedding"}]}"#)]).await;
    let mut p = provider(&s);
    p.discovery.insert(
        "modelsURL".into(),
        serde_json::value::to_raw_value(&format!("{}/exact?keep=1", s.base)).unwrap(),
    );
    p.headers.insert("user-agent".into(), "demo".into());
    let out = Fetcher::new(&Local)
        .fetch(&p, &Metadata::default(), None, NOW)
        .await
        .unwrap();
    let ms = out.live.models;
    assert_eq!(ms.len(), 3);
    assert_eq!(ms[0].apis, [Protocol::Messages]);
    assert_eq!(ms[0].name, "A");
    assert!(ms[0].always_thinks && ms[0].dynamic_tools && ms[0].images);
    assert_eq!(ms[0].efforts, ["high"]);
    assert_eq!(ms[0].default_effort, "high");
    assert_eq!(ms[0].tiers, ["priority"]);
    assert_eq!(ms[1].apis, [Protocol::Chat, Protocol::Responses]);
    assert_eq!(ms[2].kind, Kind::Image);
    let requests = s.finish().await;
    assert!(requests[0].starts_with("get /exact?keep=1 "));
    assert_eq!(requests[0].matches("user-agent:").count(), 1);
    assert!(requests[1].contains("?keep=1&after_id=a%2fb&limit=1000 "));
}
#[tokio::test]
async fn list_headers_have_fresh_sessions_and_display_names_win_over_vendor_prefixes() {
    let names = r#"{"data":[{"id":"org/id","name":"Vendor: Model"},{"id":"v","name":"Model:free"},{"id":"named","name":"Vendor: Model","display_name":"Vendor: Display"}]}"#;
    let s = Server::new([ok(names), ok(names)]).await;
    let mut p = provider(&s);
    p.add_key("test-only", None).unwrap();
    p.headers
        .insert("authorization".into(), "Bearer custom".into());
    p.headers
        .insert("x-session-id".into(), "${sessionId}".into());
    for _ in 0..2 {
        let list = Fetcher::new(&Local)
            .fetch(&p, &Metadata::default(), None, NOW)
            .await
            .unwrap();
        assert_eq!(
            list.live
                .models
                .iter()
                .map(|m| m.name.as_str())
                .collect::<Vec<_>>(),
            ["org/id", "Model:free", "Vendor: Display"]
        );
    }
    let requests = s.finish().await;
    let sessions = requests
        .iter()
        .map(|r| {
            assert_eq!(r.matches("authorization:").count(), 1);
            assert!(r.contains("authorization: bearer custom"));
            let id = r
                .lines()
                .find_map(|l| l.strip_prefix("x-session-id: "))
                .unwrap();
            assert!(!id.is_empty() && !id.contains("${"));
            id
        })
        .collect::<Vec<_>>();
    assert_ne!(sessions[0], sessions[1]);
}
#[tokio::test]
async fn gemini_uses_google_key_and_filters_non_generation_methods() {
    let s=Server::new([ok(r#"{"models":[{"name":"models/skip","supportedGenerationMethods":["embedContent"]}],"nextPageToken":"a+b"}"#),ok(r#"{"models":[{"name":"models/g","displayName":"Gem","inputTokenLimit":8192,"outputTokenLimit":2048}]}"#)]).await;
    let mut p = ProviderSettings::new("g");
    p.endpoints.gemini = Some(s.base.clone());
    p.add_key("test-key", None).unwrap();
    let ms = Fetcher::new(&Local)
        .fetch(&p, &Metadata::default(), None, NOW)
        .await
        .unwrap()
        .live
        .models;
    assert_eq!(ms.len(), 1);
    let m = &ms[0];
    assert_eq!(
        (&*m.id, &*m.name, m.context, m.output),
        ("g", "Gem", 8192, 2048)
    );
    let q = s.finish().await;
    assert!(q[1].contains("pagesize=1000&pagetoken=a%2bb"));
    assert!(
        q.iter()
            .all(|r| r.contains("x-goog-api-key: test-key") && !r.contains("authorization:"))
    );
}
#[tokio::test]
async fn learns_only_on_an_explicit_dual_header_refusal() {
    let s = Server::new([
        reply(401, "authorization and x-api-key cannot both be present"),
        reply(403, "forbidden"),
        ok(LIST),
        ok(LIST),
    ])
    .await;
    let mut p = ProviderSettings::new("a");
    p.endpoints.anthropic = Some(s.base.clone());
    p.add_key("test-key", None).unwrap();
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    let first = f.fetch(&p, &db, None, NOW).await.unwrap();
    assert_eq!(first.learned_auth.as_deref(), Some("bearer"));
    p.auth_header = first.learned_auth;
    f.fetch(&p, &db, None, NOW).await.unwrap();
    let r = s.finish().await;
    assert!(
        r.iter()
            .all(|x| x.contains("anthropic-version: 2023-06-01"))
    );
    assert!(r[0].contains("authorization:") && r[0].contains("x-api-key:"));
    assert!(!r[1].contains("authorization:") && r[1].contains("x-api-key:"));
    assert!(
        r[2..]
            .iter()
            .all(|x| x.contains("authorization: bearer test-key") && !x.contains("x-api-key:"))
    );
}
#[tokio::test]
async fn a_failed_key_and_a_failed_protocol_keep_only_their_last_lists() {
    let s = Server::new([
        ok(LIST),
        ok(r#"{"models":[{"name":"models/b"}]}"#),
        ok(r#"{"data":[{"id":"c"}]}"#),
        ok(r#"{"models":[{"name":"models/d"}]}"#),
        ok(r#"{"data":[{"id":"new"}]}"#),
        reply(401, "denied"),
        reply(401, "denied"),
        reply(401, "denied"),
    ])
    .await;
    let mut p = provider(&s);
    p.endpoints.gemini = Some(format!("{}/google", s.base));
    p.add_key("test-a", None).unwrap();
    p.add_key("test-b", None).unwrap();
    let db = Metadata::default();
    let f = Fetcher::new(&Local);
    let first = f.fetch(&p, &db, None, NOW).await.unwrap();
    let second = f.fetch(&p, &db, Some(&first.live), NOW).await.unwrap();
    assert_eq!(second.failures.len(), 2);
    assert_eq!(
        second
            .live
            .models
            .iter()
            .map(|m| &*m.id)
            .collect::<Vec<_>>(),
        ["new", "b", "c", "d"]
    );
    p.add_key("test-c", None).unwrap();
    let snap = Snapshot::build(
        &ProviderSet {
            version: 1,
            providers: vec![p.clone()],
        },
        &Preferences::default(),
        db,
        &HashMap::from([(p.id.clone(), second.live)]),
        NOW,
    )
    .unwrap();
    let list = snap.listing("vendor").unwrap();
    let b = snap.lookup("vendor/b").unwrap();
    assert!(
        list.serves(&p.keys[0], b) && !list.serves(&p.keys[1], b) && list.serves(&p.keys[2], b)
    );
    let q = s.finish().await;
    assert!(q[0].contains("test-a") && q[2].contains("test-b"));
}
#[tokio::test]
async fn a_whole_key_outage_does_not_revive_a_retired_protocol_association() {
    let both = r#"{"models":[{"name":"models/b"},{"name":"models/gone"}]}"#;
    let kept = r#"{"models":[{"name":"models/b"}]}"#;
    let down = || reply(401, "refused");
    let s = Server::new([
        ok(LIST),
        ok(both),
        ok(LIST),
        ok(both),
        ok(LIST),
        ok(kept),
        down(),
        down(),
        ok(LIST),
        down(),
        ok(LIST),
        down(),
    ])
    .await;
    let mut p = provider(&s);
    p.endpoints.gemini = Some(format!("{}/google", s.base));
    p.add_key("test-1", None).unwrap();
    p.add_key("test-2", None).unwrap();
    let db = Metadata::default();
    let f = Fetcher::new(&Local);
    let first = f.fetch(&p, &db, None, NOW).await.unwrap().live;
    let second = f.fetch(&p, &db, Some(&first), NOW).await.unwrap().live;
    assert_eq!(second.models[2].id, "gone");
    assert_eq!(second.models[2].keys, [p.keys[1].id.clone()]);
    let third = f.fetch(&p, &db, Some(&second), NOW).await.unwrap().live;
    assert_eq!(
        third
            .models
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(third.models[1].keys.len(), 2);
    assert_eq!(s.finish().await.len(), 12);
}
#[tokio::test]
async fn azure_prefers_deployments_and_uses_api_key_for_fallback() {
    let s = Server::new([reply(403, "denied"), ok(LIST)]).await;
    let mut p = provider(&s);
    p.preset = Some("azure".into());
    p.add_key("test-key", None).unwrap();
    let out = Fetcher::new(&Local)
        .fetch(&p, &Metadata::default(), None, NOW)
        .await
        .unwrap();
    assert_eq!(out.live.models[0].id, "a");
    let r = s.finish().await;
    assert!(r[0].contains("/deployments?api-version=2022-12-01"));
    assert!(r[1].contains("/v1/models"));
    assert!(r.iter().all(|x| x.contains("api-key: test-key")
        && !x.contains("x-api-key:")
        && !x.contains("authorization:")));
}
#[tokio::test]
async fn codex_details_enrich_only_ids_from_the_plain_list() {
    let s=Server::new([ok(LIST),ok(r#"{"models":[{"slug":"a","shell_type":"shell","base_instructions":"sample","supported_reasoning_levels":["high"],"context_window":64000,"max_context_window":128000,"input_modalities":["image"]},{"id":"other"}]}"#)]).await;
    let mut p = provider(&s);
    p.endpoints.responses = p.endpoints.chat.clone();
    let ms = Fetcher::new(&Local)
        .fetch(&p, &Metadata::default(), None, NOW)
        .await
        .unwrap()
        .live
        .models;
    assert_eq!(ms.len(), 1);
    let a = &ms[0];
    assert!(a.codex.is_some() && a.images);
    assert_eq!((a.context, a.max_context), (64000, 128000));
    assert_eq!(a.efforts, ["high"]);
    let r = s.finish().await;
    assert!(r[1].contains("client_version="));
}
