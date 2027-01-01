use super::{
    NOW,
    server::{Local, Server, ok},
};
use moepie_core::{
    catalog::{FetchError, Fetcher, Metadata, Model, Outbound},
    providers::{ProviderSettings, ProviderTls},
};
use reqwest::{ClientBuilder, Request, Response, Url};
use serde_json::{Value, json, value::to_raw_value};
use std::pin::Pin;

const DIRTY: &str = " \u{2003}Mö\u{1b}del\rX\u{85}Y\u{7f}Z\n\t  Alpha\u{2003}  Beta ";
const NORMALIZED: &str = "MödelXYZ Alpha Beta";
const CONTROL_ONLY: &str = " \u{1b}\u{7}\r\n\t\u{85}\u{7f} ";
const BLANK: &str = " \u{2003} ";
const CLEAN: &str = " \u{2003}Plain  Ñame  ";
const TRIMMED: &str = "Plain  Ñame";

fn sample_rows(mut row: impl FnMut(&str, &str) -> Value) -> Vec<Value> {
    [
        ("z-good", DIRTY),
        ("bad\nid", "Bad"),
        ("bad\u{1b}id", "Bad"),
        ("a-empty", CONTROL_ONLY),
        ("bad\u{85}id", "Bad"),
        ("bad\tid", "Bad"),
        ("bad\rid", "Bad"),
        ("b-blank", BLANK),
        ("bad\u{7f}id", "Bad"),
        ("m-clean", CLEAN),
    ]
    .into_iter()
    .map(|(id, display)| row(id, display))
    .collect()
}

fn standard_rows(prefix: &str) -> Vec<Value> {
    sample_rows(|id, display| json!({"id": format!("{prefix}{id}"), "display_name": display}))
}

async fn fetch_rows(
    data: Value,
    configure: impl FnOnce(&mut ProviderSettings, &str),
) -> Vec<Model> {
    let server = Server::new([ok(&data.to_string())]).await;
    let mut provider = ProviderSettings::new("sample");
    configure(&mut provider, &server.base);
    provider.add_key("test-display-names", None).unwrap();
    let result = Fetcher::new(&Local)
        .fetch(&provider, &Metadata::default(), None, NOW)
        .await;
    server.finish().await;
    let result = result.unwrap();
    assert!(result.failures.is_empty(), "{:?}", result.failures);
    result.live.models
}

fn assert_names(models: &[Model], expected: &[(&str, &str, &str)]) {
    let actual = models
        .iter()
        .map(|m| (m.id.as_str(), m.name.as_str(), m.plain.as_str()))
        .collect::<Vec<_>>();
    assert_eq!(actual.as_slice(), expected);
}

fn assert_sample_names(models: &[Model], prefix: &str) {
    let empty = format!("{prefix}a-empty");
    let blank = format!("{prefix}b-blank");
    assert_names(
        models,
        &[
            (&format!("{prefix}z-good"), NORMALIZED, ""),
            (&empty, &empty, ""),
            (&blank, &blank, ""),
            (&format!("{prefix}m-clean"), TRIMMED, ""),
        ],
    );
}

#[tokio::test]
async fn live_standard_cleans_display_names_and_skips_control_ids() {
    let models = fetch_rows(json!({"data": standard_rows("")}), |p, base| {
        p.endpoints.chat = Some(format!("{base}/v1"));
    })
    .await;
    assert_sample_names(&models, "");
}

#[tokio::test]
async fn live_remote_cleans_label_and_plain_and_skips_control_ids() {
    let rows = sample_rows(|id, display| {
        let (label, display) = match id {
            "z-good" => (" Pe\u{1b}er\n\t Label ", display),
            "a-empty" => ("\u{1b}\u{7}", CLEAN),
            "b-blank" => ("  ", CONTROL_ONLY),
            "m-clean" => (" Qualified  Ñame ", display),
            _ => ("Bad label", display),
        };
        json!({"id": id, "display_name": display, "magpie_label": label})
    });
    let models = fetch_rows(json!({"data": rows}), |p, base| {
        p.preset = Some("remote-magpie".into());
        p.endpoints.chat = Some(format!("{base}/v1"));
    })
    .await;
    assert_names(
        &models,
        &[
            ("z-good", "Peer Label", NORMALIZED),
            ("a-empty", "a-empty", TRIMMED),
            ("b-blank", "b-blank", ""),
            ("m-clean", "Qualified  Ñame", TRIMMED),
        ],
    );
}

#[tokio::test]
async fn live_gemini_cleans_display_names_and_skips_control_ids() {
    let rows =
        sample_rows(|id, display| json!({"name": format!("models/{id}"), "displayName": display}));
    let models = fetch_rows(json!({"models": rows}), |p, base| {
        p.endpoints.gemini = Some(format!("{base}/v1beta"));
    })
    .await;
    assert_sample_names(&models, "");
}

