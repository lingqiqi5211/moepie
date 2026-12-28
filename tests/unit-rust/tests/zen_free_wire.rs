//! End-to-end loopback tests for OpenCode Zen free-model gateway wiring.
//! Every test uses ephemeral loopback ports only and never contacts any live service.
use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use flate2::read::GzDecoder;
use futures_util::future::BoxFuture;
use jiff::{Timestamp, tz::TimeZone};
use moepie_core::{
    access::{Edit, FILE_NAME, KeyStore, NewKey},
    catalog::{self, Live, Metadata, Model, Preferences, tariff::PriceBook},
    clock::Clock,
    gateway_settings::GatewaySettings,
    outage::{By, Reason, Scope, Target, Vendor},
    providers::{ProviderSet, ProviderSettings},
    routes::groups,
};
use moepie_gateway::{
    Gateway, Services,
    live::{Frame, Generation, Network, NetworkError},
};
use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol::{self, Chat, Gemini, Messages, Responses},
    quirks::{
        Rules,
        zen_free::{CORE_TOOLS, Date, Environment, RequestContext, is_real_session, wire_name},
    },
    request,
    sse::{self, Format},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    future::IntoFuture,
    io::Read,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};

#[path = "support/keyed.rs"]
mod keyed;

#[derive(Clone)]
struct FixedClock(Arc<Mutex<Timestamp>>);

impl FixedClock {
    fn new(ts: Timestamp) -> Self {
        Self(Arc::new(Mutex::new(ts)))
    }
    fn advance(&self, d: Duration) {
        let mut g = self.0.lock().unwrap();
        *g = g.checked_add(d).unwrap();
    }
}

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap()
    }
}

#[derive(Clone, Debug)]
struct Captured {
    path: String,
    host: String,
    headers: HeaderMap,
    gzipped: bool,
    raw_body: Vec<u8>,
}

impl Captured {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.raw_body).expect("captured JSON body")
    }
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

/// Routes every outbound request (including `https://opencode.ai/...`) to a local
/// loopback fake upstream server while recording the exact outbound bytes and headers.
struct LoopbackNetwork {
    upstream_addr: SocketAddr,
    client: reqwest::Client,
    captured: Arc<Mutex<Vec<Captured>>>,
}

impl Network for LoopbackNetwork {
    fn send_until<'a>(
        &'a self,
        mut request: reqwest::Request,
        _proxy: Option<&'a str>,
        deadline: tokio::time::Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>> {
        let upstream_addr = self.upstream_addr;
        let client = self.client.clone();
        let captured = self.captured.clone();
        Box::pin(async move {
            let orig_url = request.url().clone();
            let orig_headers = request.headers().clone();
            let body_bytes = request
                .body()
                .and_then(reqwest::Body::as_bytes)
                .map(|b| b.to_vec())
                .unwrap_or_default();
            let gzipped = orig_headers
                .get("content-encoding")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.eq_ignore_ascii_case("gzip"));
            let raw_body = if gzipped {
                let mut dec = GzDecoder::new(body_bytes.as_slice());
                let mut out = Vec::new();
                dec.read_to_end(&mut out).expect("valid gzip payload");
                out
            } else {
                body_bytes.clone()
            };
            captured.lock().unwrap().push(Captured {
                path: orig_url.path().to_owned(),
                host: orig_url.host_str().unwrap_or_default().to_owned(),
                headers: orig_headers,
                gzipped,
                raw_body,
            });
            // Rewrite only transport destination to local loopback fake upstream.
            let url = request.url_mut();
            url.set_scheme("http").unwrap();
            url.set_host(Some(&upstream_addr.ip().to_string())).unwrap();
            url.set_port(Some(upstream_addr.port())).unwrap();
            request.headers_mut().remove("content-encoding");
            *request.body_mut() = Some(body_bytes.into());
            match tokio::time::timeout_at(deadline, client.execute(request)).await {
                Ok(Ok(r)) => Ok(r),
                Ok(Err(e)) if !e.is_timeout() => Err(NetworkError::Unreachable),
                _ => Err(NetworkError::Timeout),
            }
        })
    }

    fn retire(&self, _url: &reqwest::Url, _proxy: Option<&str>) {}
}

type Handler = Arc<dyn Fn(&Uri, &HeaderMap, &[u8]) -> Response + Send + Sync>;

async fn bind_loopback(app: Router) -> (SocketAddr, JoinHandle<std::io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    let task = tokio::spawn(
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .into_future(),
    );
    (addr, task)
}

struct Rig {
    url: String,
    client: reqwest::Client,
    gateway: Gateway,
    clock: FixedClock,
    captured: Arc<Mutex<Vec<Captured>>>,
    tasks: Vec<JoinHandle<std::io::Result<()>>>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

struct RigConfig {
    providers: Vec<ProviderSettings>,
    metadata_json: Vec<u8>,
    live: HashMap<String, Live>,
    groups_json: Value,
    settings: GatewaySettings,
    now: Timestamp,
}

impl Default for RigConfig {
    fn default() -> Self {
        let mut zen = ProviderSettings::new("zen");
        zen.name = "OpenCode Zen".into();
        zen.preset = Some("opencode".into());
        zen.endpoints.chat = Some("https://opencode.ai/zen/v1".into());
        zen.endpoints.responses = Some("https://opencode.ai/zen/v1".into());
        zen.endpoints.anthropic = Some("https://opencode.ai/zen".into());
        zen.endpoints.gemini = Some("https://opencode.ai/zen/v1beta".into());
        zen.models = vec![
            "mimo-v2.6-flash-free".into(),
            "deepseek-v4.1-flash-free".into(),
            "kimi-k2.6".into(),
            "alpha-zero".into(),
            "alpha-paid".into(),
        ];
        zen.add_key("sk-zen-test", None).unwrap();

        let mut go = ProviderSettings::new("go");
        go.name = "OpenCode Go".into();
        go.preset = Some("opencode-go".into());
        go.endpoints.chat = Some("https://opencode.ai/zen/go/v1".into());
        go.endpoints.responses = Some("https://opencode.ai/zen/go/v1".into());
        go.endpoints.anthropic = Some("https://opencode.ai/zen/go".into());
        go.models = vec!["mimo-v2.6-flash-free".into(), "glm-5.3".into()];
        go.add_key("sk-go-test", None).unwrap();

        let mut relay = ProviderSettings::new("relay");
        relay.name = "Other Relay".into();
        relay.endpoints.chat = Some("https://relay.example/v1".into());
        relay.endpoints.responses = Some("https://relay.example/v1".into());
        relay.endpoints.anthropic = Some("https://relay.example".into());
        relay.models = vec!["gpt-x".into(), "mimo-v2.6-flash-free".into()];
        relay.add_key("sk-relay-test", None).unwrap();

        let metadata_json = serde_json::to_vec(&json!({
            "opencode": {
                "models": {
                    "mimo-v2.6-flash-free": {
                        "name": "MiMo V2.6 Flash Free",
                        "limit": {"context": 128000, "output": 32000},
                        "cost": {"input": 0, "output": 0}
                    },
                    "deepseek-v4.1-flash-free": {
                        "name": "DeepSeek V4.1 Flash Free",
                        "limit": {"context": 128000, "output": 64000},
                        "cost": {"input": 0, "output": 0}
                    },
                    "kimi-k2.6": {
                        "name": "Kimi K2.6",
                        "limit": {"context": 128000, "output": 32000},
                        "cost": {"input": 0.6, "output": 2.4}
                    },
                    "alpha-zero": {
                        "name": "Alpha Zero",
                        "limit": {"context": 128000, "output": 64000},
                        "cost": {"input": 0, "output": 0}
                    },
                    "alpha-paid": {
                        "name": "Alpha Paid",
                        "limit": {"context": 128000, "output": 64000},
                        "cost": {"input": 1.0, "output": 2.0}
                    }
                }
            }
        }))
        .unwrap();

        Self {
            providers: vec![zen, go, relay],
            metadata_json,
            live: HashMap::new(),
            groups_json: json!({
                "groups": [
                    {"id": "free-then-paid", "routing": "order", "members": ["zen/mimo-v2.6-flash-free", "zen/kimi-k2.6", "relay/gpt-x"]},
                    {"id": "paid-then-free", "routing": "order", "members": ["zen/kimi-k2.6", "zen/mimo-v2.6-flash-free"]}
                ]
            }),
            settings: GatewaySettings {
                zen_free: Some(true),
                ..Default::default()
            },
            now: "2026-12-02T12:00:00Z".parse().unwrap(),
        }
    }
}

impl Rig {
    async fn start(cfg: RigConfig, handler: Handler) -> Self {
        let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap, body: Bytes| {
            let handler = handler.clone();
            async move { handler(&uri, &headers, &body) }
        });
        let (upstream_addr, upstream_task) = bind_loopback(app).await;
        let captured = Arc::new(Mutex::new(Vec::new()));
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        let network = Arc::new(LoopbackNetwork {
            upstream_addr,
            client: client.clone(),
            captured: captured.clone(),
        });

        let providers = Arc::new(ProviderSet {
            version: ProviderSet::VERSION,
            providers: cfg.providers,
        });
        let settings = Arc::new(cfg.settings);
        let prefs = Preferences::default();
        let metadata = Metadata::parse(&cfg.metadata_json, None).unwrap();
        let (catalog, metadata) =
            catalog::Snapshot::build_shared(&providers, &prefs, metadata, &cfg.live, cfg.now)
                .unwrap();
        let catalog = Arc::new(catalog);
        let prices = Arc::new(PriceBook::new(
            metadata.clone(),
            &providers,
            &prefs,
            &catalog,
            TimeZone::system(),
        ));
        let group_cfg: groups::Config = serde_json::from_value(cfg.groups_json).unwrap();
        let groups = Arc::new(groups::Snapshot::build(
            groups::Inputs {
                providers: providers.clone(),
                catalog: catalog.clone(),
                metadata,
                preferences: Arc::new(prefs),
                now: cfg.now,
                defaults: settings.group_defaults(),
            },
            group_cfg,
        ));
        let frame = Arc::new(Frame::new(
            Arc::new(Generation {
                serial: 1,
                local_inputs: providers.clone(),
                providers,
                catalog,
                groups,
                prices,
                settings,
            }),
            Some(network),
        ));
        let clock = FixedClock::new(cfg.now);
        let services = Services::memory(Arc::new(clock.clone()));
        let fixed = frame.clone();
        let gateway = Gateway::listen(
            move || fixed.clone(),
            moepie_gateway::Sockets::default(),
            client.clone(),
            services,
        );
        let (gw_addr, gw_task) = bind_loopback(moepie_gateway::routes(gateway.clone())).await;
        Self {
            url: format!("http://{gw_addr}"),
            client,
            gateway,
            clock,
            captured,
            tasks: vec![upstream_task, gw_task],
        }
    }

