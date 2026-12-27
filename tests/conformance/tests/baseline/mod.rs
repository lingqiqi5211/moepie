//! 0.1.17 behavior to port. Move each group into the shared run as its routes land.
use axum::{body::Body, response::Response};
use serde_json::{Value, json};

use super::{CHAT, Cases, Gateway, Target, Upstream, expect, object};

mod content;
mod ledger;
mod policy;
mod protocols;
mod socket;
mod vendors;
mod wait;
pub(super) use wait::waiting;
mod written;

fn reply(status: u16, mime: &str, data: impl Into<Body>) -> Response {
    Response::builder()
        .status(status)
        .header("content-type", mime)
        .body(data.into())
        .unwrap()
}

fn catalog(url: &str) -> Value {
    json!([
        {"id":"chat", "name":"Chat", "key":"provider-chat", "models":["m1"], "chat":format!("{url}/v1")},
        {"id":"responses", "name":"Responses", "key":"provider-responses", "models":["m1"], "responses":format!("{url}/v1")},
        {"id":"anthropic", "name":"Anthropic", "key":"provider-anthropic", "models":["m1"], "anthropic":url},
        {"id":"gen", "name":"Gen", "key":"provider-gemini", "models":["m1"], "gemini":format!("{url}/v1beta")}
    ])
}

pub(super) async fn shared(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let g = target.launch(catalog(&up.url), None, false).await;
    listed(&g, cases).await;
    gemini_validation(&g, cases).await;
    responses_validation(&g, cases).await;
    messages_validation(&g, cases).await;
    protocols::matrix(&g, up, cases).await;
    content::shared(&g, up, cases).await;
    written::shared(&g, up, cases).await;
    socket::responses(&g, up, cases).await;
    drop(g);
    policy::headers(target, up, cases).await;
    vendors::coding(target, up, cases).await;
    up.assert_idle();
}

pub(super) async fn run(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let g = target.launch(catalog(&up.url), None, false).await;
    discovery(&g, cases).await;
    validation(&g, cases).await;
    up.assert_idle();
    protocols::ollama(&g, up, cases).await;
    drop(g);
    vendors::exercise(target, up, cases).await;
    policy::exercise(target, up, cases).await;
    web(target, up, cases).await;
}

async fn listed(g: &Gateway, cases: &mut Cases) {
    let path = "/v1/models?format=text";
    let text = expect(g.get(path), 200, path).await.text().await.unwrap();
    assert_eq!(
        text.lines().collect::<Vec<_>>(),
        [
            "auto/m1",
            "chat/m1",
            "responses/m1",
            "anthropic/m1",
            "gen/m1"
        ]
    );
    cases.record("catalog: plain text with auto group".into());
}