#[tokio::test]
async fn live_azure_cleans_display_names_and_skips_control_ids() {
    let models = fetch_rows(json!({"data": standard_rows("")}), |p, base| {
        p.preset = Some("azure".into());
        p.endpoints.chat = Some(format!("{base}/v1"));
    })
    .await;
    assert_sample_names(&models, "");
}

#[tokio::test]
async fn live_kilo_cleans_display_names_and_skips_control_ids() {
    let rows = sample_rows(|id, display| json!({"id": id, "name": display, "isFree": true}));
    let models = fetch_rows(json!({"data": rows}), |p, base| {
        p.preset = Some("kilo".into());
        p.endpoints.chat = Some(format!("{base}/api/openrouter"));
    })
    .await;
    assert_sample_names(&models, "");
}

#[tokio::test]
async fn live_cline_cleans_display_names_and_skips_control_ids() {
    let rows = sample_rows(|id, display| {
        let prefix = match id {
            "bad\u{7f}id" | "m-clean" => "cline-free/",
            _ => "cline-pass/",
        };
        json!({"id": format!("{prefix}{id}"), "name": display})
    });
    let (pass, free): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|row| row["id"].as_str().unwrap().starts_with("cline-pass/"));
    let models = fetch_rows(json!({"clinePass": pass, "free": free}), |p, base| {
        p.preset = Some("clinepass".into());
        p.endpoints.chat = Some(format!("{base}/api/v1"));
    })
    .await;
    assert_names(
        &models,
        &[
            ("cline-pass/z-good", NORMALIZED, ""),
            ("cline-pass/a-empty", "cline-pass/a-empty", ""),
            ("cline-pass/b-blank", "cline-pass/b-blank", ""),
            ("cline-free/m-clean", TRIMMED, ""),
        ],
    );
}

#[tokio::test]
async fn live_jev_cleans_display_names_and_skips_control_ids() {
    let models = fetch_rows(json!({"data": standard_rows("jev-")}), |p, base| {
        p.decide = Some(format!("{base}/v1"));
    })
    .await;
    assert_sample_names(&models, "jev-");
}

#[tokio::test]
async fn live_decisions_cleans_display_names_and_skips_control_ids() {
    let models = fetch_rows(json!({"data": standard_rows("")}), |p, base| {
        p.decide = Some(format!("{base}/v1"));
        let at = format!("{base}/v1/models?output_modalities=decisions");
        p.discovery
            .insert("modelsURL".into(), to_raw_value(&at).unwrap());
    })
    .await;
    assert_sample_names(&models, "");
}

#[tokio::test]
async fn live_named_decision_list_checks_the_effective_id() {
    let models = fetch_rows(
        json!({"models": [
            {"name": "z-model"},
            {"id": "unused-valid-id", "name": "bad\nid"},
            {"name": "a-model"},
        ]}),
        |p, base| p.decide = Some(format!("{base}/v1")),
    )
    .await;
    assert_names(
        &models,
        &[("z-model", "z-model", ""), ("a-model", "a-model", "")],
    );
}

struct PublicLoopback(Url);

impl Outbound for PublicLoopback {
    fn client(&self, _: &Url, _: Option<&str>) -> Result<ClientBuilder, FetchError> {
        Err(FetchError::Denied)
    }

    fn execute_for<'a>(
        &'a self,
        mut request: Request,
        _: Option<&'a str>,
        _: ProviderTls<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<Response, FetchError>> + Send + 'a>> {
        Box::pin(async move {
            // Replace each recognized origin before handing the request to a client.
            let path = match request.url().as_str() {
                "http://aihubmix.com/v1/models" => "/chat/models",
                "https://aihubmix.com/api/v1/models" => "/public/models",
                _ => return Err(FetchError::Denied),
            };
            *request.url_mut() = self.0.join(path).unwrap();
            Local
                .execute_for(request, None, ProviderTls::default())
                .await
        })
    }
}

#[tokio::test]
async fn live_public_cleans_display_names_and_skips_control_ids() {
    let rows = sample_rows(|id, display| {
        json!({
            "model_id": format!("image-{id}"),
            "model_name": display,
            "types": "image_generation",
        })
    });
    let server = Server::new([
        ok(r#"{"data":[{"id":"chat"}]}"#),
        ok(&json!({"data": rows}).to_string()),
    ])
    .await;
    let outbound = PublicLoopback(server.base.parse().unwrap());
    let mut provider = ProviderSettings::new("sample");
    provider.endpoints.chat = Some("http://aihubmix.com/v1".into());
    let result = Fetcher::new(&outbound)
        .fetch(&provider, &Metadata::default(), None, NOW)
        .await;
    let requests = server.finish().await;
    assert!(requests[0].starts_with("get /chat/models "));
    assert!(requests[1].starts_with("get /public/models "));
    assert_names(
        &result.unwrap().live.models,
        &[
            ("chat", "chat", ""),
            ("image-z-good", NORMALIZED, ""),
            ("image-a-empty", "image-a-empty", ""),
            ("image-b-blank", "image-b-blank", ""),
            ("image-m-clean", TRIMMED, ""),
        ],
    );
}
