use super::*;
use axum::{Json, Router, http::HeaderMap, routing::post};
use moepie_core::{access::NewKey, clock::SystemClock};
use moepie_server::{
    assembly::{Environment, GatewayServer},
    live::Runtime,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::{mpsc, oneshot},
    time::timeout,
};

const LIMIT: Duration = Duration::from_secs(20);
const MODEL: &str = "claude-sonnet-4-6";
const UA: &str = "claude-cli/2.1.341 (external, cli)";
const RELAY_KEY: &str = "synthetic-relay-key";

#[test]
fn probe_in_second_process() {
    if moepie_unit_tests::role().as_deref() != Some("claude-shape-probe") {
        return;
    }
    let root = std::env::current_dir().unwrap();
    let result = run(
        &root,
        &["provider", "test", "relay", "--as", "claude-code", MODEL],
    );
    if let Some(error) = std::env::var_os("MOEPIE_TEST_SHAPE_ERROR") {
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains(error.to_str().unwrap())
        );
    } else {
        assert!(result.unwrap().contains("✓ Messages"));
    }
}

async fn probe(s: &TestSandbox, error: Option<&str>) {
    let mut cmd = s.command(std::env::current_exe().unwrap());
    cmd = cmd
        .args([
            "claude_shapes::probe_in_second_process",
            "--exact",
            "--nocapture",
        ])
        .env("MOEPIE_TEST_ROLE", "claude-shape-probe");
    if let Some(error) = error {
        cmd = cmd.env("MOEPIE_TEST_SHAPE_ERROR", error);
    }
    let out = cmd.output(LIMIT).await.unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn check_probe(headers: HeaderMap, body: Value, ua: &str) {
    assert_eq!(headers["user-agent"], ua);
    assert_eq!(headers["x-app"], "cli");
    assert_eq!(headers["x-stainless-lang"], "js");
    assert_eq!(headers["x-stainless-package-version"], "0.72.0");
    assert_eq!(headers["x-api-key"], RELAY_KEY);
    assert_eq!(headers["anthropic-version"], "2023-06-01");
    for hidden in [
        "anthropic-beta",
        "x-claude-code-session-id",
        "x-stainless-os",
        "x-custom",
        "originator",
    ] {
        assert!(!headers.contains_key(hidden), "{hidden}");
    }
    if let Some(auth) = headers.get("authorization") {
        assert_eq!(auth, "Bearer synthetic-relay-key");
    }
    assert_eq!(body["model"], MODEL);
    assert_eq!(body["stream"], true);
    assert_eq!(body["messages"][0]["content"], "hi");
}

#[test]
fn only_keyed_messages_relays_can_simulate_claude_code() {
    use moepie_core::providers::probe::Probe;

    let mut provider = ProviderSettings::new("relay");
    provider.endpoints.anthropic = Some("http://127.0.0.1".into());
    assert!(!Probe::claude_relay(&provider, now()));
    provider.add_key(RELAY_KEY, None).unwrap();
    assert!(Probe::claude_relay(&provider, now()));
    for cloud in [
        "https://api.anthropic.com.",
        "https://platform.claude.com",
        "https://vertex.googleapis.com",
        "https://west.services.ai.azure.com",
        "https://bedrock-runtime.us-east-1.amazonaws.com",
        "https://opencode.ai",
        "https://api.kilo.ai",
        "https://api.cline.bot",
    ] {
        provider.endpoints.anthropic = Some(cloud.into());
        assert!(!Probe::claude_relay(&provider, now()), "{cloud}");
    }
    provider.endpoints.anthropic = Some("http://127.0.0.1".into());
    provider.account_only = true;
    assert!(!Probe::claude_relay(&provider, now()));
}

#[tokio::test]
async fn authorized_messages_supply_only_client_features_to_a_later_relay_probe() {
    let s = fixture();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let mut provider = ProviderSettings::new("relay");
    provider.endpoints.anthropic = Some(format!("http://{address}"));
    provider.models.push(MODEL.into());
    provider.add_key(RELAY_KEY, None).unwrap();
    providers(&s).insert(provider).unwrap();
    let (requests, mut observed) = mpsc::unbounded_channel();
    let relay = tokio::spawn(async move {
        let app = Router::new().route("/v1/messages", post(move |headers: HeaderMap, Json(body): Json<Value>| async move {
            let stream = body["stream"] == true;
            requests.send((headers, body)).unwrap();
            if stream {
                ([("content-type", "text/event-stream")], "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n".to_owned())
            } else {
                ([("content-type", "application/json")], json!({"id":"msg_synthetic","type":"message","role":"assistant","model":MODEL,"content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":1,"output_tokens":1}}).to_string())
            }
        }));
        axum::serve(listener, app).await.unwrap();
    });
    let seen = s.path("client-shapes.json");
    probe(&s, Some("no Claude Code request")).await;
    assert!(!seen.exists());
    assert!(observed.try_recv().is_err());

    // Prior versions wrote canonical HTTP keys and string arrays across processes.
    let legacy = json!({"codex":{"User-Agent":["codex/1.0"]},"claude-code":{
        "User-Agent":[UA],"X-App":["cli"],"X-Stainless-Lang":["js"],"X-Stainless-Package-Version":["0.72.0"],
        "Anthropic-Beta":["synthetic-beta"],"Authorization":["synthetic-old-auth"],"X-Api-Key":["synthetic-old-key"],
        "X-Claude-Code-Session-Id":["synthetic-session"],"X-Stainless-Os":["synthetic-environment"],"X-Custom":["synthetic-custom"]
    }});
    let legacy_bytes = serde_json::to_vec(&legacy).unwrap();
    fs::write(&seen, &legacy_bytes).unwrap();
    probe(&s, None).await;
    let (headers, body) = timeout(LIMIT, observed.recv()).await.unwrap().unwrap();
    check_probe(headers, body, UA);
    assert_eq!(fs::read(&seen).unwrap(), legacy_bytes);
    fs::write(
        &seen,
        serde_json::to_vec(&json!({"codex":legacy["codex"]})).unwrap(),
    )
    .unwrap();
    let before = fs::read(&seen).unwrap();

    let metadata = TcpListener::bind("127.0.0.1:0").await.unwrap();
    assert!(!matches!(
        metadata.local_addr().unwrap().port(),
        3425 | 3430
    ));
    let server = GatewayServer::open(
        Arc::new(Runtime::open(s.home(), Arc::new(SystemClock)).unwrap()),
        Environment {
            addr: "127.0.0.1:0".into(),
            metadata: Some(format!(
                "http://{}/disabled",
                metadata.local_addr().unwrap()
            )),
            wsl: Some(Arc::new(|| Ok(Default::default()))),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let address = server.control().address().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let caller = keys(&s).add("synthetic-client", NewKey::Generated).unwrap();
    let (stop, exit) = oneshot::channel();
    let serving = tokio::spawn(server.run(async {
        let _ = exit.await;
    }));
    let http = reqwest::Client::builder()
        .no_proxy()
        .timeout(LIMIT)
        .build()
        .unwrap();
    let capture = |ua| {
        http.post(format!("http://{address}/v1/messages"))
        .header("user-agent", ua)
        .header("x-app", "cli")
        .header("x-stainless-lang", "js")
        .header("x-stainless-package-version", "0.72.0")
        .header("x-stainless-os", "synthetic-environment")
        .header("x-custom", "synthetic-custom")
        .header("anthropic-beta", "synthetic-beta")
        .header("x-claude-code-session-id", "synthetic-session")
        .json(&json!({"model":format!("relay/{MODEL}"),"max_tokens":16,"messages":[{"role":"user","content":"synthetic-private-body"}]}))
    };
    let rejected = capture("claude-cli/2.1.342")
        .header("x-forwarded-for", "192.0.2.17")
        .send()
        .await
        .unwrap();
    assert_eq!(rejected.status(), 403);
    assert_eq!(fs::read(&seen).unwrap(), before);
    assert!(observed.try_recv().is_err());

    let changed = "claude-cli/2.1.343 (external, cli)";
    let accepted = capture(changed)
        .header("x-api-key", caller.secret())
        .send()
        .await
        .unwrap();
    assert!(
        accepted.status().is_success(),
        "{}",
        accepted.text().await.unwrap()
    );
    let _ = timeout(LIMIT, observed.recv()).await.unwrap().unwrap();
    let saved = fs::read(&seen).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&saved).unwrap(),
        json!({"codex":legacy["codex"],"claude-code":{
            "User-Agent":[changed],"X-App":["cli"],"X-Stainless-Lang":["js"],"X-Stainless-Package-Version":["0.72.0"]
        }})
    );
    probe(&s, None).await;
    let (headers, body) = timeout(LIMIT, observed.recv()).await.unwrap().unwrap();
    check_probe(headers, body, changed);
    assert_eq!(fs::read(&seen).unwrap(), saved);

    let oversized =
        serde_json::to_vec(&json!({"codex":{"User-Agent":["a".repeat(128 * 1024)]}})).unwrap();
    for unreadable in [
        b"{".as_slice(),
        br#"{"codex":{"User-Agent":"unknown encoding"}}"#,
        oversized.as_slice(),
    ] {
        fs::write(&seen, unreadable).unwrap();
        let accepted = capture("claude-cli/2.1.344")
            .header("x-api-key", caller.secret())
            .send()
            .await
            .unwrap();
        assert!(accepted.status().is_success());
        let _ = timeout(LIMIT, observed.recv()).await.unwrap().unwrap();
        assert_eq!(fs::read(&seen).unwrap(), unreadable);
        probe(&s, Some("Could not read saved Claude Code features")).await;
        assert!(observed.try_recv().is_err());
    }
    stop.send(()).unwrap();
    timeout(LIMIT, serving).await.unwrap().unwrap().unwrap();
    relay.abort();
    let _ = relay.await;
}
