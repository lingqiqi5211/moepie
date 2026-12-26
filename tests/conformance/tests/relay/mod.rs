//! Chat compatibility beyond the happy-path byte fixtures.
use axum::{body::Body, response::Response};
use serde_json::{Value, json};

use super::{CHAT, Cases, Gateway, REQUEST, Upstream};

pub async fn cli_requests(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for (path, mime) in [
        (CHAT, None),
        (
            "/chat/completions",
            Some("application/x-www-form-urlencoded"),
        ),
        (CHAT, Some("text/plain; charset=utf-8")),
    ] {
        let mut request = g.post_raw(path, REQUEST);
        if let Some(value) = mime {
            request = request.header("content-type", value);
        }
        let response = super::upstream::json_reply(r#"{"model":"m1","choices":[]}"#);
        let (call, reply) = up.exchange(request, response).await;
        assert_eq!(reply.status(), 200);
        assert_eq!(call.uri, CHAT);
        assert_eq!(call.body, REQUEST.replace("fake/m1", "m1"));
        assert_eq!(reply.json::<Value>().await.unwrap()["model"], "fake/m1");
        cases.record(format!("CLI JSON with media type {mime:?}"));
    }
}

pub async fn context_error(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let body = json!({"error": {
        "code":"context_length_exceeded", "type":"invalid_request_error",
        "message":"Shorten the conversation", "param":"input"
    }});
    let response = Response::builder()
        .status(400)
        .header("content-type", "application/json")
        .header("retry-after", "7")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (_, reply) = up.exchange(g.post(CHAT, REQUEST), response).await;
    assert_eq!(reply.status(), 400);
    assert_eq!(reply.headers()["retry-after"], "7");
    let error = &reply.json::<Value>().await.unwrap()["error"];
    for field in ["type", "code", "param"] {
        assert_eq!(error[field], body["error"][field]);
    }
    // The reference prefixes the message with the provider display name.
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .ends_with("Shorten the conversation")
    );
    cases.record("context length error and retry delay".into());
}

pub async fn json_replies(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let body = format!(
        r#"{{"choices":[{{"message":{{"role":"assistant","content":"{}"}}}}],"model":"m1"}}"#,
        "x".repeat(96 * 1024)
    );
    let response = Response::builder()
        .header("content-type", "application/json")
        .body(Body::from(body.clone()))
        .unwrap();
    let (_, reply) = up.exchange(g.post(CHAT, REQUEST), response).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(
        reply.text().await.unwrap(),
        body.replace("\"m1\"", "\"fake/m1\"")
    );
    cases.record("late model after 96 KiB of content".into());
    let response = Response::new(Body::from(" \n{\"model\":\"m1\",\"choices\":[]}"));
    let (_, reply) = up.exchange(g.post(CHAT, REQUEST), response).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.json::<Value>().await.unwrap()["choices"], json!([]));
    cases.record("JSON reply without a media type".into());
}

pub async fn unknown_content(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    // An untyped data: prefix is a valid SSE reply, covered by the shared suite.
    for body in ["", "  <html>not JSON</html>", "database: {}\n\n"] {
        let response = Response::new(Body::from(body));
        let (_, reply) = up.exchange(g.post(CHAT, REQUEST), response).await;
        assert_eq!(reply.status(), 502);
        cases.record(format!("untyped non-JSON reply {body:?}"));
    }
}

pub async fn diagnostics(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let date = "Wed, 21 Oct 2015 07:28:00 GMT";
    let error = r#"{"error":{"message":"quota exceeded for prov\u0069der-test","type":"rate_limit_error","code":101,"param":"provider-test","debug":"private"},"headers":{"cookie":"private"}}"#;
    for (status, mime, body, retry) in [
        (429, "application/json", error.to_owned(), date),
        (503, "text/plain", "temporarily unavailable".into(), "1"),
        (
            400,
            "application/json",
            r#"{"error":{"message":"Authorization: Bearer private","code":"bad_request"}}"#.into(),
            "provider-test",
        ),
        (502, "text/plain", "private".repeat(10_000), "invalid"),
    ] {
        let response = || {
            Response::builder()
                .status(status)
                .header("content-type", mime)
                .header("retry-after", retry)
                .header("set-cookie", "private")
                .body(Body::from(body.clone()))
                .unwrap()
        };
        // The only provider left is asked twice more after a passing failure.
        let (_, reply) = if status >= 500 {
            up.sequence(g.post(CHAT, REQUEST), [response(), response(), response()])
                .await
        } else {
            up.sequence(g.post(CHAT, REQUEST), [response()]).await
        };
        up.assert_idle();
        assert_eq!(reply.status(), status);
        assert!(!reply.headers().contains_key("set-cookie"));
        let delay = reply
            .headers()
            .get("retry-after")
            .map(|h| h.to_str().unwrap());
        assert_eq!(delay, matches!(status, 429 | 503).then_some(retry));
        let body = reply.json::<Value>().await.unwrap();
        let detail = &body["error"];
        assert!(!body.to_string().contains("provider-test"));
        assert!(!body.to_string().contains("private"));
        match status {
            429 => {
                assert!(
                    detail["message"]
                        .as_str()
                        .unwrap()
                        .contains("quota exceeded")
                );
                assert_eq!(detail["code"], "101");
            }
            503 => assert_eq!(detail["message"], "temporarily unavailable"),
            400 => assert_eq!(detail["code"], "bad_request"),
            _ => assert_eq!(detail["message"], "provider rejected the request"),
        }
        cases.record(format!("safe provider diagnostics {status}"));
    }

    for (message, expected) in [
        ("disk-full on worker", "disk-full on worker"),
        (
            "x-api-key header is required",
            "x-api-key header is required",
        ),
        (
            "模型 (sk-proj-fake_12345) and SK-987654321 rejected.",
            "模型 ([redacted]) and [redacted] rejected.",
        ),
        (
            "Invalid x-api-key: abc123, please retry",
            "Invalid x-api-key: [redacted], please retry",
        ),
        (
            "api-key=provider-test and sk-short",
            "api-key=[redacted] and sk-short",
        ),
        (
            "Bad Authorization: Bearer fake-token, retry",
            "Bad Authorization: Bearer [redacted], retry",
        ),
        (
            "Bad Authorization: Basic\tfake-token, retry",
            "Bad Authorization: Basic\t[redacted], retry",
        ),
        (
            "Authorization: Digest username=private, response=private",
            "provider rejected the request",
        ),
        (
            r#"bad {"x-api-key":"abc secret"} supplied"#,
            r#"bad {"x-api-key":"[redacted]"} supplied"#,
        ),
        (
            "Model task-router-7b is overloaded",
            "Model task-router-7b is overloaded",
        ),
    ] {
        let mut response = Response::builder()
            .status(400)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"error": {"message": message}}).to_string(),
            ))
            .unwrap();
        // The peer has only one reply. Give an overloaded model a real
        // reset outside the default patience window so its error is final.
        if message.ends_with("is overloaded") {
            response
                .headers_mut()
                .insert("retry-after", "120".parse().unwrap());
        }
        let (_, reply) = up.exchange(g.post(CHAT, REQUEST), response).await;
        assert_eq!(reply.status(), 400);
        assert_eq!(
            reply.json::<Value>().await.unwrap()["error"]["message"],
            expected
        );
        cases.record(format!("diagnostic text {expected}"));
    }
}
