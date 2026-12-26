//! Shared checks plus suites for the reference and development CLIs.
mod baseline;
mod catalog;
mod own;
mod relay;
mod support;
mod translation;

use reqwest::{Method, RequestBuilder, Response};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use std::collections::BTreeSet;
use support::{
    Gateway, Target,
    upstream::{self, Upstream},
};

const CHAT: &str = "/v1/chat/completions";
const REQUEST: &str = r#"{"model":"fake/m1","messages":[{"role":"user","content":"hi"}]}"#;
const REPLY: &[u8] = include_bytes!("../../fixtures/gateway-0.1.17/chat.json");
const STREAM: &[u8] = include_bytes!("../../fixtures/gateway-0.1.17/chat.sse");

#[derive(Default)]
struct Cases(BTreeSet<String>);

impl Cases {
    fn record(&mut self, name: String) {
        assert!(self.0.insert(name.clone()), "duplicate scenario {name}");
        eprintln!("  ok {name}");
    }
}

async fn expect(request: RequestBuilder, code: u16, case: &str) -> Response {
    let reply = request.send().await.unwrap();
    assert_eq!(reply.status(), code, "{case}");
    reply
}

async fn object(request: RequestBuilder, code: u16, case: &str) -> Value {
    let reply = expect(request, code, case).await;
    assert!(
        reply.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );
    reply.json().await.unwrap()
}

async fn discovery(g: &Gateway, cases: &mut Cases) {
    for path in ["/", "/v1", "/v1/", "/api/hello"] {
        let info = object(g.get(path), 200, path).await;
        assert_eq!(info["name"], "magpie");
        assert!(!info["version"].as_str().unwrap().is_empty());
        if path != "/api/hello" {
            assert_eq!(info["models"], 1);
            assert!(info["apis"].as_array().unwrap().contains(&json!(CHAT)));
        }
        cases.record(format!("gateway identity {path}"));
    }
    for path in ["/v1/models", "/models"] {
        let list = object(g.get(path), 200, path).await;
        assert_eq!(list["object"], "list");
        assert_eq!(list["has_more"], false);
        assert_eq!(list["data"].as_array().unwrap().len(), 1);
        assert_eq!(list["data"][0]["id"], "fake/m1");
        assert_eq!(list["data"][0]["display_name"], "m1");
        assert_eq!(list["data"][0]["owned_by"], "fake");
        assert!(!list.to_string().contains("provider-test"));
        cases.record(format!("model catalog {path}"));
    }
    let model = object(g.get("/v1/models/fake/m1"), 200, "lookup").await;
    assert_eq!(model["object"], "model");
    assert_eq!(model["id"], "fake/m1");
    assert_eq!(model["native_endpoints"], json!([CHAT]));
    cases.record("qualified model lookup".into());
    for path in ["/v1/models/nope", "/unknown", CHAT] {
        let missing = object(g.get(path), 404, path).await;
        assert_eq!(missing["error"]["type"], "not_found_error");
        cases.record(format!("unknown GET {path}"));
    }
}

