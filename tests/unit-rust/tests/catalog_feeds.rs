#[path = "catalog/display_names.rs"]
mod display_names;
#[path = "catalog/server.rs"]
mod server;
use jiff::Timestamp;
use moepie_core::{
    catalog::{FetchError, Fetcher, Live, Metadata, Outbound, Preferences, Snapshot},
    providers::{ProviderSet, ProviderSettings},
};
use reqwest::{ClientBuilder, Url};
use server::{Local, Server, ok, reply};
use std::{collections::HashMap, net::SocketAddr};

const NOW: Timestamp = Timestamp::UNIX_EPOCH;
fn view(p: &ProviderSettings, live: Live) -> Snapshot {
    Snapshot::build(
        &ProviderSet {
            version: 1,
            providers: vec![p.clone()],
        },
        &Preferences::default(),
        Metadata::default(),
        &HashMap::from([(p.id.clone(), live)]),
        NOW,
    )
    .unwrap()
}
struct Router(SocketAddr);
impl Outbound for Router {
    fn client(&self, url: &Url, _: Option<&str>) -> Result<ClientBuilder, FetchError> {
        if url.host_str() != Some("openrouter.ai")
            || url.port() != Some(self.0.port())
            || !self.0.ip().is_loopback()
        {
            return Err(FetchError::Denied);
        }
        Ok(ClientBuilder::new()
            .no_proxy()
            .resolve("openrouter.ai", self.0))
    }
}
#[tokio::test]
async fn router_decisions_do_not_consume_chat_slots_or_disappear_on_refusal() {
    let chat = r#"{"data":[{"id":"typesafe/jev-router"},{"id":"other:free"}]}"#;
    let decisions = r#"{"data":[{"id":"liquid/d1","context_length":65536,"architecture":{"input_modalities":["text"]}},{"id":"vision","context_window":262144,"architecture":{"input_modalities":["image/png"]}}]}"#;
    let s = Server::new([ok(chat), ok(decisions), ok(chat), reply(401, "no")]).await;
    let addr = s
        .base
        .trim_start_matches("http://")
        .parse::<SocketAddr>()
        .unwrap();
    let http = Router(addr);
    let base = format!("http://openrouter.ai:{}/api/v1", addr.port());
    let mut p = ProviderSettings::new("router");
    p.endpoints.chat = Some(base.clone());
    p.decide = Some(base);
    p.add_key("test-router", None).unwrap();
    let f = Fetcher::new(&http);
    let db = Metadata::default();
    let mut schedule = moepie_core::catalog::Schedule::default();
    assert!(schedule.initial_due(&p, None, p.ready(NOW), NOW));
    assert!(!schedule.initial_due(&p, None, true, Timestamp::from_second(59).unwrap()));
    assert!(schedule.initial_due(&p, None, true, Timestamp::from_second(60).unwrap()));
    assert!(Live::default().needs_decision_facts(&p));
    let old = f.fetch(&p, &db, None, NOW).await.unwrap().live;
    assert!(!old.needs_decision_facts(&p));
    assert!(!schedule.initial_due(&p, Some(&old), true, Timestamp::from_second(120).unwrap()));
    let fresh = f.fetch(&p, &db, Some(&old), NOW).await.unwrap();
    assert_eq!(fresh.failures, [FetchError::Status(401)]);
    let snap = view(&p, fresh.live);
    let l = snap.listing("router").unwrap();
    assert_eq!(
        (l.available.len(), l.exposed.len(), l.decisions.len()),
        (2, 2, 2)
    );
    assert!(snap.lookup("router/typesafe/jev-router").is_some());
    assert!(snap.lookup("router/liquid/d1").is_none());
    assert_eq!(l.decision("liquid/d1:fast").unwrap().model.context, 65536);
    assert_eq!(
        l.decision("liquid/d1").unwrap().model.image_input,
        Some(false)
    );
    assert!(l.decision("vision").unwrap().images);
    assert!(l.decision("other:free").is_none() && l.decision("vision:").is_none());
    assert!(s.finish().await[1].starts_with("get /api/v1/models?output_modalities=decisions "));
}
#[tokio::test]
async fn decision_only_keeps_jev_segments_and_named_lists() {
    let s = Server::new([
        ok(r#"{"data":[{"id":"x/jev-preview"},{"id":"jevil"},{"id":"chat"}]}"#),
        ok(r#"{"models":[{"name":"custom","context_window":6000}]}"#),
    ])
    .await;
    let mut p = ProviderSettings::new("class");
    p.decide = Some(s.base.clone());
    p.add_key("test-decision", None).unwrap();
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    let one = view(&p, f.fetch(&p, &db, None, NOW).await.unwrap().live);
    let l = one.listing("class").unwrap();
    assert!(one.models().is_empty());
    assert_eq!(l.decisions.len(), 1);
    assert_eq!(l.decision("x/jev-preview").unwrap().model.context, 32000);
    assert!(l.decision("x/jev-preview:free").is_none());
    let two = view(&p, f.fetch(&p, &db, None, NOW).await.unwrap().live);
    assert_eq!(
        two.listing("class")
            .unwrap()
            .decision("custom")
            .unwrap()
            .model
            .context,
        6000
    );
    assert!(
        s.finish()
            .await
            .iter()
            .all(|q| q.contains("authorization: bearer test-decision"))
    );
}
#[tokio::test]
async fn kilo_pages_and_cline_feed_do_not_send_private_credentials() {
    let s=Server::new([
        ok(r#"{"data":[{"id":"paid"},{"id":"free:free","supported_parameters":["max_tokens"]}],"has_more":true,"last_id":"next"}"#),
        ok(r#"{"data":[{"id":"lab/demo","isFree":true,"supported_parameters":["tools","reasoning"],"top_provider":{"max_completion_tokens":65536},"architecture":{"input_modalities":["image"]}}]}"#),
        ok(r#"{"clinePass":[{"id":"cline-pass/one"}],"free":[{"id":"stealth/demo"}],"recommended":[{"id":"other"}]}"#)
    ]).await;
    let mut p = ProviderSettings::from_preset("kilo", None).unwrap();
    p.endpoints.chat = Some(format!("{}/api/openrouter", s.base));
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    let ms = f.fetch(&p, &db, None, NOW).await.unwrap().live.models;
    assert_eq!(ms.len(), 1);
    assert!(ms[0].free && ms[0].reasoning && ms[0].images);
    assert_eq!(ms[0].output, 65536);
    let mut p = ProviderSettings::from_preset("clinepass", None).unwrap();
    p.endpoints.chat = Some(format!("{}/api/v1", s.base));
    p.add_key("test-private", None).unwrap();
    let rows = f.fetch(&p, &db, None, NOW).await.unwrap().live.models;
    assert_eq!(
        rows.iter().map(|m| (&*m.id, m.free)).collect::<Vec<_>>(),
        [("cline-pass/one", false), ("stealth/demo", true)]
    );
    let requests = s.finish().await;
    assert!(
        requests
            .iter()
            .all(|q| !q.contains("authorization:") && !q.contains("test-private"))
    );
    assert!(requests[0].contains("x-kilocode-editorname: kilo cli"));
    assert!(requests[1].contains("after_id=next&limit=1000"));
    assert!(
        requests[2].contains("/ai/cline/recommended-models ")
            && requests[2].contains("x-client-type: cline-desktop")
    );
}
#[tokio::test]
async fn mixed_plans_ask_only_metered_keys_and_keep_shared_models() {
    let s = Server::new([ok(r#"{"data":[{"id":"api-only"},{"id":"kimi-k3"}]}"#)]).await;
    let mut p = ProviderSettings::from_preset("volcengine", None).unwrap();
    p.endpoints.chat = Some(format!("{}/api/coding/v3", s.base));
    p.endpoints.responses = p.endpoints.chat.clone();
    p.endpoints.anthropic = Some(format!("{}/api/coding", s.base));
    p.add_key("test-coding", None).unwrap();
    let key = p.add_key("test-metered", None).unwrap();
    p.set_key_plan(&key, Some("api")).unwrap();
    let f = Fetcher::new(&Local);
    let out = f.fetch(&p, &Metadata::default(), None, NOW).await.unwrap();
    assert_eq!(out.live.asked, [key]);
    let snap = view(&p, out.live);
    let l = snap.listing(&p.id).unwrap();
    let api = snap.lookup("volcengine/api-only").unwrap();
    let static_ids = &l.plan_models[&p.keys[0].id];
    assert!(static_ids.iter().any(|id| id == "kimi-k3"));
    assert!(!static_ids.iter().any(|id| id == "api-only"));
    assert!(!l.plan_models.contains_key(&p.keys[1].id));
    assert_eq!(
        l.plan_keys,
        [vec![p.keys[0].id.clone()], vec![p.keys[1].id.clone()]]
    );
    assert!(!l.serves(&p.keys[0], api) && l.serves(&p.keys[1], api));
    assert!(
        p.keys
            .iter()
            .all(|k| l.serves(k, snap.lookup("volcengine/kimi-k3").unwrap()))
    );
    assert!(!snap.lookup("volcengine/deepseek-v4-pro").unwrap().images);
    assert!(
        snap.lookup("volcengine/deepseek-v4.1-flash")
            .unwrap()
            .images
    );
    let requests = s.finish().await;
    assert!(
        requests[0].starts_with("get /api/v3/models ")
            && requests[0].contains("authorization: bearer test-metered")
    );
}
#[tokio::test]
async fn captured_chat_feeds_preserve_case_order_and_output_limits() {
    let s = Server::new([
        ok(include_str!("../../fixtures/catalog/aiand-models.json")),
        ok(r#"{"data":[{"id":"deepseek-ai/deepseek-v4-pro"},{"id":"ZhipuAI/GLM-5.2"}]}"#),
        ok(r#"{"data":[{"id":"hy3"},{"id":"deepseek-v4-pro"}]}"#),
    ])
    .await;
    let f = Fetcher::new(&Local);
    let mut p = ProviderSettings::new("chat");
    p.endpoints.chat = Some(format!("{}/v1", s.base));
    p.add_key("test-fixture", None).unwrap();
    let db = Metadata::default();
    let rows = f.fetch(&p, &db, None, NOW).await.unwrap().live.models;
    assert_eq!(rows.len(), 12);
    for id in [
        "moonshotai/kimi-k3.1-pro",
        "zai-org/glm-5.3",
        "openai/gpt-oss-120b",
        "google/gemma-4-31b-it",
    ] {
        assert!(rows.iter().any(|m| m.id == id));
    }
    assert_eq!(
        rows.iter()
            .find(|m| m.id == "deepseek-ai/deepseek-v4.1-flash-1017")
            .unwrap()
            .output,
        384000
    );
    for ids in [
        ["deepseek-ai/deepseek-v4-pro", "ZhipuAI/GLM-5.2"],
        ["hy3", "deepseek-v4-pro"],
    ] {
        let ms = f.fetch(&p, &db, None, NOW).await.unwrap().live.models;
        assert_eq!(ms.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ids);
    }
    assert!(
        s.finish()
            .await
            .iter()
            .all(|r| r.starts_with("get /v1/models ")
                && r.contains("authorization: bearer test-fixture"))
    );
}
#[tokio::test]
async fn off_keys_stay_out_and_only_shared_capabilities_survive() {
    let both = r#"{"data":[{"id":"vision","modalities":{"input":["image"]}},{"id":"unknown","modalities":{"input":["image"]}}]}"#;
    let s = Server::new([
        ok(both),
        ok(both),
        ok(r#"{"data":[{"id":"vision","modalities":{"input":["text"]}},{"id":"unknown"}]}"#),
        ok(both),
        reply(401, "denied"),
    ])
    .await;
    let mut p = ProviderSettings::new("keys");
    p.endpoints.chat = Some(format!("{}/v1", s.base));
    p.add_key("test-on", None).unwrap();
    p.add_key("test-off", None).unwrap();
    p.keys[1].enabled = false;
    let db = Metadata::default();
    let f = Fetcher::new(&Local);
    let first = f.fetch(&p, &db, None, NOW).await.unwrap();
    assert_eq!(first.live.asked, [p.keys[0].id.clone()]);
    assert_eq!(first.live.models[0].image_input, Some(true));
    p.keys[1].enabled = true;
    let both = f.fetch(&p, &db, None, NOW).await.unwrap();
    let retry = f.fetch(&p, &db, Some(&both.live), NOW).await.unwrap();
    for live in [&both.live, &retry.live] {
        assert_eq!(live.models[0].image_input, Some(false));
        assert_eq!(live.models[1].image_input, None);
        assert!(!live.models[0].images);
    }
    assert_eq!(
        s.finish()
            .await
            .iter()
            .filter(|r| r.contains("bearer test-off"))
            .count(),
        2
    );
}
