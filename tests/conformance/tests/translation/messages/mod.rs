//! Exercise both CLIs over loopback. Inspect the actual request body, headers,
//! response bytes and disconnects, including the short Messages route.
use super::{CHAT, Cases, Gateway, RESPONSES, Target, Upstream, stream};
use axum::{body::Body, response::Response};
use serde_json::{Value, json};

mod empty;
mod endings;
mod requests;
mod tools;

const MSG: &str = "/v1/messages";
const COUNT: &str = "/v1/messages/count_tokens";
const CLAUDE: &str = "all/claude-sonnet-4-5";
const SSE: &str = "text/event-stream";
const JSON: &str = "application/json";
const HEAD: &str = concat!(
    "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_t\",\"model\":\"m\",\"usage\":{\"input_tokens\":3,\"cache_read_input_tokens\":5,\"cache_creation_input_tokens\":6}}}\n\n",
    "event: content_block_delta\r\ndata:{\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"early🪶\"}}\r\n\r\n"
);
const WHY: &str = "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n";
const STOP: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
const EXACT: &str = r#"{"n":12345678901234567890123,"z":1.50,"a":1}"#;

fn reply(status: u16, mime: &str, body: impl Into<Body>) -> Response {
    Response::builder()
        .status(status)
        .header("content-type", mime)
        .body(body.into())
        .unwrap()
}
fn body(path: &str, model: &str, stream: bool) -> Value {
    if path == RESPONSES {
        json!({"model":model,"input":"ping","stream":stream})
    } else {
        json!({"model":model,"messages":[{"role":"user","content":"ping"}],"max_tokens":128,"stream":stream})
    }
}
fn data(s: &str) -> Vec<Value> {
    s.lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .filter(|s| s.trim() != "[DONE]")
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}
async fn launch(target: &Target, up: &Upstream) -> Gateway {
    let base = format!("{}/v1", up.url);
    target.launch(json!([
        {"id":"all","name":"Relay","key":"key-all-test","chat":base,"responses":base,"anthropic":up.url,"models":["claude-sonnet-4-5","glm-5","gpt-5.1","vendor-claude-opus-5-5","aws.claude-sonnet-5-5","anthropic:claude-x"]},
        {"id":"msg","name":"Msg","key":"key-msg-test","anthropic":up.url,"models":["m","claude-sonnet-5","vendor-claude-opus-5-5","aws.claude-sonnet-5-5","anthropic:claude-x"]},
        {"id":"ch","name":"Chat","key":"key-chat-test","chat":base,"models":["m"]},
        {"id":"rs","name":"Responses","key":"key-resp-test","responses":base,"models":["m"]},
        {"id":"pair","name":"Both","key":"key-pair-test","chat":base,"responses":base,"models":["m"]}
    ]),None,false).await
}

async fn selection(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for model in [CLAUDE, "all/glm-5", "all/gpt-5.1", "pair/m"] {
        for path in [MSG, CHAT, RESPONSES] {
            if model == "pair/m" && path != MSG {
                continue;
            }
            let dest = match model {
                CLAUDE => MSG,
                "pair/m" => CHAT,
                _ => path,
            };
            let answer = match dest {
                MSG => format!("{HEAD}{WHY}{STOP}"),
                CHAT => format!("{}{}", super::C_HEAD, super::C_END),
                _ => format!("{}{}", super::R_HEAD, super::R_END),
            };
            let req = body(path, model, true);
            let (sent, res) = up
                .exchange(g.post(path, &req.to_string()), reply(200, SSE, answer))
                .await;
            assert_eq!(sent.uri, dest, "{model} {path}");
            assert_eq!(res.status(), 200);
            let result = res.text().await.unwrap();
            assert!(!result.contains("event: error"), "{result}");
            if dest == MSG && path != MSG {
                let v: Value = serde_json::from_slice(&sent.body).unwrap();
                assert_eq!(
                    v["messages"][0]["content"][0]["cache_control"]["type"],
                    "ephemeral"
                );
                assert_eq!(
                    v["messages"][0]["content"][0]["cache_control"]["ttl"] == "1h",
                    path == RESPONSES
                );
            }
            cases.record(format!("endpoint selection {model} {path}"));
        }
    }
}

