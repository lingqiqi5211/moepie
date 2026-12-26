use jiff::Timestamp;
use moepie_core::{
    catalog::{FetchError, Fetcher, Metadata, Outbound, Preferences, Snapshot},
    providers::{
        Protocol, ProviderFile, ProviderSet, ProviderSettings, ProviderStore,
        vertex::{Vertex, gemini_path},
    },
};
use reqwest::{ClientBuilder, Request, Url};
use serde_json::{Value, json, value::to_raw_value};
struct Deny;
impl Outbound for Deny {
    fn client(&self, _: &Url, _: Option<&str>) -> Result<ClientBuilder, FetchError> {
        panic!("unexpected network discovery")
    }
}
fn draft(value: Value) -> ProviderSettings {
    let mut p = ProviderSettings::from_preset("google-vertex", None).unwrap();
    p.discovery
        .insert("vertex".into(), to_raw_value(&value).unwrap());
    p
}
fn config() -> Vertex {
    draft(json!({"project":"demo-42"}))
        .vertex()
        .unwrap()
        .unwrap()
}
fn body(r: &Request) -> Value {
    serde_json::from_slice(r.body().unwrap().as_bytes().unwrap()).unwrap()
}
#[test]
fn missing_and_null_optional_project_fields_agree() {
    let v =
        draft(json!({"project":"demo-42","credentials":null,"impersonate":null,"location":null}))
            .vertex()
            .unwrap()
            .unwrap();
    assert_eq!(v.location, "global");
    assert!(v.credentials.is_empty() && v.impersonate.is_empty());
}
#[test]
fn project_save_normalizes_and_copies_only_its_own_settings() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderFile::create(&dir.path().join("p.json")).unwrap();
    let mut p = draft(
        json!({"project":" EXAMPLE.INVALID:DEMO-42 ","impersonate":" Sample@EXAMPLE.INVALID ","credentials":" ~/Case.json "}),
    );
    p.endpoints.chat = Some("https://wrong.invalid".into());
    p.decide = p.endpoints.chat.clone();
    let set = store.insert(p).unwrap();
    let saved = &set.providers[0];
    let v = saved.vertex().unwrap().unwrap();
    assert!(saved.ready(Timestamp::UNIX_EPOCH));
    assert_eq!(
        v.base().unwrap(),
        "https://aiplatform.googleapis.com/v1/projects/example.invalid:demo-42/locations/global"
    );
    assert_eq!(v.impersonate, "sample@example.invalid");
    assert_eq!(v.credentials, "~/Case.json");
    assert!(saved.endpoints == Default::default() && saved.decide.is_none());
    let mut other = saved.clone();
    other.id = "other".into();
    other.preset = None;
    other.endpoints.chat = Some("https://other.invalid".into());
    assert!(
        !store.insert(other).unwrap().providers[1]
            .discovery
            .contains_key("vertex")
    );
    assert_eq!(saved.vertex().unwrap().unwrap().project, v.project);
}
#[test]
fn invalid_projects_keys_and_relative_credentials_never_persist() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProviderFile::create(&dir.path().join("p.json")).unwrap();
    assert!(
        store
            .insert(ProviderSettings::from_preset("google-vertex", None).unwrap())
            .is_err()
    );
    for obj in [
        json!({}),
        json!({"project":"bad_name"}),
        json!({"project":"a/../other"}),
        json!({"project":"demo-42","location":"us-/x"}),
        json!({"project":"demo-42","impersonate":"bad"}),
        json!({"project":"demo-42","credentials":"relative.json"}),
        json!({"project":"demo-42","credentials":"~other/file"}),
    ] {
        assert!(store.insert(draft(obj)).is_err());
    }
    let mut p = draft(json!({"project":"demo-42"}));
    p.add_key("sample", None).unwrap();
    assert!(!p.ready(Timestamp::UNIX_EPOCH));
    assert!(store.insert(p).is_err());
    assert!(store.reload().unwrap().providers.is_empty());
}
#[tokio::test]
async fn project_locations_have_static_lists_and_one_native_api_per_model() {
    for (loc, host, count) in [
        ("global", "aiplatform.googleapis.com", 20),
        ("us", "aiplatform.us.rep.googleapis.com", 6),
        ("eu", "aiplatform.eu.rep.googleapis.com", 6),
        ("us-central1", "us-central1-aiplatform.googleapis.com", 3),
    ] {
        let mut p = draft(json!({"project":"demo-42","location":loc.to_uppercase()}));
        p.discovery.insert(
            "modelsURL".into(),
            to_raw_value("https://other.invalid").unwrap(),
        );
        let v = p.vertex().unwrap().unwrap();
        assert_eq!(
            v.base().unwrap(),
            format!("https://{host}/v1/projects/demo-42/locations/{loc}")
        );
        let r = Fetcher::new(&Deny)
            .fetch(&p, &Metadata::default(), None, Timestamp::UNIX_EPOCH)
            .await
            .unwrap();
        assert_eq!(r.live.models.len(), count);
        let snap = Snapshot::build(
            &ProviderSet {
                version: 1,
                providers: vec![p],
            },
            &Preferences::default(),
            Metadata::default(),
            &Default::default(),
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
        assert_eq!(snap.models().len(), count);
        for e in snap.models() {
            let id = &e.model.id;
            let api = if id.starts_with("claude-") {
                Protocol::Messages
            } else if id.starts_with("gemini-") {
                Protocol::Gemini
            } else {
                Protocol::Chat
            };
            assert_eq!(e.model.apis, [api]);
            if loc != "global" {
                assert_eq!(api, Protocol::Gemini);
                assert_eq!(id.starts_with("gemini-2.5"), count == 3);
            }
        }
    }
}
#[test]
fn gemini_and_partner_paths_and_minimal_probes() {
    let v = config();
    assert_eq!(
        gemini_path("tuned/x ?#", true),
        "/publishers/google/models/tuned%2Fx%20%3F%23:streamGenerateContent?alt=sse"
    );
    assert!(
        v.default_probe()
            .unwrap()
            .url()
            .path()
            .contains("/publishers/google/models/gemini-")
    );
    let partner = v.probe("anthropic/claude-x").unwrap();
    assert!(
        partner
            .url()
            .path()
            .ends_with("/endpoints/openapi/chat/completions")
    );
    assert_eq!(
        partner.timeout().copied(),
        Some(std::time::Duration::from_secs(30))
    );
    assert_eq!(body(&partner)["model"], "anthropic/claude-x");
    for (model, think) in [
        ("gemini-4-x", json!({"thinkingLevel":"low"})),
        ("gemini-2.5-pro", json!({"thinkingBudget":128})),
        ("gemini-2.5-flash", json!({"thinkingBudget":0})),
        ("gemini-flash-latest", Value::Null),
    ] {
        let req = v.probe(model).unwrap();
        assert!(req.url().path().ends_with(&format!(
            "/publishers/google/models/{model}:generateContent"
        )));
        let cfg = &body(&req)["generationConfig"];
        assert_eq!(cfg["maxOutputTokens"], 16);
        assert_eq!(cfg["thinkingConfig"], think);
    }
}
#[test]
fn claude_count_keeps_model_and_messages_move_it_to_the_path() {
    let v = config();
    for (path, stream, tail) in [
        (
            "/v1/messages?beta=true",
            true,
            "claude-demo@20260101:streamRawPredict",
        ),
        ("/v1/messages", false, "claude-demo@20260101:rawPredict"),
        (
            "/v1/messages/count_tokens?beta=true",
            false,
            "count-tokens:rawPredict",
        ),
    ] {
        let b = json!({"model":"claude-demo@20260101","stream":stream,"messages":["<a> & b"]});
        let req = v
            .request(
                "claude-demo@20260101",
                path,
                false,
                b.to_string().into_bytes(),
            )
            .unwrap();
        assert!(
            req.url()
                .as_str()
                .ends_with(&format!("/publishers/anthropic/models/{tail}"))
        );
        let got = body(&req);
        assert_eq!(got.get("model").is_some(), path.contains("count_tokens"));
        assert_eq!(got["anthropic_version"], "vertex-2023-10-16");
        assert_eq!(got["messages"], b["messages"]);
    }
    let req=v.request("claude-x","",false,br#"{"model":"claude-x","anthropic_version":"other","opaque":123456789012345678901234567890}"#.to_vec()).unwrap();
    assert_eq!(
        req.body().unwrap().as_bytes().unwrap(),
        br#"{"anthropic_version":"other","opaque":123456789012345678901234567890}"#
    );
    assert!(v.request("claude-x", "", false, b"{}".to_vec()).is_err());
}