    fn take_captured(&self) -> Vec<Captured> {
        std::mem::take(&mut *self.captured.lock().unwrap())
    }
}

fn chat_sse_tool_reply(custom_wire: &str) -> Response {
    let f1 = json!({
        "id": "chatcmpl-zen",
        "object": "chat.completion.chunk",
        "model": "mimo-v2.6-flash-free",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [
                    {"index": 0, "id": "c_read", "type": "function", "function": {"name": "read", "arguments": r#"{"path":"a.rs"}"#}},
                    {"index": 1, "id": "c_shell", "type": "function", "function": {"name": "shell", "arguments": r#"{"command":"echo hi","timeout":5000,"#}}
                ]
            },
            "finish_reason": null
        }]
    });
    let f2 = json!({
        "id": "chatcmpl-zen",
        "object": "chat.completion.chunk",
        "model": "mimo-v2.6-flash-free",
        "choices": [{
            "index": 0,
            "delta": {
                "tool_calls": [
                    {"index": 1, "function": {"arguments": r#""background":true}"#}},
                    {"index": 2, "id": "c_custom", "type": "function", "function": {"name": custom_wire, "arguments": r#"{"q":"ok"}"#}},
                    {"index": 3, "id": "c_stub", "type": "function", "function": {"name": "skill", "arguments": r#"{"id":"x"}"#}}
                ]
            },
            "finish_reason": null
        }]
    });
    let f3 = json!({
        "id": "chatcmpl-zen",
        "object": "chat.completion.chunk",
        "model": "mimo-v2.6-flash-free",
        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
    });
    let body = format!("data: {f1}\n\ndata: {f2}\n\ndata: {f3}\n\ndata: [DONE]\n\n");
    (
        StatusCode::OK,
        [("content-type", "text/event-stream")],
        body,
    )
        .into_response()
}

fn chat_sse_stub_only_reply() -> Response {
    let f1 = json!({
        "id": "chatcmpl-stub",
        "object": "chat.completion.chunk",
        "model": "mimo-v2.6-flash-free",
        "choices": [{
            "index": 0,
            "delta": {
                "role": "assistant",
                "tool_calls": [
                    {"index": 0, "id": "c_stub", "type": "function", "function": {"name": "skill", "arguments": r#"{"id":"x"}"#}}
                ]
            },
            "finish_reason": null
        }]
    });
    let f2 = json!({
        "id": "chatcmpl-stub",
        "object": "chat.completion.chunk",
        "model": "mimo-v2.6-flash-free",
        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
    });
    let body = format!("data: {f1}\n\ndata: {f2}\n\ndata: [DONE]\n\n");
    (
        StatusCode::OK,
        [("content-type", "text/event-stream")],
        body,
    )
        .into_response()
}

fn messages_sse_tool_reply(custom_wire: &str) -> Response {
    let events = [
        (
            "message_start",
            json!({"type":"message_start","message":{"id":"msg_z","type":"message","role":"assistant","content":[],"model":"mimo-v2.6-flash-free","usage":{"input_tokens":10,"output_tokens":1}}}),
        ),
        (
            "content_block_start",
            json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"tu_1","name":"shell","input":{}}}),
        ),
        (
            "content_block_delta",
            json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":r#"{"command":"pwd","background":true}"#}}),
        ),
        (
            "content_block_stop",
            json!({"type":"content_block_stop","index":0}),
        ),
        (
            "content_block_start",
            json!({"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"tu_2","name":custom_wire,"input":{}}}),
        ),
        (
            "content_block_delta",
            json!({"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":r#"{"q":"ok"}"#}}),
        ),
        (
            "content_block_stop",
            json!({"type":"content_block_stop","index":1}),
        ),
        (
            "content_block_start",
            json!({"type":"content_block_start","index":2,"content_block":{"type":"tool_use","id":"tu_3","name":"skill","input":{}}}),
        ),
        (
            "content_block_delta",
            json!({"type":"content_block_delta","index":2,"delta":{"type":"input_json_delta","partial_json":r#"{"id":"x"}"#}}),
        ),
        (
            "content_block_stop",
            json!({"type":"content_block_stop","index":2}),
        ),
        (
            "message_delta",
            json!({"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":5}}),
        ),
        ("message_stop", json!({"type":"message_stop"})),
    ];
    let body: String = events
        .into_iter()
        .map(|(k, v)| format!("event: {k}\ndata: {v}\n\n"))
        .collect();
    (
        StatusCode::OK,
        [("content-type", "text/event-stream")],
        body,
    )
        .into_response()
}

fn responses_sse_tool_reply(custom_wire: &str) -> Response {
    let events = [
        (
            "response.created",
            json!({"type":"response.created","response":{"id":"resp_z","status":"in_progress","output":[]}}),
        ),
        (
            "response.output_item.added",
            json!({"type":"response.output_item.added","output_index":0,"item":{"id":"fc_1","type":"function_call","call_id":"call_sh","name":"shell","arguments":""}}),
        ),
        (
            "response.function_call_arguments.delta",
            json!({"type":"response.function_call_arguments.delta","item_id":"fc_1","output_index":0,"delta":r#"{"command":"ls","timeout":900}"#}),
        ),
        (
            "response.output_item.done",
            json!({"type":"response.output_item.done","output_index":0,"item":{"id":"fc_1","type":"function_call","call_id":"call_sh","name":"shell","arguments":r#"{"command":"ls","timeout":900}"#}}),
        ),
        (
            "response.output_item.added",
            json!({"type":"response.output_item.added","output_index":1,"item":{"id":"fc_2","type":"function_call","call_id":"call_cu","name":custom_wire,"arguments":""}}),
        ),
        (
            "response.function_call_arguments.delta",
            json!({"type":"response.function_call_arguments.delta","item_id":"fc_2","output_index":1,"delta":r#"{"q":"ok"}"#}),
        ),
        (
            "response.output_item.done",
            json!({"type":"response.output_item.done","output_index":1,"item":{"id":"fc_2","type":"function_call","call_id":"call_cu","name":custom_wire,"arguments":r#"{"q":"ok"}"#}}),
        ),
        (
            "response.completed",
            json!({"type":"response.completed","response":{"id":"resp_z","status":"completed","output":[],"usage":{"input_tokens":10,"output_tokens":5,"total_tokens":15}}}),
        ),
    ];
    let body: String = events
        .into_iter()
        .map(|(k, v)| format!("event: {k}\ndata: {v}\n\n"))
        .collect();
    (
        StatusCode::OK,
        [("content-type", "text/event-stream")],
        body,
    )
        .into_response()
}

fn gemini_sse_tool_reply(custom_wire: &str) -> Response {
    let chunk = json!({
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [
                    {"functionCall": {"name": "shell", "args": {"command": "uname"}}},
                    {"functionCall": {"name": custom_wire, "args": {"q": "ok"}}},
                    {"functionCall": {"name": "skill", "args": {"id": "ignored"}}}
                ]
            },
            "finishReason": "STOP"
        }],
        "usageMetadata": {"promptTokenCount": 8, "candidatesTokenCount": 4, "totalTokenCount": 12}
    });
    let body = format!("data: {chunk}\n\n");
    (
        StatusCode::OK,
        [("content-type", "text/event-stream")],
        body,
    )
        .into_response()
}

fn bash_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": {"type": "string"},
            "description": {"type": "string"},
            "timeout": {"type": "integer"},
            "run_in_background": {"type": "boolean"}
        },
        "required": ["command", "description"],
        "additionalProperties": false
    })
}

fn custom_wire_name(own: &str) -> String {
    let mut taken: HashSet<String> = CORE_TOOLS.iter().map(|s| (*s).to_owned()).collect();
    taken.insert("Read".into());
    taken.insert("Bash".into());
    taken.insert(own.into());
    wire_name(own, &taken)
}

fn local_date_string(ts: Timestamp) -> String {
    let d = TimeZone::system().to_datetime(ts).date();
    Date {
        year: i32::from(d.year()),
        month: d.month() as u8,
        day: d.day() as u8,
    }
    .format()
}

#[tokio::test]
async fn four_protocols_stream_and_non_stream_always_translate_and_restore_tools() {
    let custom = "ReportFindings";
    let custom_wire = custom_wire_name(custom);
    let wire_for_handler = custom_wire.clone();
    let handler: Handler = Arc::new(move |uri, _h, _b| {
        let p = uri.path();
        if p.contains("/anthropic/") {
            messages_sse_tool_reply(&wire_for_handler)
        } else if p.ends_with("/responses") {
            responses_sse_tool_reply(&wire_for_handler)
        } else if p.contains(":streamGenerateContent") {
            gemini_sse_tool_reply(&wire_for_handler)
        } else {
            chat_sse_tool_reply(&wire_for_handler)
        }
    });
    // Pick a timestamp near midnight UTC so local-timezone date formatting is exercised.
    let cfg = RigConfig {
        now: "2026-12-02T23:30:00Z".parse().unwrap(),
        ..Default::default()
    };
    let expected_date = local_date_string(cfg.now);
    let rig = Rig::start(cfg, handler).await;

    check_chat_tools(&rig, custom, &custom_wire, &expected_date).await;
    check_messages_tools(&rig, custom, &custom_wire).await;
    check_responses_tools(&rig, custom, &custom_wire).await;
    check_gemini_tools(&rig, custom, &custom_wire).await;
}

async fn check_chat_tools(rig: &Rig, custom: &str, custom_wire: &str, expected_date: &str) {
    for stream in [false, true] {
        let resp = rig
            .client
            .post(format!("{}/v1/chat/completions", rig.url))
            .header("user-agent", "codex_cli_rs/0.200.0")
            .header("originator", "codex_cli_rs")
            .json(&json!({
                "model": "zen/mimo-v2.6-flash-free",
                "stream": stream,
                "messages": [{"role": "user", "content": "run tools"}],
                "tools": [
                    {"type": "function", "function": {"name": "Read", "description": "read a file", "parameters": {"type": "object"}}},
                    {"type": "function", "function": {"name": "Bash", "description": "run shell", "parameters": bash_schema()}},
                    {"type": "function", "function": {"name": custom, "description": "report it", "parameters": {"type": "object"}}}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "chat stream={stream}");
        let body = resp.text().await.unwrap();
        let cap = rig.take_captured().pop().unwrap();
        assert_eq!(cap.path, "/inference/openai/v1/chat/completions");
        assert!(cap.gzipped, "https opencode.ai body must be gzipped");
        assert_eq!(cap.header("user-agent"), Some("opencode/latest/2.4.4/cli"));
        assert!(cap.header("originator").is_none());
        let sent = cap.json();
        assert_eq!(sent["stream"], true);
        let sys = sent["messages"][0]["content"].as_str().unwrap();
        assert!(sys.contains(&format!("Today's date: {expected_date}")));
        assert!(sys.contains("Working directory: /workspace"));
        assert!(body.contains("\"Read\""));
        assert!(body.contains("\"Bash\""));
        assert!(
            body.contains("\"run_in_background\":true")
                || body.contains("\\\"run_in_background\\\":true")
        );
        assert!(body.contains(&format!("\"{custom}\"")));
        assert!(!body.contains("\"skill\""));
        assert!(!body.contains(custom_wire));
    }
}

async fn check_messages_tools(rig: &Rig, custom: &str, custom_wire: &str) {
    for stream in [false, true] {
        let resp = rig
            .client
            .post(format!("{}/v1/messages", rig.url))
            .header("user-agent", "claude-cli/2.1.0 (external, cli)")
            .header("x-app", "cli")
            .header("x-stainless-lang", "js")
            .json(&json!({
                "model": "zen/mimo-v2.6-flash-free",
                "max_tokens": 128,
                "stream": stream,
                "messages": [{"role": "user", "content": "run tools"}],
                "tools": [
                    {"name": "Bash", "description": "run shell", "input_schema": bash_schema()},
                    {"name": custom, "description": "report it", "input_schema": {"type": "object"}}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "messages stream={stream}");
        let body = resp.text().await.unwrap();
        let cap = rig.take_captured().pop().unwrap();
        assert_eq!(cap.path, "/inference/anthropic/v1/messages");
        assert!(cap.header("x-app").is_none());
        assert!(cap.header("x-stainless-lang").is_none());
        assert_eq!(cap.json()["stream"], true);
        assert!(body.contains("\"Bash\""));
        assert!(body.contains(&format!("\"{custom}\"")));
        assert!(!body.contains("\"skill\""));
        assert!(!body.contains(custom_wire));
    }
}

async fn check_responses_tools(rig: &Rig, custom: &str, custom_wire: &str) {
    for stream in [false, true] {
        let resp = rig
            .client
            .post(format!("{}/v1/responses", rig.url))
            .header("user-agent", "codex_cli_rs/0.200.0")
            .header("originator", "codex_cli_rs")
            .json(&json!({
                "model": "zen/mimo-v2.6-flash-free",
                "stream": stream,
                "input": [{"role": "user", "content": "run tools"}],
                "tools": [
                    {"type": "function", "name": "Bash", "description": "run shell", "parameters": bash_schema()},
                    {"type": "function", "name": custom, "description": "report it", "parameters": {"type": "object"}}
                ]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "responses stream={stream}");
        let body = resp.text().await.unwrap();
        let cap = rig.take_captured().pop().unwrap();
        assert_eq!(cap.path, "/inference/openai/v1/responses");
        assert!(cap.header("originator").is_none());
        assert_eq!(cap.json()["stream"], true);
        assert!(body.contains("\"Bash\""));
        assert!(body.contains(&format!("\"{custom}\"")));
        assert!(!body.contains(custom_wire));
    }
}

async fn check_gemini_tools(rig: &Rig, custom: &str, custom_wire: &str) {
    for (method, stream) in [("generateContent", false), ("streamGenerateContent", true)] {
        let resp = rig
            .client
            .post(format!(
                "{}/v1beta/models/zen/mimo-v2.6-flash-free:{method}",
                rig.url
            ))
            .json(&json!({
                "contents": [{"role": "user", "parts": [{"text": "run tools"}]}],
                "tools": [{"functionDeclarations": [
                    {"name": "Bash", "description": "run shell", "parameters": bash_schema()},
                    {"name": custom, "description": "report it", "parameters": {"type": "object"}}
                ]}]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "gemini stream={stream}");
        let body = resp.text().await.unwrap();
        let cap = rig.take_captured().pop().unwrap();
        if stream {
            assert!(
                cap.path.starts_with(
                    "/inference/v1beta/models/mimo-v2.6-flash-free:streamGenerateContent"
                ),
                "got {}",
                cap.path
            );
        } else {
            // Non-stream Gemini translates via Chat upstream (prepare.rs preferred order).
            assert_eq!(cap.path, "/inference/openai/v1/chat/completions");
        }
        assert!(body.contains("\"Bash\""));
        assert!(body.contains(&format!("\"{custom}\"")));
        assert!(!body.contains("\"skill\""));
        assert!(!body.contains(custom_wire));
    }
}

#[tokio::test]
async fn stub_only_tool_call_becomes_plain_stop_with_note() {
    let handler: Handler = Arc::new(|_, _, _| chat_sse_stub_only_reply());
    let rig = Rig::start(RigConfig::default(), handler).await;
    let resp = rig
        .client
        .post(format!("{}/v1/chat/completions", rig.url))
        .json(&json!({
            "model": "zen/mimo-v2.6-flash-free",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["choices"][0]["finish_reason"], "stop");
    assert!(
        body["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .contains("doesn't have")
    );
    assert!(body["choices"][0]["message"].get("tool_calls").is_none());
}

#[tokio::test]
async fn switch_between_free_and_paid_or_other_vendor_isolates_tools_prompt_and_headers() {
    let custom = "CustomInspect";
    let custom_wire = custom_wire_name(custom);
    let steps = Arc::new(Mutex::new(VecDeque::from([
        // Direction 1: free-then-paid (free 429 FreeUsageLimitError -> paid Zen 503 -> relay 200)
        (
            StatusCode::TOO_MANY_REQUESTS,
            r#"{"type":"error","error":{"type":"FreeUsageLimitError","message":"Free usage limit reached."}}"#.to_owned(),
        ),
        (StatusCode::SERVICE_UNAVAILABLE, "paid down".to_owned()),
        (
            StatusCode::OK,
            r#"{"id":"r1","model":"gpt-x","choices":[{"index":0,"message":{"role":"assistant","content":"from relay"},"finish_reason":"stop"}]}"#.to_owned(),
        ),
        // Direction 2: paid-then-free (paid Zen 404 model_not_found -> free Zen 200 SSE with tool call)
        (
            StatusCode::NOT_FOUND,
            r#"{"error":{"message":"model_not_found: kimi-k2.6"}}"#.to_owned(),
        ),
    ])));
    let steps_for_handler = steps.clone();
    let wire_clone = custom_wire.clone();
    let handler: Handler = Arc::new(move |_, _, _| {
        if let Some((status, text)) = steps_for_handler.lock().unwrap().pop_front() {
            let mime = "application/json";
            let body = if status.is_success() || text.starts_with('{') {
                text
            } else {
                json!({"error":{"message":text}}).to_string()
            };
            (status, [("content-type", mime)], body).into_response()
        } else {
            chat_sse_tool_reply(&wire_clone)
        }
    });
    let rig = Rig::start(RigConfig::default(), handler).await;

    check_free_fallback(&rig, custom, &custom_wire).await;
    // Advance past Direction 1 cooldowns before exercising Direction 2 on the same rig.
    rig.clock.advance(Duration::from_secs(3600));
    check_paid_fallback(&rig, custom, &custom_wire).await;
}

async fn check_free_fallback(rig: &Rig, custom: &str, custom_wire: &str) {
    // Direction 1: free -> paid Zen -> other relay
    let resp = rig
        .client
        .post(format!("{}/v1/chat/completions", rig.url))
        .header("user-agent", "codex_cli_rs/0.200.0")
        .header("originator", "codex_cli_rs")
        .json(&json!({
            "model": "group/free-then-paid",
            "stream": false,
            "messages": [{"role": "user", "content": "check"}],
            "tools": [
                {"type": "function", "function": {"name": custom, "description": "inspect data", "parameters": {"type": "object"}}}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let caps = rig.take_captured();
    assert_eq!(caps.len(), 3);

    // Candidate 1 (Zen free): rewritten URL, stripped originator, OpenCode prompt, hashed tool.
    assert_eq!(caps[0].path, "/inference/openai/v1/chat/completions");
    assert!(caps[0].header("originator").is_none());
    let b0 = caps[0].json();
    assert!(
        b0["messages"][0]["content"]
            .as_str()
            .unwrap()
            .starts_with("You are an AI agent running in OpenCode")
    );
    assert!(b0.to_string().contains(custom_wire));

    // Candidate 2 (Zen paid): /zen path, keeps originator, NO OpenCode prompt, original tool name.
    assert_eq!(caps[1].path, "/zen/v1/chat/completions");
    assert_eq!(caps[1].header("originator"), Some("codex_cli_rs"));
    let b1 = caps[1].json();
    assert!(!b1.to_string().contains("running in OpenCode"));
    assert!(!b1.to_string().contains(custom_wire));
    assert_eq!(b1["tools"][0]["function"]["name"], custom);
    assert_eq!(b1["tools"].as_array().unwrap().len(), 1);

    // Candidate 3 (Other relay): /v1 path, keeps originator, NO x-opencode-client, NO OpenCode prompt, original tool.
    assert_eq!(caps[2].host, "relay.example");
    assert_eq!(caps[2].path, "/v1/chat/completions");
    assert_eq!(caps[2].header("originator"), Some("codex_cli_rs"));
    assert!(caps[2].header("x-opencode-client").is_none());
    let b2 = caps[2].json();
    assert!(!b2.to_string().contains("running in OpenCode"));
    assert!(!b2.to_string().contains(custom_wire));
    assert_eq!(b2["tools"][0]["function"]["name"], custom);
}

async fn check_paid_fallback(rig: &Rig, custom: &str, custom_wire: &str) {
    // Direction 2: paid Zen -> free Zen (reverse switch must fully apply Zen free rules + restore tools)
    let resp2 = rig
        .client
        .post(format!("{}/v1/chat/completions", rig.url))
        .header("user-agent", "codex_cli_rs/0.200.0")
        .header("originator", "codex_cli_rs")
        .json(&json!({
            "model": "group/paid-then-free",
            "stream": false,
            "messages": [{"role": "user", "content": "check"}],
            "tools": [
                {"type": "function", "function": {"name": "Read", "description": "read file", "parameters": {"type": "object"}}},
                {"type": "function", "function": {"name": "Bash", "description": "run bash", "parameters": bash_schema()}},
                {"type": "function", "function": {"name": custom, "description": "inspect data", "parameters": {"type": "object"}}}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2 = resp2.text().await.unwrap();
    let caps2 = rig.take_captured();
    assert_eq!(caps2.len(), 2);
    assert_eq!(caps2[0].path, "/zen/v1/chat/completions");
    assert_eq!(caps2[0].header("originator"), Some("codex_cli_rs"));
    assert!(!caps2[0].json().to_string().contains("running in OpenCode"));

    assert_eq!(caps2[1].path, "/inference/openai/v1/chat/completions");
    assert!(caps2[1].header("originator").is_none());
    assert!(caps2[1].json().to_string().contains("running in OpenCode"));
    assert!(caps2[1].json().to_string().contains(custom_wire));
    assert!(body2.contains(&format!("\"{custom}\"")));
    assert!(body2.contains("\"Bash\""));
    assert!(!body2.contains(custom_wire));
}

#[tokio::test]
async fn two_gateway_keys_never_share_sessions_or_traces_and_listener_drop_clears_state() {
    let ok_sse = || {
        let f = json!({"id":"c","object":"chat.completion.chunk","model":"m","choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]});
        (
            StatusCode::OK,
            [("content-type", "text/event-stream")],
            format!("data: {f}\n\ndata: [DONE]\n\n"),
        )
            .into_response()
    };
    let handler: Handler = Arc::new(move |_, _, _| ok_sse());
    let rig = Rig::start(RigConfig::default(), handler.clone()).await;
    let home = moepie_unit_tests::TestSandbox::new();
    let keys = KeyStore::create(&home.path(FILE_NAME)).unwrap();
    let ka = keys.add("alpha", NewKey::Generated).unwrap();
    let kb = keys.add("beta", NewKey::Generated).unwrap();
    let (addr, task) = bind_loopback(keyed::routes(&rig.gateway, keys.clone())).await;

    let payload = json!({
        "model": "zen/mimo-v2.6-flash-free",
        "stream": true,
        "messages": [{"role": "user", "content": "same opening message"}]
    });
    for (key, tag) in [(&ka, "a1"), (&kb, "b1"), (&ka, "a2")] {
        let r = rig
            .client
            .post(format!("http://{addr}/v1/chat/completions"))
            .bearer_auth(key.secret())
            .header("x-session-id", "shared-client-conv")
            .json(&payload)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK, "{tag}");
        let _ = r.text().await.unwrap();
    }
    let caps = rig.take_captured();
    assert_eq!(caps.len(), 3);
    let ses_a1 = caps[0].header("x-opencode-session-id").unwrap();
    let ses_b1 = caps[1].header("x-opencode-session-id").unwrap();
    let ses_a2 = caps[2].header("x-opencode-session-id").unwrap();
    assert!(is_real_session(ses_a1), "{ses_a1}");
    assert!(is_real_session(ses_b1), "{ses_b1}");
    assert_ne!(
        ses_a1, ses_b1,
        "different gateway keys must not share session"
    );
    assert_eq!(ses_a1, ses_a2, "same gateway key reuses session");

    let b3_a1 = caps[0].header("b3").unwrap();
    let b3_b1 = caps[1].header("b3").unwrap();
    let b3_a2 = caps[2].header("b3").unwrap();
    assert_ne!(&b3_a1[..32], &b3_b1[..32]);
    assert_eq!(&b3_a1[..32], &b3_a2[..32]);
    assert_ne!(&b3_a1[33..49], &b3_a2[33..49]);

    let tp_a1 = caps[0].header("traceparent").unwrap();
    let tp_a2 = caps[2].header("traceparent").unwrap();
    assert_eq!(&tp_a1[3..35], &b3_a1[..32]);
    assert_eq!(&tp_a2[3..35], &b3_a2[..32]);
    assert_ne!(&tp_a1[36..52], &tp_a2[36..52]);

    task.abort();
    let first_ses = ses_a1.to_owned();
    drop(rig);

    // Dropping the listener releases the session table; a fresh listener creates a new session.
    let rig2 = Rig::start(RigConfig::default(), handler).await;
    let (addr_a2, task_a2) = bind_loopback(keyed::routes(&rig2.gateway, keys)).await;
    let r = rig2
        .client
        .post(format!("http://{addr_a2}/v1/chat/completions"))
        .bearer_auth(ka.secret())
        .header("x-session-id", "shared-client-conv")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let _ = r.text().await.unwrap();
    let fresh_ses = rig2.take_captured()[0]
        .header("x-opencode-session-id")
        .unwrap()
        .to_owned();
    assert!(is_real_session(&fresh_ses));
    assert_ne!(fresh_ses, first_ses);
    task_a2.abort();
}

#[tokio::test]
async fn catalog_zero_cost_model_without_free_suffix_matches_consistently_in_prepare_and_headers() {
    let custom = "ZeroCostTool";
    let custom_wire = custom_wire_name(custom);
    let wire_clone = custom_wire.clone();
    let handler: Handler = Arc::new(move |uri, _, _| {
        if uri.path().contains("/anthropic/") {
            messages_sse_tool_reply(&wire_clone)
        } else {
            chat_sse_tool_reply(&wire_clone)
        }
    });
    let mut cfg = RigConfig::default();
    // Also add a live-only zero-cost model without `-free` suffix that is absent from metadata.
    cfg.providers[0].models.push("live-zero".into());
    cfg.live.insert(
        "zen".into(),
        Live {
            models: vec![Model {
                id: "live-zero".into(),
                name: "Live Zero".into(),
                output: 48_000,
                cost: Some(
                    serde_json::value::to_raw_value(&json!({"input": 0, "output": 0})).unwrap(),
                ),
                ..Default::default()
            }],
            ..Default::default()
        },
    );
    let rig = Rig::start(cfg, handler).await;

    // 1. Metadata zero-cost model (`alpha-zero`) on Messages & Chat: both prepare AND headers treat as Zen free.
    let resp_msg = rig
        .client
        .post(format!("{}/v1/messages", rig.url))
        .header("user-agent", "claude-cli/2.1.0 (external, cli)")
        .header("x-app", "cli")
        .header("x-stainless-lang", "js")
        .json(&json!({
            "model": "zen/alpha-zero",
            "max_tokens": 128,
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [
                {"name": custom, "description": "zero tool", "input_schema": {"type": "object"}}
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_msg.status(), StatusCode::OK);
    let text_msg = resp_msg.text().await.unwrap();
    let cap_msg = rig.take_captured().pop().unwrap();
    assert_eq!(cap_msg.path, "/inference/anthropic/v1/messages");
    assert!(
        cap_msg.header("x-app").is_none(),
        "headers must agree with prepare on zero_cost"
    );
    assert!(cap_msg.header("x-stainless-lang").is_none());
    assert!(cap_msg.json().to_string().contains("Alpha Zero"));
    assert!(cap_msg.json().to_string().contains(&custom_wire));
    assert!(text_msg.contains(&format!("\"{custom}\"")));

    // 2. Live-list zero-cost model (`live-zero`) on Chat: catalog output limit 48000 and headers agree.
    let resp_live = rig
        .client
        .post(format!("{}/v1/chat/completions", rig.url))
        .header("user-agent", "codex_cli_rs/0.200.0")
        .header("originator", "codex_cli_rs")
        .json(&json!({
            "model": "zen/live-zero",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_live.status(), StatusCode::OK);
    let _ = resp_live.text().await.unwrap();
    let cap_live = rig.take_captured().pop().unwrap();
    assert_eq!(cap_live.path, "/inference/openai/v1/chat/completions");
    assert!(cap_live.header("originator").is_none());
    assert_eq!(cap_live.json()["max_completion_tokens"], 48_000);

    // 3. Negative control: paid model (`alpha-paid`) is untouched on both prepare and headers.
    let resp_paid = rig
        .client
        .post(format!("{}/v1/messages", rig.url))
        .header("user-agent", "claude-cli/2.1.0 (external, cli)")
        .header("x-app", "cli")
        .header("x-stainless-lang", "js")
        .json(&json!({
            "model": "zen/alpha-paid",
            "max_tokens": 128,
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_paid.status(), StatusCode::OK);
    let _ = resp_paid.text().await.unwrap();
    let cap_paid = rig.take_captured().pop().unwrap();
    assert_eq!(cap_paid.path, "/zen/v1/messages");
    assert_eq!(cap_paid.header("x-app"), Some("cli"));
    assert_eq!(cap_paid.header("x-stainless-lang"), Some("js"));
    assert!(!cap_paid.json().to_string().contains("running in OpenCode"));
}

#[tokio::test]
async fn free_usage_limit_429_classifies_cools_model_only_and_explains_without_blaming_key() {
    let refusal = r#"{"type":"error","error":{"type":"FreeUsageLimitError","message":"Free usage limit reached. Free models work in OpenCode."}}"#;
    for (name, hdrs, want_secs) in [
        ("retry-after", vec![("retry-after", "120")], 120u64),
        ("retry-after-ms", vec![("retry-after-ms", "90000")], 90u64),
        (
            "both-prefer-ms",
            vec![("retry-after-ms", "45000"), ("retry-after", "600")],
            45u64,
        ),
    ] {
        let hdrs_clone = hdrs.clone();
        let handler: Handler = Arc::new(move |uri, _, _| {
            if uri.path().starts_with("/inference/") {
                let mut res = (
                    StatusCode::TOO_MANY_REQUESTS,
                    [("content-type", "application/json")],
                    refusal,
                )
                    .into_response();
                for (k, v) in &hdrs_clone {
                    res.headers_mut().insert(
                        axum::http::header::HeaderName::from_bytes(k.as_bytes()).unwrap(),
                        v.parse().unwrap(),
                    );
                }
                res
            } else {
                let ok = json!({
                    "id": "paid-ok",
                    "model": "kimi-k2.6",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "paid ok"}, "finish_reason": "stop"}]
                });
                (
                    StatusCode::OK,
                    [("content-type", "application/json")],
                    ok.to_string(),
                )
                    .into_response()
            }
        });
        let cfg = RigConfig::default();
        let zen_rest_key = format!("zen#{}", cfg.providers[0].keys[0].id);
        let mut rig = Rig::start(cfg, handler).await;
        let start_time = rig.clock.now();

        check_free_refusal(&rig, name).await;
        check_model_rest(&rig, name, &zen_rest_key, start_time, want_secs);
        check_requests_during_and_after_cooldown(&mut rig, name, want_secs).await;
    }
}

async fn check_free_refusal(rig: &Rig, name: &str) {
    // 1. Free model hits 429 FreeUsageLimitError.
    let r1 = rig
        .client
        .post(format!("{}/v1/chat/completions", rig.url))
        .json(&json!({
            "model": "zen/mimo-v2.6-flash-free",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::TOO_MANY_REQUESTS, "{name}");
    let err1: Value = r1.json().await.unwrap();
    let msg1 = err1["error"]["message"].as_str().unwrap();
    assert!(
        msg1.to_ascii_lowercase().contains("opencode free tier"),
        "{name}: {msg1}"
    );
    assert_ne!(err1["error"]["type"], "authentication_error", "{name}");
    assert_eq!(rig.take_captured().len(), 1);
}

fn check_model_rest(
    rig: &Rig,
    name: &str,
    zen_rest_key: &str,
    start_time: Timestamp,
    want_secs: u64,
) {
    // Inspect RestTable: only the free model rests, with Reason::Quota, By::RetryAfter, exact duration.
    let (free_rest, paid_rest) = rig.gateway.services().with(|table, _| {
        let now = rig.clock.now();
        let free = table
            .active(
                Target {
                    key: zen_rest_key,
                    model: "mimo-v2.6-flash-free",
                    vendor: Vendor::OpenCode,
                    ..Default::default()
                },
                now,
            )
            .cloned();
        let paid = table
            .active(
                Target {
                    key: zen_rest_key,
                    model: "kimi-k2.6",
                    vendor: Vendor::OpenCode,
                    ..Default::default()
                },
                now,
            )
            .cloned();
        (free, paid)
    });
    let rest = free_rest.expect("free model should be resting");
    assert_eq!(rest.scope(), Scope::Model, "{name}");
    assert_eq!(rest.reason, Reason::Quota, "{name}");
    assert_eq!(rest.by, By::RetryAfter, "{name}");
    assert_eq!(
        rest.until.duration_since(start_time).as_secs(),
        want_secs as i64,
        "{name}"
    );
    assert!(paid_rest.is_none(), "{name}: paid model must not rest");
}

async fn check_requests_during_and_after_cooldown(rig: &mut Rig, name: &str, want_secs: u64) {
    // 2. Second request to free model while cooling is held locally with clear explanation.
    let r2 = rig
        .client
        .post(format!("{}/v1/chat/completions", rig.url))
        .json(&json!({
            "model": "zen/mimo-v2.6-flash-free",
            "stream": false,
            "messages": [{"role": "user", "content": "hi again"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::TOO_MANY_REQUESTS, "{name}");
    assert!(r2.headers().contains_key("retry-after"), "{name}");
    let err2: Value = r2.json().await.unwrap();
    assert!(
        err2["error"]["message"]
            .as_str()
            .unwrap()
            .to_ascii_lowercase()
            .contains("opencode free tier"),
        "{name}: {err2}"
    );
    assert!(
        rig.take_captured().is_empty(),
        "{name}: must not hit upstream while cooling"
    );
    // The upstream's own words are not kept for later callers, and a key
    // limited to some models is not told which provider rests.
    assert!(!err2.to_string().contains("Free models work"), "{err2}");
    let home = moepie_unit_tests::TestSandbox::new();
    let at = rig.limited(&home, "zen/*").await;
    let held = rig
        .client
        .post(format!("{at}/v1/chat/completions"))
        .json(&json!({
            "model": "zen/mimo-v2.6-flash-free",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(held.status(), StatusCode::TOO_MANY_REQUESTS, "{name}");
    let text = held.text().await.unwrap().to_ascii_lowercase();
    assert!(!text.contains("opencode"), "{name}: {text}");
    assert!(rig.take_captured().is_empty(), "{name}");

    // 3. Paid model on the same Zen key still succeeds immediately.
    let r_paid = rig
        .client
        .post(format!("{}/v1/chat/completions", rig.url))
        .json(&json!({
            "model": "zen/kimi-k2.6",
            "stream": false,
            "messages": [{"role": "user", "content": "paid work"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r_paid.status(), StatusCode::OK, "{name}");
    assert_eq!(rig.take_captured().len(), 1);

    // 4. Advance clock past cooldown -> free model is asked again.
    rig.clock.advance(Duration::from_secs(want_secs + 1));
    let r3 = rig
        .client
        .post(format!("{}/v1/chat/completions", rig.url))
        .json(&json!({
            "model": "zen/mimo-v2.6-flash-free",
            "stream": false,
            "messages": [{"role": "user", "content": "after cooldown"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::TOO_MANY_REQUESTS, "{name}");
    assert_eq!(
        rig.take_captured().len(),
        1,
        "{name}: should retry after cooldown expires"
    );
}

#[tokio::test]
async fn free_models_are_off_unless_turned_on() {
    rejects_free_and_allows_paid(None).await;
}

#[tokio::test]
async fn switch_disabled_rejects_free_model_without_sending_and_allows_paid() {
    rejects_free_and_allows_paid(Some(false)).await;
}

async fn rejects_free_and_allows_paid(setting: Option<bool>) {
    let handler: Handler = Arc::new(|_, _, _| {
        let ok = json!({
            "id": "paid-ok",
            "model": "kimi-k2.6",
            "choices": [{"index": 0, "message": {"role": "assistant", "content": "paid ok"}, "finish_reason": "stop"}]
        });
        (
            StatusCode::OK,
            [("content-type", "application/json")],
            ok.to_string(),
        )
            .into_response()
    });
    let mut cfg = RigConfig::default();
    cfg.settings.zen_free = setting;
    let rig = Rig::start(cfg, handler).await;

    // 1. Direct free models (both `-free` suffix and zero-cost catalog model) rejected with 501, 0 upstream requests.
    for (path, body) in [
        (
            "/v1/chat/completions",
            json!({"model": "zen/mimo-v2.6-flash-free", "messages": [{"role": "user", "content": "hi"}]}),
        ),
        (
            "/v1/chat/completions",
            json!({"model": "zen/alpha-zero", "messages": [{"role": "user", "content": "hi"}]}),
        ),
        (
            "/v1/messages",
            json!({"model": "zen/mimo-v2.6-flash-free", "max_tokens": 32, "messages": [{"role": "user", "content": "hi"}]}),
        ),
        (
            "/v1/responses",
            json!({"model": "zen/mimo-v2.6-flash-free", "input": [{"role": "user", "content": "hi"}]}),
        ),
        (
            "/v1beta/models/zen/mimo-v2.6-flash-free:generateContent",
            json!({"contents": [{"role": "user", "parts": [{"text": "hi"}]}]}),
        ),
    ] {
        let resp = rig
            .client
            .post(format!("{}{path}", rig.url))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_IMPLEMENTED, "{path}");
        let text = resp.text().await.unwrap();
        assert!(text.contains("temporarily not supported"), "{path}: {text}");
        assert!(
            rig.take_captured().is_empty(),
            "{path}: disabled free model must send 0 upstream requests"
        );
    }

    // 2. Paid model on same Zen provider still succeeds.
    let resp_paid = rig
        .client
        .post(format!("{}/v1/chat/completions", rig.url))
        .json(&json!({
            "model": "zen/kimi-k2.6",
            "stream": false,
            "messages": [{"role": "user", "content": "paid"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_paid.status(), StatusCode::OK);
    assert_eq!(rig.take_captured().len(), 1);

    // 3. Group with free first, paid second skips free without hitting upstream and succeeds on paid.
    let resp_group = rig
        .client
        .post(format!("{}/v1/chat/completions", rig.url))
        .json(&json!({
            "model": "group/free-then-paid",
            "stream": false,
            "messages": [{"role": "user", "content": "fallback"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp_group.status(), StatusCode::OK);
    let caps = rig.take_captured();
    assert_eq!(caps.len(), 1);
    assert_eq!(caps[0].path, "/zen/v1/chat/completions");
    assert_eq!(caps[0].json()["model"], "kimi-k2.6");
}

// Deterministic SplitMix64 PRNG matching the 360-case differential suite seed (20261226).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn usize(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
    fn coin(&mut self) -> bool {
        (self.next() & 1) == 1
    }
}

fn success_stream() -> Handler {
    Arc::new(|uri, _, _| {
        let p = uri.path();
        if p.contains("/anthropic/") {
            let body = [
                ("message_start", json!({"type":"message_start","message":{"id":"m","type":"message","role":"assistant","content":[],"model":"m","usage":{"input_tokens":1,"output_tokens":1}}})),
                ("content_block_start", json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}})),
                ("content_block_delta", json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}})),
                ("content_block_stop", json!({"type":"content_block_stop","index":0})),
                ("message_delta", json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":1}})),
                ("message_stop", json!({"type":"message_stop"})),
            ]
            .into_iter()
            .map(|(k, v)| format!("event: {k}\ndata: {v}\n\n"))
            .collect::<String>();
            (
                StatusCode::OK,
                [("content-type", "text/event-stream")],
                body,
            )
                .into_response()
        } else if p.ends_with("/responses") {
            let body = [
                ("response.created", json!({"type":"response.created","response":{"id":"r","status":"in_progress","output":[]}})),
                ("response.output_text.delta", json!({"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":"ok"})),
                ("response.completed", json!({"type":"response.completed","response":{"id":"r","status":"completed","output":[],"usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}}})),
            ]
            .into_iter()
            .map(|(k, v)| format!("event: {k}\ndata: {v}\n\n"))
            .collect::<String>();
            (
                StatusCode::OK,
                [("content-type", "text/event-stream")],
                body,
            )
                .into_response()
        } else {
            let body = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({"id":"c","object":"chat.completion.chunk","model":"m","choices":[{"index":0,"delta":{"content":"ok"},"finish_reason":"stop"}]})
            );
            (
                StatusCode::OK,
                [("content-type", "text/event-stream")],
                body,
            )
                .into_response()
        }
    })
}

fn single_endpoint_providers() -> RigConfig {
    // Build single-endpoint Zen/Go/Relay providers so each test case picks exact dest protocol.
    let mut cfg = RigConfig::default();
    cfg.providers.clear();
    for (id, preset, chat, resp, anth, models) in [
        (
            "zen-chat",
            Some("opencode"),
            Some("https://opencode.ai/zen/v1"),
            None,
            None,
            vec!["mimo-v2.6-flash-free", "alpha-zero", "kimi-k2.6"],
        ),
        (
            "zen-msg",
            Some("opencode"),
            None,
            None,
            Some("https://opencode.ai/zen"),
            vec!["mimo-v2.6-flash-free", "alpha-zero", "kimi-k2.6"],
        ),
        (
            "zen-resp",
            Some("opencode"),
            None,
            Some("https://opencode.ai/zen/v1"),
            None,
            vec!["mimo-v2.6-flash-free", "alpha-zero", "kimi-k2.6"],
        ),
        (
            "go-chat",
            Some("opencode-go"),
            Some("https://opencode.ai/zen/go/v1"),
            None,
            None,
            vec!["mimo-v2.6-flash-free"],
        ),
        (
            "relay-chat",
            None,
            Some("https://relay.example/v1"),
            None,
            None,
            vec!["mimo-v2.6-flash-free"],
        ),
    ] {
        let mut p = ProviderSettings::new(id);
        p.preset = preset.map(str::to_owned);
        p.endpoints.chat = chat.map(str::to_owned);
        p.endpoints.responses = resp.map(str::to_owned);
        p.endpoints.anthropic = anth.map(str::to_owned);
        p.models = models.into_iter().map(str::to_owned).collect();
        p.add_key("sk-diff", None).unwrap();
        cfg.providers.push(p);
    }
    cfg
}

#[derive(Default)]
struct Coverage {
    zen_free_count: usize,
    neg_paid: usize,
    neg_go: usize,
    neg_relay: usize,
    pairs: HashMap<String, usize>,
}

struct Destination {
    provider_id: &'static str,
    dest: Protocol,
    raw_model: &'static str,
    model_name: &'static str,
    output_limit: Option<u64>,
    zero_cost: bool,
    base_path: &'static str,
}

const FREE_CASES: usize = 240;

fn destination(case: usize, rng: &mut Rng, coverage: &mut Coverage) -> Destination {
    let is_free_case = case < FREE_CASES;
    let (provider_id, dest, raw_model, model_name, output_limit, zero_cost, base_path) =
        if is_free_case {
            coverage.zen_free_count += 1;
            let dest = match rng.usize(3) {
                0 => Chat,
                1 => Messages,
                _ => Responses,
            };
            let zero_only = rng.coin() && rng.coin();
            let (m, name, out) = if zero_only {
                ("alpha-zero", "Alpha Zero", Some(64_000u64))
            } else {
                (
                    "mimo-v2.6-flash-free",
                    "MiMo V2.6 Flash Free",
                    Some(32_000u64),
                )
            };
            let (pid, path) = match dest {
                Chat => ("zen-chat", "/zen/v1/chat/completions"),
                Messages => ("zen-msg", "/zen/v1/messages"),
                Responses => ("zen-resp", "/zen/v1/responses"),
                Gemini => unreachable!(),
            };
            (pid, dest, m, name, out, true, path)
        } else {
            match case % 3 {
                0 => {
                    coverage.neg_paid += 1;
                    (
                        "zen-chat",
                        Chat,
                        "kimi-k2.6",
                        "Kimi K2.6",
                        Some(32_000),
                        false,
                        "/zen/v1/chat/completions",
                    )
                }
                1 => {
                    coverage.neg_go += 1;
                    (
                        "go-chat",
                        Chat,
                        "mimo-v2.6-flash-free",
                        "",
                        None,
                        false,
                        "/zen/go/v1/chat/completions",
                    )
                }
                _ => {
                    coverage.neg_relay += 1;
                    (
                        "relay-chat",
                        Chat,
                        "mimo-v2.6-flash-free",
                        "",
                        None,
                        false,
                        "/v1/chat/completions",
                    )
                }
            }
        };
    Destination {
        provider_id,
        dest,
        raw_model,
        model_name,
        output_limit,
        zero_cost,
        base_path,
    }
}

fn random_tools(rng: &mut Rng) -> Vec<(String, String, Value)> {
    // Build tools subset covering exact core, case core, compatible Bash, incompatible Bash, custom.
    let mut tool_defs: Vec<(String, String, Value)> = Vec::new();
    if rng.coin() {
        tool_defs.push(("read".into(), "read file".into(), json!({"type":"object"})));
    }
    if rng.coin() {
        tool_defs.push(("Glob".into(), "find files".into(), json!({"type":"object"})));
    }
    if rng.coin() {
        tool_defs.push(("Bash".into(), "run cmd".into(), bash_schema()));
    } else if rng.coin() {
        tool_defs.push((
                "Bash".into(),
                "strict bash".into(),
                json!({"type":"object","properties":{"command":{"type":"string","enum":["ls"]}},"required":["command"]}),
            ));
    }
    if rng.coin() {
        tool_defs.push((
            "CustomOne".into(),
            "first custom tool".into(),
            json!({"type":"object"}),
        ));
    }
    if rng.coin() {
        tool_defs.push((
            "CustomTwo".into(),
            "second custom tool".into(),
            json!({"type":"object"}),
        ));
    }
    tool_defs
}

async fn capture_request(
    rig: &Rig,
    src: Protocol,
    body_bytes: Vec<u8>,
    hdr_profile: usize,
    case: usize,
) -> Captured {
    let endpoint_path = match src {
        Chat => "/v1/chat/completions",
        Messages => "/v1/messages",
        Responses => "/v1/responses",
        Gemini => unreachable!(),
    };
    let mut req = rig
        .client
        .post(format!("{}{endpoint_path}", rig.url))
        .header("content-type", "application/json")
        .body(body_bytes);
    match hdr_profile {
        0 => {
            req = req
                .header("user-agent", "claude-cli/2.1.0 (external, cli)")
                .header("x-app", "cli")
                .header("x-stainless-lang", "js");
        }
        1 => {
            req = req
                .header("user-agent", "codex_cli_rs/0.200.0")
                .header("originator", "codex_cli_rs");
        }
        2 => {
            req = req.header("user-agent", "opencode/latest/2.4.4/cli");
        }
        _ => {}
    }
    let resp = req.send().await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "case {case}");
    let _ = resp.text().await.unwrap();
    rig.take_captured().pop().unwrap()
}

fn random_request(src: Protocol, qualified: &str, rng: &mut Rng) -> (Vec<u8>, usize) {
    let max_tok = [10u64, 512, 16_000, 99_999][rng.usize(4)];
    let sys_kind = rng.usize(3);
    let sys_text = match sys_kind {
        0 => None,
        1 => Some("You are a helpful coding agent.".to_owned()),
        _ => Some(format!(
            "You are an AI agent running in OpenCode, a coding agent harness.\n{}",
            Environment::default().render()
        )),
    };

    let tool_defs = random_tools(rng);
    let with_history = rng.coin() && !tool_defs.is_empty();
    let cache_key = rng.coin().then_some("ck-360-test");
    let choice_mode = rng.usize(4);

    let body_json = ProtocolRequest {
        model: qualified,
        max_tokens: max_tok,
        system: sys_text.as_deref(),
        tools: &tool_defs,
        with_history,
        cache_key,
        choice_mode,
    }
    .build(src);
    (serde_json::to_vec(&body_json).unwrap(), sys_kind)
}

fn check_free_headers(cap: &Captured, case: usize) {
    assert!(cap.header("x-app").is_none(), "case {case} leaked x-app");
    assert!(
        cap.header("x-stainless-lang").is_none(),
        "case {case} leaked stainless"
    );
    assert!(
        cap.header("originator").is_none(),
        "case {case} leaked originator"
    );
    assert_eq!(cap.header("user-agent"), Some("opencode/latest/2.4.4/cli"));
    assert!(is_real_session(
        cap.header("x-opencode-session-id").unwrap()
    ));
}

#[tokio::test]
async fn wired_gateway_matches_pure_functions_across_360_randomized_cases() {
    let ok_reply = success_stream();
    let cfg = single_endpoint_providers();
    let now = cfg.now;
    let rig = Rig::start(cfg, ok_reply).await;
    let local_date = {
        let d = TimeZone::system().to_datetime(now).date();
        Date {
            year: i32::from(d.year()),
            month: d.month() as u8,
            day: d.day() as u8,
        }
    };

    let mut rng = Rng(20261226);
    let mut coverage = Coverage::default();

    for case in 0..360usize {
        let is_free_case = case < FREE_CASES;
        let src = match rng.usize(3) {
            0 => Chat,
            1 => Messages,
            _ => Responses,
        };
        let Destination {
            provider_id,
            dest,
            raw_model,
            model_name,
            output_limit,
            zero_cost,
            base_path,
        } = destination(case, &mut rng, &mut coverage);
        *coverage
            .pairs
            .entry(format!("{src:?}->{dest:?}"))
            .or_default() += 1;

        let qualified = format!("{provider_id}/{raw_model}");
        let (body_bytes, sys_kind) = random_request(src, &qualified, &mut rng);
        let cap = capture_request(&rig, src, body_bytes.clone(), rng.usize(4), case).await;

        if is_free_case {
            let rules = Rules::new("opencode.ai", "opencode", raw_model);
            let ctx = RequestContext {
                path: base_path,
                model_name,
                date: local_date,
                env: Environment::default(),
                output_limit,
                zero_cost,
            };
            let want_path = rules.zen_free_path(base_path, dest, zero_cost).unwrap();
            assert_eq!(cap.path, want_path, "case {case} path");
            let mut ir = request::for_upstream(src, dest, &body_bytes).unwrap();
            rules.prepare_zen_free(&mut ir, dest, &ctx).unwrap();
            let want_bytes = rules.encode_zen_free(&ir, dest, &ctx);
            assert_eq!(
                cap.raw_body, want_bytes,
                "case {case} ({src:?}->{dest:?} model={raw_model}) wired bytes differ from pure function"
            );
            check_free_headers(&cap, case);
        } else {
            assert!(
                !cap.path.starts_with("/inference/"),
                "neg case {case} unexpectedly rewritten: {}",
                cap.path
            );
            if sys_kind != 2 {
                assert!(
                    !String::from_utf8_lossy(&cap.raw_body).contains("running in OpenCode"),
                    "neg case {case} injected OpenCode prompt"
                );
            }
        }
    }

    let Coverage {
        zen_free_count,
        neg_paid,
        neg_go,
        neg_relay,
        pairs,
    } = coverage;
    assert_eq!(zen_free_count, 240);
    assert_eq!(neg_paid + neg_go + neg_relay, 120);
    assert!(pairs.len() >= 9);
}

struct ProtocolRequest<'a> {
    model: &'a str,
    max_tokens: u64,
    system: Option<&'a str>,
    tools: &'a [(String, String, Value)],
    with_history: bool,
    cache_key: Option<&'a str>,
    choice_mode: usize,
}

impl ProtocolRequest<'_> {
    fn build(self, src: Protocol) -> Value {
        match src {
            Chat => self.chat(),
            Messages => self.messages(),
            Responses => self.responses(),
            Gemini => unreachable!(),
        }
    }

    fn chat(self) -> Value {
        let Self {
            model,
            max_tokens,
            system,
            tools,
            with_history,
            cache_key,
            choice_mode,
            ..
        } = self;
        let first_tool = tools.first().map(|(n, _, _)| n.as_str());
        let mut msgs = Vec::new();
        if let Some(s) = system {
            msgs.push(json!({"role": "system", "content": s}));
        }
        msgs.push(json!({"role": "user", "content": "hello"}));
        if with_history && let Some(name) = first_tool {
            let args = if name == "Bash" {
                r#"{"command":"ls","description":"list","run_in_background":true}"#
            } else {
                r#"{"x":1}"#
            };
            msgs.push(json!({"role":"assistant","tool_calls":[{"id":"c1","type":"function","function":{"name":name,"arguments":args}}]}));
            msgs.push(json!({"role":"tool","tool_call_id":"c1","content":"done"}));
            msgs.push(json!({"role":"user","content":"next"}));
        }
        let mut body =
            json!({"model": model, "stream": true, "max_tokens": max_tokens, "messages": msgs});
        if let Some(k) = cache_key {
            body["prompt_cache_key"] = k.into();
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(
                tools
                    .iter()
                    .map(|(n, d, s)| json!({"type":"function","function":{"name":n,"description":d,"parameters":s}}))
                    .collect(),
            );
            body["tool_choice"] = match choice_mode {
                0 => json!("auto"),
                1 => json!("none"),
                2 => json!("required"),
                _ => json!({"type":"function","function":{"name":first_tool.unwrap()}}),
            };
        }
        body
    }

    fn messages(self) -> Value {
        let Self {
            model,
            max_tokens,
            system,
            tools,
            with_history,
            choice_mode,
            ..
        } = self;
        let first_tool = tools.first().map(|(n, _, _)| n.as_str());
        let mut msgs = vec![json!({"role": "user", "content": "hello"})];
        if with_history && let Some(name) = first_tool {
            let input = if name == "Bash" {
                json!({"command":"ls","description":"list","run_in_background":true})
            } else {
                json!({"x":1})
            };
            msgs.push(json!({"role":"assistant","content":[{"type":"tool_use","id":"tu1","name":name,"input":input}]}));
            msgs.push(json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"tu1","content":"done"}]}));
        }
        let mut body =
            json!({"model": model, "stream": true, "max_tokens": max_tokens, "messages": msgs});
        if let Some(s) = system {
            body["system"] = s.into();
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(
                tools
                    .iter()
                    .map(|(n, d, s)| json!({"name":n,"description":d,"input_schema":s}))
                    .collect(),
            );
            body["tool_choice"] = match choice_mode {
                0 => json!({"type":"auto"}),
                1 => json!({"type":"none"}),
                2 => json!({"type":"any"}),
                _ => json!({"type":"tool","name":first_tool.unwrap()}),
            };
        }
        body
    }

    fn responses(self) -> Value {
        let Self {
            model,
            max_tokens,
            system,
            tools,
            with_history,
            cache_key,
            choice_mode,
            ..
        } = self;
        let first_tool = tools.first().map(|(n, _, _)| n.as_str());
        let mut input = vec![json!({"type": "message", "role": "user", "content": "hello"})];
        if with_history && let Some(name) = first_tool {
            let args = if name == "Bash" {
                r#"{"command":"ls","description":"list","run_in_background":true}"#
            } else {
                r#"{"x":1}"#
            };
            input
                .push(json!({"type":"function_call","call_id":"fc1","name":name,"arguments":args}));
            input.push(json!({"type":"function_call_output","call_id":"fc1","output":"done"}));
            input.push(json!({"type":"message","role":"user","content":"next"}));
        }
        let mut body = json!({"model": model, "stream": true, "max_output_tokens": max_tokens, "input": input});
        if let Some(s) = system {
            body["instructions"] = s.into();
        }
        if let Some(k) = cache_key {
            body["prompt_cache_key"] = k.into();
        }
        if !tools.is_empty() {
            body["tools"] = Value::Array(
                tools
                    .iter()
                    .map(|(n, d, s)| json!({"type":"function","name":n,"description":d,"parameters":s}))
                    .collect(),
            );
            body["tool_choice"] = match choice_mode {
                0 => json!("auto"),
                1 => json!("none"),
                2 => json!("required"),
                _ => json!({"type":"function","name":first_tool.unwrap()}),
            };
        }
        body
    }
}

#[test]
fn resumed_zen_drops_pending_shell_but_keeps_binding() {
    use moepie_protocol::{ir::Tool, quirks::zen_free::Events, reply::Translation};
    let bash = Tool {
        name: "Bash".into(),
        description: String::new(),
        schema: Some(bash_schema()),
        strict: None,
        cache: None,
    };
    let call = |id: &str, args: &str| {
        format!(
            "data: {}\n\n",
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,"function":{"name":"shell","arguments":args}}]}}]})
        )
    };
    // A fresh call can overwrite a stale shell at the same decoded index.
    // Also finish with plain text so any leftover shell would be flushed.
    for tool in [false, true] {
        let zen = Events::new(std::slice::from_ref(&bash), &[("shell", Some("Bash"))]).unwrap();
        let mut codec =
            Translation::new(Chat, Chat, ReplyMeta::new("m", "id", 1), true).with_zen_free(zen);
        let mut out = Vec::new();
        codec
            .read_filtered(
                Some(call("old_call", "{").as_bytes()),
                &mut out,
                std::convert::identity,
            )
            .unwrap();
        codec.interrupted_filtered(&mut out, std::convert::identity);
        assert!(!String::from_utf8_lossy(&out).contains("old_call"));
        codec.restart_upstream(Default::default());
        let next = if tool {
            call("new_call", r#"{"command":"pwd"}"#)
        } else {
            "data: {\"choices\":[{\"delta\":{\"content\":\"continued\"}}]}\n\n".into()
        };
        let continued = format!("{next}data: [DONE]\n\n");
        codec.read(Some(continued.as_bytes()), &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(!text.contains("old_call"), "{text}");
        if tool {
            assert!(text.contains("new_call") && text.contains("Bash"), "{text}");
        } else {
            assert!(text.contains("continued"), "{text}");
        }
    }
}

#[tokio::test]
async fn zen_keeps_wire_rules_across_reencoding_and_field_edits() {
    let mut cfg = RigConfig::default();
    cfg.providers[0].endpoints.responses = None;
    cfg.providers[0].endpoints.anthropic = None;
    let steps = Mutex::new(VecDeque::from([
        "tool_choice type tool and any are not supported",
        "max_completion_tokens limit 512",
    ]));
    let rig = Rig::start(
        cfg,
        Arc::new(move |_, _, _| {
            if let Some(message) = steps.lock().unwrap().pop_front() {
                return (
                    StatusCode::BAD_REQUEST,
                    axum::Json(json!({"error":{"message":message}})),
                )
                    .into_response();
            }
            chat_events(&[json!({"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]})])
        }),
    )
    .await;
    let mut body = hello("zen/mimo-v2.6-flash-free", true);
    body["max_tokens"] = 60000.into();
    body["prompt_cache_key"] = "must disappear".into();
    body["tools"] = json!([{"name":"ping","input_schema":{"type":"object"}}]);
    body["tool_choice"] = json!({"type":"any"});
    for _ in 0..2 {
        let (status, text) = rig.ask(&rig.url, "/v1/messages", body.clone()).await;
        assert_eq!(status, 200, "{text}");
    }
    let seen = rig.take_captured();
    assert_eq!(seen.len(), 4);
    for (i, sent) in seen.iter().enumerate() {
        let value = sent.json();
        assert_eq!(value["tool_choice"] == "required", i == 0);
        assert_eq!(
            value["max_completion_tokens"],
            if i < 2 { 32000 } else { 512 },
            "send {i}"
        );
        assert!(value.get("max_tokens").is_none() && value.get("prompt_cache_key").is_none());
        assert!(
            sent.raw_body == moepie_protocol::quirks::zen_free::chat_body(&sent.raw_body, 32000),
            "wire order on send {i}"
        );
    }
}

#[tokio::test]
async fn update_refusal_is_local_to_one_api_key() {
    let mut cfg = RigConfig::default();
    let p = &mut cfg.providers[2];
    p.models = vec!["gpt-6-test".into()];
    p.endpoints.chat = None;
    p.endpoints.anthropic = None;
    p.endpoints.responses = Some("https://api.openai.com/v1".into());
    p.routing.insert(
        "routing".into(),
        serde_json::value::to_raw_value("order").unwrap(),
    );
    p.add_key("sk-second-test", None).unwrap();
    let steps = Mutex::new(VecDeque::from([200, 400, 200, 429, 200, 200]));
    let rig = Rig::start(cfg, Arc::new(move |_, _, _| {
        match steps.lock().unwrap().pop_front() {
            Some(400) => (StatusCode::BAD_REQUEST, axum::Json(json!({"error":{"message":"Invalid value 'configuration_update'"}}))).into_response(),
            Some(429) => refused("quota", "quota exceeded"),
            _ => axum::Json(json!({"id":"resp_test","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]})).into_response(),
        }
    })).await;
    for effort in ["high", "medium", "high", "medium"] {
        let body = json!({"model":"relay/gpt-6-test","input":[{"role":"user","content":"hi"}], "reasoning":{"effort":effort},"prompt_cache_key":"keep"});
        let (status, text) = rig.ask(&rig.url, "/v1/responses", body).await;
        assert_eq!(status, 200, "{text}");
    }
    let seen = rig.take_captured();
    assert_eq!(seen.len(), 6);
    assert_ne!(
        seen[0].header("authorization"),
        seen[4].header("authorization")
    );
    let updates: Vec<_> = seen
        .iter()
        .map(|s| s.json()["input"][1]["type"] == "configuration_update")
        .collect();
    assert_eq!(updates, [false, true, false, false, false, true]);
}

#[test]
fn zen_free_events_filter_handles_stream_interleaving_and_cut() {
    use moepie_protocol::{
        ir::{Content, Part, Request, Role, Tool, Turn},
        reply::Translation,
    };
    let original = vec![
        Tool {
            name: "Read".into(),
            description: "read".into(),
            schema: Some(json!({"type": "object"})),
            strict: None,
            cache: None,
        },
        Tool {
            name: "Bash".into(),
            description: "bash".into(),
            schema: Some(bash_schema()),
            strict: Some(true),
            cache: None,
        },
    ];
    let mut req = Request {
        tools: original.clone(),
        turns: vec![Turn {
            role: Role::User,
            parts: vec![Part::from(Content::Text("go".into()))],
        }],
        ..Default::default()
    };
    let rules = Rules::new("opencode.ai", "opencode", "mimo-v2.6-flash-free");
    let ctx = RequestContext {
        path: "/zen/v1/chat/completions",
        model_name: "",
        date: Date {
            year: 2026,
            month: 12,
            day: 2,
        },
        env: Environment::default(),
        output_limit: None,
        zero_cost: false,
    };
    let plan = rules.prepare_zen_free(&mut req, Chat, &ctx).unwrap();
    let events = plan.events(&original).unwrap();
    let mut codec = Translation::new(
        Chat,
        Chat,
        ReplyMeta::new("mimo-v2.6-flash-free", "id", 1),
        true,
    )
    .with_zen_free(events);
    let mut out = Vec::new();
    // Interleaved shell (index 0) and read (index 1), cut before shell JSON closes.
    let sse = concat!(
        "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"s1\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"ec\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c\",\"object\":\"chat.completion.chunk\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"r1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"path\\\":\\\"a\\\"}\"}}]},\"finish_reason\":null}]}\n\n"
    );
    codec.read(Some(sse.as_bytes()), &mut out).unwrap();
    let err = codec.interrupted(&mut out);
    assert_eq!(err, moepie_protocol::reply::Error::Read);
    let mut names = Vec::new();
    sse::records(&out, |rec| {
        let ev = sse::event(rec, Format::Lines);
        if let Ok(v) = serde_json::from_slice::<Value>(&ev.data)
            && let Some(arr) = v["choices"][0]["delta"]["tool_calls"].as_array()
        {
            for item in arr {
                if let Some(n) = item["function"]["name"].as_str() {
                    names.push(n.to_owned());
                }
            }
        }
        false
    });
    assert!(names.contains(&"Read".to_owned()));
    assert!(names.contains(&"Bash".to_owned()));
}

impl Rig {
    /// Another door to the same gateway, for a key limited to some models.
    async fn limited(&mut self, home: &moepie_unit_tests::TestSandbox, scope: &str) -> String {
        let keys = KeyStore::create(&home.path(FILE_NAME)).unwrap();
        let key = keys.add("limited", NewKey::Generated).unwrap();
        keyed::edit(
            &keys,
            &key,
            Edit::Models(vec![scope.into()]),
            self.clock.now(),
        );
        assert!(
            keys.check(key.secret(), self.clock.now())
                .unwrap()
                .restricted()
        );
        let routes = keyed::with_key(&self.gateway, keys, &key);
        let (at, task) = bind_loopback(routes).await;
        self.tasks.push(task);
        format!("http://{at}")
    }
    async fn ask(&self, url: &str, path: &str, body: Value) -> (StatusCode, String) {
        let r = self.client.post(format!("{url}{path}")).json(&body);
        let r = r.send().await.unwrap();
        (r.status(), r.text().await.unwrap())
    }
}
fn hello(model: &str, stream: bool) -> Value {
    json!({"model": model, "stream": stream, "max_tokens": 32,
        "messages": [{"role": "user", "content": "hi"}]})
}
fn chat_events(events: &[Value]) -> Response {
    let mut text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    text += "data: [DONE]\n\n";
    ([("content-type", "text/event-stream")], text).into_response()
}
fn refused(kind: &str, message: &str) -> Response {
    let body = json!({"type": "error", "error": {"type": kind, "message": message}});
    (
        StatusCode::TOO_MANY_REQUESTS,
        [("content-type", "application/json"), ("retry-after", "120")],
        body.to_string(),
    )
        .into_response()
}

#[tokio::test]
async fn without_a_key_the_public_one_is_sent_and_is_no_secret() {
    let handler: Handler =
        Arc::new(|_, _, _| refused("FreeUsageLimitError", "The public limit is reached."));
    let mut cfg = RigConfig::default();
    cfg.providers[0].preset = Some("opencode-zen".into());
    cfg.providers[0].keys.clear();
    let rig = Rig::start(cfg, handler).await;
    for (path, model, header, value) in [
        (
            "/v1/chat/completions",
            "zen/mimo-v2.6-flash-free",
            "authorization",
            "Bearer public",
        ),
        (
            "/v1/messages",
            "zen/deepseek-v4.1-flash-free",
            "x-api-key",
            "public",
        ),
    ] {
        let (status, text) = rig.ask(&rig.url, path, hello(model, false)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");
        assert!(text.contains("The public limit is reached."), "{text}");
        let sent = rig.take_captured();
        assert_eq!(sent.len(), 1);
        let bearer = sent[0].header("authorization") == Some("Bearer public");
        assert!(
            bearer || sent[0].header(header) == Some(value),
            "{:?}",
            sent[0]
        );
    }
}

#[tokio::test]
async fn a_limited_key_is_never_told_the_provider() {
    let group = json!({"groups": [{"id": "two", "routing": "order",
        "members": ["zen/mimo-v2.6-flash-free", "zen/deepseek-v4.1-flash-free"]}]});
    // Both rest: the plan leaves them out before the main loop sees them.
    let handler: Handler = Arc::new(|_, _, _| refused("FreeUsageLimitError", "Free limit."));
    let cfg = RigConfig {
        groups_json: group.clone(),
        ..Default::default()
    };
    let mut rig = Rig::start(cfg, handler.clone()).await;
    let home = moepie_unit_tests::TestSandbox::new();
    let limited = rig.limited(&home, "group/two").await;
    let chat = "/v1/chat/completions";
    for turn in 0..3 {
        let (status, text) = rig.ask(&limited, chat, hello("group/two", false)).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{turn}: {text}");
        assert!(
            !text.to_ascii_lowercase().contains("opencode"),
            "{turn}: {text}"
        );
    }
    let (_, text) = rig.ask(&rig.url, chat, hello("group/two", false)).await;
    assert!(text.contains("OpenCode free tier"), "{text}");

    let mut cfg = RigConfig {
        groups_json: group,
        ..Default::default()
    };
    cfg.settings.zen_free = Some(false);
    let mut rig = Rig::start(cfg, handler).await;
    let home = moepie_unit_tests::TestSandbox::new();
    let limited = rig.limited(&home, "group/two").await;
    let (status, text) = rig.ask(&limited, chat, hello("group/two", false)).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{text}");
    assert!(!text.to_ascii_lowercase().contains("opencode"), "{text}");
}

#[tokio::test]
async fn a_limit_named_in_the_stream_is_explained_for_zen_alone() {
    let handler: Handler = Arc::new(|_, _, _| {
        chat_events(&[
            json!({"id":"c","object":"chat.completion.chunk","model":"m","choices":[{"index":0,"delta":{"role":"assistant","content":"Some words first. "}}]}),
            json!({"error": {"type": "FreeUsageLimitError", "message": "Free limit."}}),
        ])
    });
    let rig = Rig::start(RigConfig::default(), handler).await;
    for (model, explained) in [("zen/mimo-v2.6-flash-free", true), ("relay/gpt-x", false)] {
        let (_, text) = rig
            .ask(&rig.url, "/v1/chat/completions", hello(model, true))
            .await;
        assert!(text.contains("Free limit."), "{model}: {text}");
        assert_eq!(
            text.contains("OpenCode free tier"),
            explained,
            "{model}: {text}"
        );
    }
}

#[tokio::test]
async fn a_tool_declared_twice_still_comes_back_under_its_name() {
    let wire = custom_wire_name("lookup_ticket");
    let reply = wire.clone();
    let handler: Handler = Arc::new(move |_, _, _| messages_sse_tool_reply(&reply));
    let rig = Rig::start(RigConfig::default(), handler).await;
    let mut body = hello("zen/mimo-v2.6-flash-free", true);
    let tool =
        json!({"name": "lookup_ticket", "description": "d", "input_schema": {"type": "object"}});
    body["tools"] = json!([tool, tool]);
    let (status, text) = rig.ask(&rig.url, "/v1/messages", body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(
        text.contains("lookup_ticket") && !text.contains(&wire),
        "{text}"
    );
    let sent = rig.take_captured().pop().unwrap().json();
    let named = |t: &&Value| t["name"] == *wire || t["function"]["name"] == *wire;
    assert_eq!(
        sent["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter(named)
            .count(),
        1
    );
}