async fn count(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let ask = || g.post(COUNT, &body(MSG, "msg/m", false).to_string());
    let (call, res) = up
        .exchange(
            ask(),
            reply(200, JSON, r#"{"input_tokens":42,"vendor":true}"#),
        )
        .await;
    assert_eq!(call.uri, COUNT);
    assert_eq!(call.headers["x-api-key"], "key-msg-test");
    assert_eq!(call.headers["authorization"], "Bearer key-msg-test");
    let v: Value = serde_json::from_slice(&call.body).unwrap();
    assert_eq!(v["model"], "m");
    assert_eq!(
        res.json::<Value>().await.unwrap(),
        json!({"input_tokens":42,"vendor":true})
    );
    cases.record("Messages native count and upstream model".into());
    for (status, msg) in [
        (404, "missing"),
        (405, "method"),
        (501, "unimplemented"),
        (400, "unsupported"),
        (400, "Unsupported"),
        (400, "The endpoint is not supported for this model"),
        (400, "暂时不可用，暂不支持 count_tokens 接口。"),
        (400, "Unsupported endpoint: /v1/messages/count_tokens"),
        (400, "count_tokens is not supported for this model"),
        (400, "This endpoint is not implemented"),
        (400, "This provider does not support token counting"),
        (400, "该端点不支持 count_tokens"),
        (400, "不支持 token 计数"),
        (400, "count_tokens 接口暂不支持"),
        (400, "该接口尚未实现"),
        (400, "暂不支持令牌计数"),
    ] {
        let answer = if msg == "unsupported" || msg == "暂不支持令牌计数" {
            reply(status, "text/plain", msg)
        } else {
            reply(status, JSON, json!({"error":{"message":msg}}).to_string())
        };
        let (call, res) = up.exchange(ask(), answer).await;
        assert_eq!(call.uri, COUNT);
        assert_eq!(res.status(), 200, "{msg}");
        assert_eq!(
            res.json::<Value>().await.unwrap(),
            json!({"input_tokens":1}),
            "{msg}"
        );
        cases.record(format!("estimate when count unsupported {msg}"));
    }
    count_errors(up, cases, ask).await;
}

async fn count_errors(
    up: &mut Upstream,
    cases: &mut Cases,
    ask: impl Fn() -> reqwest::RequestBuilder,
) {
    for (status, msg) in [
        (401, "invalid API key"),
        (403, "access denied"),
        (400, "prompt is too long"),
        (400, "unsupported image format"),
        (400, "unsupported count_tokens_options"),
        (400, "tool_count_tokens is not supported"),
        (400, "该功能不支持"),
        (400, "count_tokens: unsupported tool type"),
        (400, "count_tokens unsupported image format"),
        (400, "model is not supported"),
        (400, "unsupported API key type"),
        (400, "unsupported method parameter in tool schema"),
        (400, "tool schema does not support operation foo"),
        (400, "count_tokens 不支持该图片格式"),
        (400, "该接口不支持工具参数"),
        (400, "模型不支持此请求"),
        (400, "输入内容超过模型最大上下文长度"),
        (429, "slow down"),
        (503, "temporarily unavailable"),
    ] {
        let mut answer = reply(status, JSON, json!({"error":{"message":msg}}).to_string());
        if status == 429 {
            answer
                .headers_mut()
                .insert("retry-after", "7".parse().unwrap());
        }
        let (call, res) = up.exchange(ask(), answer).await;
        assert_eq!(call.uri, COUNT);
        assert_eq!(res.status(), status, "{msg}");
        assert_eq!(
            res.headers()
                .get("retry-after")
                .map(|h| h.to_str().unwrap()),
            (status == 429).then_some("7")
        );
        let v = res.json::<Value>().await.unwrap();
        let kind = match status {
            401 => "authentication_error",
            403 => "permission_error",
            400 => "invalid_request_error",
            429 => "rate_limit_error",
            _ => "api_error",
        };
        assert_eq!(v["type"], "error");
        assert_eq!(v["error"]["type"], kind);
        let prefix = if msg.starts_with("输入") {
            "prompt is too long: "
        } else {
            ""
        };
        assert_eq!(v["error"]["message"], format!("{prefix}Msg: {msg}"));
        cases.record(format!("count preserves error {msg}"));
    }
}

async fn count_history(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let mut cut = body(MSG, "msg/m", false);
    cut["messages"] = json!([
        {"role":"user","content":"start"},
        {"role":"assistant","content":[
            {"type":"tool_use","id":"used","name":"a","input":{}},
            {"type":"tool_use","id":"lost","name":"b","input":{}}
        ]},
        {"role":"user","content":[{"type":"tool_result","tool_use_id":"used","content":"ok"},{"type":"text","text":"again"}]}
    ]);
    let (call, r) = up
        .exchange(
            g.post(COUNT, &cut.to_string()),
            reply(200, JSON, r#"{"input_tokens":42}"#),
        )
        .await;
    assert_eq!(r.json::<Value>().await.unwrap()["input_tokens"], 42);
    assert_eq!(call.uri, COUNT);
    let v: Value = serde_json::from_slice(&call.body).unwrap();
    let blocks = &v["messages"][2]["content"];
    assert_eq!(blocks[0]["tool_use_id"], "used");
    assert_eq!(blocks[1]["type"], "tool_result");
    assert_eq!(blocks[1]["tool_use_id"], "lost");
    assert_eq!(blocks[1]["is_error"], true);
    assert_eq!(blocks[2]["text"], "again");
    cases.record("Messages count repairs interrupted tools".into());
}

async fn count_reset(target: &Target, cases: &mut Cases) {
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", socket.local_addr().unwrap());
    let cfg = json!([{"id":"broken","name":"Broken","key":"fake","anthropic":url,"models":["m"]}]);
    let g = target.launch(cfg, None, false).await;
    let req = g.post(COUNT, &body(MSG, "broken/m", false).to_string());
    let reset = async move {
        let (stream, _) = super::timeout(super::Duration::from_secs(4), socket.accept())
            .await
            .unwrap()
            .unwrap();
        drop(stream);
    };
    let (v, ()) = tokio::join!(super::object(req, 502, COUNT), reset);
    assert_eq!(v["type"], "error");
    assert_eq!(v["error"]["type"], "api_error");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("Broken: ")
    );
    cases.record("Messages count transport failure".into());
}

async fn history(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for path in [MSG, "/messages"] {
        for kind in ["create", "continue"] {
            let mut req = body(path, "msg/m", false);
            req["thread"] = json!({"type":kind});
            if kind == "continue" {
                req["thread"]["previous_message_id"] = "msg_prev".into();
            }
            let v = super::object(g.post(path, &req.to_string()), 400, kind).await;
            assert_eq!(v["type"], "error");
            assert_eq!(v["error"]["type"], "invalid_request_error");
            assert_eq!(
                v["error"]["details"]["error_code"],
                "thread_unsupported_request"
            );
            up.assert_idle();
            cases.record(format!("Messages thread {kind} {path}"));
        }
    }
    for null in [true, false] {
        let mut full = body(MSG, CLAUDE, false);
        full["system"] = "whole history".into();
        full["tools"] = json!([{"name":"noop","input_schema":{"type":"object"}}]);
        if null {
            full["thread"] = Value::Null;
        }
        let (sent,r) = up.exchange(g.post(MSG, &full.to_string()),reply(200,JSON,r#"{"type":"message","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn"}"#)).await;
        assert_eq!(r.status(), 200);
        r.bytes().await.unwrap();
        let v: Value = serde_json::from_slice(&sent.body).unwrap();
        assert_eq!(v["system"], full["system"]);
        assert_eq!(v["tools"], full["tools"]);
        assert_eq!(v.get("thread"), full.get("thread"));
        cases.record(format!("Messages resend full history null={null}"));
    }
    let turns = json!({"model":"rs/m","stream":true,"max_tokens":64,"system":"initial","messages":[{"role":"system","content":"environment"},{"role":"user","content":"go"},{"role":"assistant","content":"hi"},{"role":"system","content":"changed room"}]});
    let (sent, r) = up
        .exchange(
            g.post(MSG, &turns.to_string()),
            reply(200, SSE, format!("{}{}", super::R_HEAD, super::R_END)),
        )
        .await;
    assert_eq!(r.status(), 200);
    r.bytes().await.unwrap();
    let v: Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(sent.uri, RESPONSES);
    for word in ["initial", "environment"] {
        assert!(v["instructions"].as_str().unwrap().contains(word));
    }
    let items = v["input"].as_array().unwrap();
    assert!(
        items
            .iter()
            .all(|m| m["role"] != "system" && m["role"] != "developer")
    );
    assert!(items.iter().any(|m| m["role"] == "user"
        && m.to_string().contains("<system-reminder>")
        && m.to_string().contains("changed room")));
    cases.record("Messages late system reminder to Responses".into());
}

async fn native(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let req = r#"{ "model":"all/claude-sonnet-4-5","max_tokens":77,"messages":[{"role":"user","content":"hello"}],"unknown":{"number":1.50,"long":12345678901234567890123},"thinking":{"type":"enabled","budget_tokens":8} }"#;
    let answer = r#"{ "model":"claude-sonnet-4-5", "content":[{"type":"thinking","thinking":"a","signature":"raw+/==","vendor":1.50},{"type":"redacted_thinking","data":"opaque"}],"stop_reason":"end_turn","x":12345678901234567890123 }"#;
    let (call, r) = up
        .exchange(
            g.post("/messages", req)
                .header("anthropic-version", "2025-01-01")
                .header("anthropic-beta", "a,oauth-fixture,b,a")
                .header("anthropic-beta", "b,c")
                .header("x-api-key", "client-secret")
                .bearer_auth("ignored"),
            reply(200, JSON, answer),
        )
        .await;
    assert_eq!(call.uri, MSG);
    assert_eq!(call.headers["anthropic-version"], "2025-01-01");
    assert_eq!(call.headers["anthropic-beta"], "a,b,c");
    assert_eq!(call.headers["x-api-key"], "key-all-test");
    assert_eq!(call.headers["authorization"], "Bearer key-all-test");
    assert_eq!(call.body, req.replace(CLAUDE, "claude-sonnet-4-5"));
    assert_eq!(
        r.text().await.unwrap(),
        answer.replace("claude-sonnet-4-5", CLAUDE)
    );
    cases.record("Messages short path raw headers request and response".into());
    let info = super::object(g.get("/v1/models/all/glm-5"), 200, "three endpoints").await;
    assert_eq!(info["native_endpoints"], json!([CHAT, RESPONSES, MSG]));
    cases.record("Messages endpoint discovery".into());
    for path in [MSG, "/messages", COUNT] {
        for (request, status) in [
            (g.post(path, req).header("origin", "null"), 403),
            (
                g.post_raw(path, req)
                    .header("sec-fetch-site", "cross-site")
                    .header("content-type", "text/plain"),
                415,
            ),
        ] {
            let v = super::object(request, status, path).await;
            assert_eq!(v["type"], "error");
            cases.record(format!("Messages guard {path} {status}"));
        }
    }
    up.assert_idle();
}

pub(super) async fn shared(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let g = launch(target, up).await;
    requests::shared(&g, up, cases).await;
    selection(&g, up, cases).await;
    count(&g, up, cases).await;
    count_history(&g, up, cases).await;
    history(&g, up, cases).await;
    tools::loop_back(&g, up, cases).await;
    tools::after_call(&g, up, cases).await;
    tools::call_ids(&g, up, cases).await;
    up.assert_idle();
    drop(g);
    count_reset(target, cases).await;
}

pub(super) async fn local(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let g = launch(target, up).await;
    requests::interrupted(&g, up, cases, RESPONSES).await;
    requests::mixed_results(&g, up, cases).await;
    native(&g, up, cases).await;
    tools::local(&g, up, cases).await;
    endings::exercise(&g, up, cases).await;
    empty::exercise(&g, up, cases).await;
    up.assert_idle();
}