async fn discovery(g: &Gateway, cases: &mut Cases) {
    for (path, pointer, expected) in [
        ("/v1/codex/models", "/models/0/slug", json!("auto/m1")),
        ("/muse-code/models", "/data/0/id", json!("auto/m1")),
        ("/api/version", "/version", json!("0.12.6")),
        ("/api/tags", "/models/0/details/family", json!("magpie")),
        ("/v1/magpie/quotas", "/data", json!([])),
        ("/v1/magpie/quotas/cards", "/data", json!([])),
        ("/v1/magpie/quotas/history", "/data", json!([])),
        ("/v1/magpie/route?session=gone", "/route", Value::Null),
        ("/v1/magpie/usage?period=7d", "/period", json!("7d")),
        ("/v1/magpie/usage?period=bad", "/period", json!("30d")),
        ("/v1/magpie/usage/requests?period=today", "/rows", json!([])),
        ("/v1/magpie/concurrency", "/requests", json!(0)),
        ("/v1/magpie/limit", "/limited", json!(false)),
        ("/v1/magpie/keys", "/keys", json!([])),
        (
            "/v1/magpie/mcp",
            "/servers/0/path",
            json!("/mcp/magpie/sessions"),
        ),
        ("/v1/magpie/browser", "/connected", json!(false)),
        ("/v1/magpie/claude-runs", "/live", json!(0)),
    ] {
        let v = object(g.get(path), 200, path).await;
        assert_eq!(v.pointer(pointer), Some(&expected), "{path}");
        assert!(!v.to_string().contains("provider-chat"));
        cases.record(format!("discover {path}"));
    }
    let route = object(
        g.get("/v1/magpie/route")
            .header("x-magpie-session", "my-session"),
        200,
        "header",
    )
    .await;
    assert_eq!(
        route,
        json!({"session":"my-session", "route":null, "seq":0})
    );
    cases.record("session header lookup".into());
    let page = expect(g.get("/me"), 200, "self-service shell").await;
    assert!(
        page.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(!page.text().await.unwrap().contains("provider-chat"));
    cases.record("public /me shell".into());
}

async fn responses_validation(g: &Gateway, cases: &mut Cases) {
    for path in ["/v1/responses", "/responses"] {
        let r = expect(g.get(path), 405, path).await;
        assert_eq!(r.headers()["allow"], "POST");
        cases.record(format!("plain GET {path}"));
        let v = object(g.post(path, "{}"), 400, path).await;
        assert_eq!(v["error"]["type"], "invalid_request_error", "{path}");
        assert!(v["error"]["message"].is_string());
        cases.record(format!("empty body {path}"));
    }
}

async fn messages_validation(g: &Gateway, cases: &mut Cases) {
    for path in ["/v1/messages", "/messages", "/v1/messages/count_tokens"] {
        let v = object(g.post(path, "{}"), 400, path).await;
        assert_eq!(v["error"]["type"], "invalid_request_error", "{path}");
        assert!(v["error"]["message"].is_string());
        assert_eq!(v["type"], "error");
        cases.record(format!("empty body {path}"));
    }
    let path = "/v1/messages/count_tokens";
    let body = json!({"model":"chat/m1","messages":[{"role":"user","content":"Say hi"}]});
    let v = object(g.post(path, &body.to_string()), 200, path).await;
    assert_eq!(v["input_tokens"], 1);
    cases.record(format!("local count {path}"));
}

async fn validation(g: &Gateway, cases: &mut Cases) {
    for path in [
        "/v1/embeddings",
        "/v1/rerank",
        "/v1/images/generations",
        "/v1/audio/transcriptions",
        "/v1/videos",
        "/v1/alpha/search",
        "/v1/systemone",
        "/v1/magpie/keys",
        "/v1/magpie/usage/requests",
    ] {
        let v = object(g.post(path, "{}"), 400, path).await;
        assert_eq!(v["error"]["type"], "invalid_request_error", "{path}");
        assert!(v["error"]["message"].is_string());
        if path.ends_with("usage/requests") {
            assert_eq!(v["error"]["param"], "rid");
        }
        cases.record(format!("empty body {path}"));
    }
    for path in ["/api/show", "/api/chat", "/api/generate"] {
        let v = object(g.post(path, "{}"), 400, path).await;
        assert_eq!(v["error"], "model is required");
        cases.record(format!("missing Ollama model {path}"));
    }
    for (path, status, kind) in [
        ("/v1/magpie/route", 400, "invalid_request_error"),
        ("/v1/magpie/me", 401, "authentication_error"),
        ("/v1/magpie/me?key=fixture", 400, "invalid_request_error"),
    ] {
        let v = object(g.get(path), status, path).await;
        assert_eq!(v["error"]["type"], kind);
        cases.record(format!("reject {path}"));
    }
}

async fn gemini_validation(g: &Gateway, cases: &mut Cases) {
    let (path, pointer, expected) = ("/v1beta/models", "/models/0/name", json!("models/auto/m1"));
    let v = object(g.get(path), 200, path).await;
    assert_eq!(v.pointer(pointer), Some(&expected), "{path}");
    assert!(!v.to_string().contains("provider-chat"));
    cases.record(format!("discover {path}"));
    for (path, status, kind) in [
        ("/v1beta/interactions", 400, "INVALID_ARGUMENT"),
        ("/v1beta/models/missing:generateContent", 404, "NOT_FOUND"),
        (
            "/v1beta/models/missing:streamGenerateContent",
            404,
            "NOT_FOUND",
        ),
    ] {
        let v = object(g.post(path, "{}"), status, path).await;
        assert_eq!(v["error"]["code"], status);
        assert_eq!(v["error"]["status"], kind);
        cases.record(format!("google error {path}"));
    }
    let path = "/v1beta/models/chat/m1:countTokens";
    let body = json!({"contents":[{"role":"user","parts":[{"text":"Say hi"}]}]});
    let v = object(g.post(path, &body.to_string()), 200, path).await;
    assert_eq!(v["totalTokens"], 1);
    cases.record(format!("local count {path}"));
}

async fn web(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let g = target.launch(catalog(&up.url), None, true).await;
    let paths = [
        "/api/providers",
        "/api/login/switch",
        "/api/login/on",
        "/api/login/off",
    ];
    for path in paths {
        expect(g.page(path), 401, path).await;
        cases.record(format!("web unsigned {path}"));
    }
    let login = expect(g.page("/?k=web-contract-fixture"), 303, "exchange").await;
    assert_eq!(login.headers()["location"], "/");
    let cookie = login.headers()["set-cookie"].to_str().unwrap();
    for token in ["HttpOnly", "SameSite=Lax", "Path=/"] {
        assert!(cookie.contains(token));
    }
    let cookie = cookie.split(';').next().unwrap();
    assert!(cookie.starts_with("magpie_web_") && cookie.ends_with("=web-contract-fixture"));
    cases.record("web key exchange".into());
    for path in paths {
        let providers = path == "/api/providers";
        let v = object(
            g.page(path).header("cookie", cookie),
            if providers { 200 } else { 400 },
            path,
        )
        .await;
        if providers {
            assert_eq!(v["providers"][0]["id"], "chat");
            assert!(!v.to_string().contains("provider-chat"));
        } else {
            assert!(v["error"].as_str().unwrap().contains("accounts are off"));
        }
        cases.record(format!("web signed, accounts off {path}"));
    }
    up.assert_idle();
}