async fn rejected(g: &Gateway, cases: &mut Cases) {
    for (body, code, kind) in [
        ("{", 400, "invalid_request_error"),
        ("{}", 400, "invalid_request_error"),
        (r#"{"model":"   "}"#, 400, "invalid_request_error"),
        (r#"{"model":42}"#, 400, "invalid_request_error"),
        (r#"{"model":"nope","messages":[]}"#, 404, "not_found_error"),
    ] {
        let error = object(g.post(CHAT, body), code, body).await;
        assert_eq!(error["error"]["type"], kind);
        assert!(!error["error"]["message"].as_str().unwrap().is_empty());
        cases.record(format!("invalid Chat input {body}"));
    }
    for origin in [
        "null",
        "https://example.invalid",
        "https://evil.localhost",
        "https://a.b.localhost:9443",
    ] {
        let r = expect(
            g.post(CHAT, REQUEST)
                .header("origin", origin)
                .bearer_auth("magpie"),
            403,
            origin,
        )
        .await;
        assert!(!r.headers().contains_key("access-control-allow-origin"));
        cases.record(format!("deny Chat origin {origin}"));
    }
    expect(
        g.get("/models")
            .header("host", "rebound.invalid")
            .header("sec-fetch-site", "same-origin"),
        403,
        "rebound host",
    )
    .await;
    cases.record("rebound host".into());
    for header in [
        "forwarded",
        "x-forwarded-for",
        "x-real-ip",
        "cf-connecting-ip",
        "true-client-ip",
        "tailscale-user-login",
    ] {
        expect(g.get("/v1/models").header(header, "192.0.2.1"), 403, header).await;
        cases.record(format!("reject forwarded header {header}"));
    }
    for origin in [
        "http://localhost:3430",
        "http://127.0.0.1:1234",
        "https://[::1]:3430",
    ] {
        expect(g.get("/models").header("origin", origin), 200, origin).await;
        cases.record(format!("allow local origin {origin}"));
    }
    // Include the fallback and the wrong method, exercising layer ordering.
    for path in [
        "/",
        "/v1/",
        "/api/hello",
        "/v1/models",
        "/models",
        "/v1/models/fake/m1",
        CHAT,
        "/unknown",
    ] {
        expect(
            g.get(path).header("origin", "https://example.invalid"),
            403,
            path,
        )
        .await;
        cases.record(format!("guard before routing GET {path}"));
    }
}

// RawValue keeps whitespace and number spelling in the fixture significant.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatFixtures<'a> {
    #[serde(borrow)]
    mock_upstream_response: &'a RawValue,
    #[serde(borrow)]
    cases: Vec<ChatCase<'a>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChatCase<'a> {
    name: &'a str,
    path: &'a str,
    #[serde(borrow)]
    request: &'a RawValue,
    #[serde(borrow)]
    expected_upstream: &'a RawValue,
    expected_client_response: Expected,
}

#[derive(Deserialize)]
enum Expected {
    #[serde(rename = "chat.json")]
    Captured,
    #[serde(rename = "unchanged")]
    Unchanged,
}

async fn chat(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let fixtures: ChatFixtures<'static> = serde_json::from_str(include_str!(
        "../../fixtures/gateway-0.1.17/chat-cases.json"
    ))
    .unwrap();
    let mock = fixtures.mock_upstream_response.get();
    assert!(!fixtures.cases.is_empty());
    for case in fixtures.cases {
        let request = g
            .post(case.path, case.request.get())
            .bearer_auth("magpie-test")
            .header("x-magpie-work-dir", "private")
            .header("cookie", "private=1");
        let (call, reply) = up.exchange(request, upstream::json_reply(mock)).await;
        assert_eq!(call.method, Method::POST);
        assert_eq!(call.uri, CHAT);
        assert_eq!(call.headers["authorization"], "Bearer provider-test");
        assert!(!call.headers.contains_key("cookie"));
        assert!(!call.headers.contains_key("x-magpie-work-dir"));
        assert_eq!(call.body, case.expected_upstream.get(), "{}", case.name);
        assert_eq!(reply.status(), 200, "{}", case.name);
        let expected = match case.expected_client_response {
            Expected::Captured => REPLY,
            Expected::Unchanged => mock.as_bytes(),
        };
        assert_eq!(&reply.bytes().await.unwrap()[..], expected, "{}", case.name);
        cases.record(format!("Chat fixture {}", case.name));
    }
}

const STREAM_REQUEST: &str =
    r#"{"model":"fake/m1","messages":[{"role":"user","content":"hi"}],"stream":true}"#;

async fn streaming(g: &Gateway, up: &mut Upstream) {
    let body = STREAM_REQUEST;
    let (response, finish) = upstream::stream_reply();
    let (call, mut reply) = up.exchange(g.post(CHAT, body), response).await;
    assert_eq!(call.body, body.replace("fake/m1", "m1"));
    assert_eq!(reply.status(), 200);
    assert!(
        reply.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    // Hold the final event until the client has a complete first event. A
    // buffering proxy can't pass even if its final byte string is identical.
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\n\n") {
        bytes.extend(reply.chunk().await.unwrap().expect("first SSE event"));
        assert!(bytes.len() <= STREAM.len());
    }
    assert_eq!(
        bytes,
        STREAM.strip_suffix(upstream::END.as_bytes()).unwrap()
    );
    finish.send(Ok(upstream::END)).await.unwrap();
    drop(finish);
    bytes.extend(reply.bytes().await.unwrap());
    assert_eq!(bytes, STREAM);
}

// These are deliberate 0.2.0 limits. They aren't assertions about 0.1.17.
async fn local_only(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    use std::time::Duration;
    use tokio::time::timeout;

    for path in ["/api/providers", "/api/login/switch"] {
        expect(g.get(path), 404, path).await;
        cases.record(format!("unmounted GET {path}"));
    }
    expect(g.get("/me"), 200, "/me").await;
    cases.record("GET /me".into());
    for origin in [
        "http://localhost@host.invalid",
        "http://localhost:99999",
        "http://127.0.0.1/extra",
    ] {
        expect(g.post(CHAT, REQUEST).header("origin", origin), 403, origin).await;
        cases.record(format!("malformed origin {origin}"));
    }
    expect(
        g.get("/models")
            .header("origin", "http://localhost")
            .header("origin", "null"),
        403,
        "multiple origins",
    )
    .await;
    cases.record("multiple origins".into());
    let local = Some(("origin", "http://localhost:3430"));
    let fetch = Some(("sec-fetch-site", "cross-site"));
    for (path, source, types) in [
        (CHAT, local, &["text/plain;charset=UTF-8"][..]),
        (
            "/chat/completions",
            local,
            &["application/x-www-form-urlencoded"],
        ),
        (CHAT, local, &[]),
        (CHAT, local, &["application/json", "text/plain"]),
        (CHAT, fetch, &[]),
        (CHAT, fetch, &["text/plain"]),
        (CHAT, None, &["application/json", "text/plain"]),
        (CHAT, None, &["application/octet-stream"]),
    ] {
        let mut request = g.post_raw(path, REQUEST);
        if let Some((name, value)) = source {
            request = request.header(name, value);
        }
        for mime in types {
            request = request.header("content-type", *mime);
        }
        let label = format!("reject Chat media type {types:?} from {source:?}");
        tokio::select! {
            reply = object(request, 415, &label) => assert_eq!(reply["error"]["type"], "invalid_request_error"),
            _ = up.answer(upstream::json_reply("{}")) => panic!("{label} reached the provider"),
        }
        cases.record(label);
    }
    expect(
        g.post_raw(CHAT, "model=fake%2Fm1")
            .header("content-type", "application/x-www-form-urlencoded"),
        400,
        "form fields are not JSON",
    )
    .await;
    cases.record("reject actual form data".into());
    up.assert_idle();
    let (response, events) = upstream::stream_reply();
    let (_, mut reply) = up.exchange(g.post(CHAT, STREAM_REQUEST), response).await;
    assert!(reply.chunk().await.unwrap().is_some());
    drop(reply);
    timeout(Duration::from_secs(5), events.closed())
        .await
        .expect("upstream still open after cancellation");
    cases.record("cancel Chat stream".into());
}

fn hostile(up: &Upstream, status: u16, mime: &str) -> axum::response::Response {
    axum::response::Response::builder()
        .status(status)
        .header("content-type", mime)
        .header("retry-after", "120")
        .header("location", format!("{}/redirected", up.url))
        .header("set-cookie", "session=private")
        .body(axum::body::Body::from("provider-test"))
        .unwrap()
}
async fn filtered(reply: reqwest::Response, expected: u16) {
    assert_eq!(reply.status(), expected);
    assert!(!reply.headers().contains_key("set-cookie"));
    assert!(!reply.headers().contains_key("location"));
    let error: Value = reply.json().await.unwrap();
    assert!(error["error"]["message"].is_string());
    assert!(!error.to_string().contains("provider-test"));
}
// The named reset is past the patience window, so these are not asked again.
// A rate limit then rests the model, hence last and on a gateway of its own.
async fn filter_errors(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for (status, mime, expected) in [
        (200, "text/html", 502),
        (401, "application/json", 401),
        (503, "application/json", 503),
        (429, "application/json", 429),
    ] {
        let response = hostile(up, status, mime);
        let (_, reply) = up.exchange(g.post(CHAT, REQUEST), response).await;
        up.assert_idle();
        filtered(reply, expected).await;
        cases.record(format!("filter upstream response {status} {mime}"));
    }
}

/// A redirect reads as a passing 502 whatever its headers say. Both versions
/// ask twice more, then four rounds, over about 33 s.
#[tokio::test]
async fn redirects_are_retried_in_place_and_stay_private() {
    use std::time::Duration;
    let target = Target::selected();
    if target.legacy {
        return;
    }
    let mut up = Upstream::start().await;
    let g = target.start(&up.url).await;
    let request = g
        .post(CHAT, REQUEST)
        .timeout(Duration::from_secs(60))
        .send();
    let mut request = std::pin::pin!(request);
    let mut asked = 0;
    let reply = loop {
        tokio::select! {
            reply = &mut request => break reply.unwrap(),
            call = up.calls.recv() => {
                let (call, answer) = call.unwrap();
                assert_eq!(call.uri, CHAT, "followed a redirect");
                asked += 1;
                answer.send(hostile(&up, 302, "application/json")).unwrap();
            }
        }
    };
    assert_eq!(asked, 7);
    filtered(reply, 502).await;
    drop(g);
    up.stop().await;
}

#[tokio::test]
async fn gateway_contract() {
    let target = Target::selected();
    let mut cases = Cases::default();
    baseline::waiting(&target, &mut cases).await;
    let mut upstream = Upstream::start().await;
    let gateway = target.start(&upstream.url).await;
    let address = gateway.address().to_owned();
    target.check_health(&address, true).await;
    cases.record("healthcheck while running".into());
    discovery(&gateway, &mut cases).await;
    rejected(&gateway, &mut cases).await;
    upstream.assert_idle();
    chat(&gateway, &mut upstream, &mut cases).await;
    streaming(&gateway, &mut upstream).await;
    cases.record("stream Chat before upstream EOF".into());
    relay::cli_requests(&gateway, &mut upstream, &mut cases).await;
    relay::json_replies(&gateway, &mut upstream, &mut cases).await;
    relay::context_error(&gateway, &mut upstream, &mut cases).await;
    let mut local = Cases::default();
    if !target.legacy {
        relay::unknown_content(&gateway, &mut upstream, &mut local).await;
        // The overload diagnostic leaves the fake model cooling. Keep it
        // independent of all later requests, including the shutdown stream.
        let diagnostics = target.start(&upstream.url).await;
        relay::diagnostics(&diagnostics, &mut upstream, &mut local).await;
        drop(diagnostics);
        let errors = target.start(&upstream.url).await;
        filter_errors(&errors, &mut upstream, &mut local).await;
        drop(errors);
        local_only(&gateway, &mut upstream, &mut local).await;
        target.check_invalid_config().await;
        local.record("reject invalid catalog".into());
    }
    #[cfg(unix)]
    if !target.legacy {
        let mut gateway = gateway;
        let (response, events) = upstream::stream_reply();
        let (_, mut reply) = upstream
            .exchange(gateway.post(CHAT, STREAM_REQUEST), response)
            .await;
        assert!(reply.chunk().await.unwrap().is_some());
        gateway.terminate().await;
        tokio::time::timeout(std::time::Duration::from_secs(2), events.closed())
            .await
            .expect("upstream connection survived shutdown");
        local.record("SIGTERM with unfinished SSE".into());
    } else {
        drop(gateway);
    }
    #[cfg(not(unix))]
    drop(gateway);
    target.check_health(&address, false).await;
    cases.record("healthcheck after shutdown".into());
    baseline::shared(&target, &mut upstream, &mut cases).await;
    translation::shared(&target, &mut upstream, &mut cases).await;
    catalog::shared(&target, &upstream.url, &mut cases).await;
    let shared = cases.0.len();
    assert_eq!(shared, 409);
    if target.legacy {
        baseline::run(&target, &mut upstream, &mut cases).await;
        let total = cases.0.len();
        eprintln!(
            "0.1.17: {shared} shared + {} reference = {total} scenarios",
            total - shared
        );
        assert_eq!(total - shared, 80);
    } else {
        translation::exercise(&target, &mut upstream, &mut local).await;
        eprintln!(
            "workspace: {shared} shared + {} local scenarios",
            local.0.len()
        );
    }
    upstream.stop().await;
}
