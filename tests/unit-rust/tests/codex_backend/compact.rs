use super::{HeaderMap, Value, json};
use axum::http::StatusCode;
use moepie_gateway::codex::compact::*;
use moepie_protocol::quirks::codex::{self, InputMode};
fn buffer(status: u16, body: &str) -> Buffered {
    Buffered {
        status: StatusCode::from_u16(status).unwrap(),
        headers: HeaderMap::new(),
        body: body.as_bytes().to_vec(),
    }
}
fn ask() -> Ask {
    prepare(&mut HeaderMap::new(),br#"{"model":"m","prompt_cache_key":"key","input":[{"type":"message","role":"user","content":"question"},{"type":"compaction_trigger"}]}"#.to_vec(),InputMode::Summary,None,true)
}
fn event(kind: &str, body: Value) -> String {
    let mut v = body;
    v["type"] = kind.into();
    format!("event: {kind}\ndata: {v}\n\n")
}
fn expect_summary(n: Next, text: &str) -> Buffered {
    let Next::Deliver(b) = n else { panic!("{n:?}") };
    assert_eq!(b.headers["content-type"], "text/event-stream");
    assert_eq!(b.headers["cache-control"], "no-cache");
    assert_eq!(b.status, 200);
    let s = std::str::from_utf8(&b.body).unwrap();
    assert_eq!(s.matches("event: ").count(), 4);
    assert_eq!(s.matches(&codex::local_checkpoint(text)).count(), 3);
    b
}
#[test]
fn whole_and_stream() {
    let a = ask();
    let item = json!({"type":"message","content":[{"text":"one"},{"text":"two"}]});
    let object =
        json!({"id":"resp_42","status":"completed","output":[item],"usage":{"input_tokens":9}});
    let plain = expect_summary(
        a.summary(
            buffer(200, &object.to_string()),
            Attempt::Original,
            "fallback",
        )
        .unwrap(),
        "onetwo",
    );
    let s = std::str::from_utf8(&plain.body).unwrap();
    assert!(s.contains("cmp_42") && s.contains("\"input_tokens\":9"));
    let stream = event("response.created", json!({"response":{"id":"resp_42"}}))
        + &event("response.output_item.done", json!({"item":item}))
        + &event(
            "response.completed",
            json!({"response":{"output":[],"usage":{"input_tokens":9}}}),
        );
    let reply = expect_summary(
        a.summary(buffer(200, &stream), Attempt::Original, "fallback")
            .unwrap(),
        "onetwo",
    );
    assert_eq!(plain.body, reply.body);
    let raw = br#"{"output":[{"type":"message","content":[{"text":"hi"}]}]}"#;
    let r = expect_summary(
        a.summary(
            buffer(200, std::str::from_utf8(raw).unwrap()),
            Attempt::Original,
            "resp_test",
        )
        .unwrap(),
        "hi",
    );
    assert!(String::from_utf8(r.body).unwrap().contains("cmp_test"));
}
#[test]
fn complete_native_only() {
    let item = json!({"type":"compaction","encrypted_content":"token"});
    let b = buffer(200, &json!({"output":[item]}).to_string());
    let key = b.native().unwrap();
    let short = event("response.output_item.done", json!({"item":item}));
    assert_eq!(buffer(200, &short).native(), Err(Error::Short));
    let done = short
        + &event(
            "response.completed",
            json!({"response":{"status":"completed"}}),
        );
    assert_eq!(buffer(200, &done).native(), Ok(key));
    let fail = done
        + &event(
            "response.failed",
            json!({"response":{"error":{"message":"denied"}}}),
        );
    assert_eq!(
        buffer(200, &fail).native(),
        Err(Error::Failed("denied".into()))
    );
    for (wire, e) in [
        ("{", Error::Invalid),
        (r#"{"status":"in_progress"}"#, Error::Empty),
        (
            r#"{"status":"incomplete","incomplete_details":{"reason":"limit"}}"#,
            Error::Incomplete("limit".into()),
        ),
        (
            r#"{"error":{"message":"bad"}}"#,
            Error::Failed("bad".into()),
        ),
        (
            r#"{"output":[{"type":"compaction","encrypted_content":"magpie1:abc"}]}"#,
            Error::NoCheckpoint,
        ),
    ] {
        assert_eq!(buffer(200, wire).native(), Err(e));
    }
    assert_eq!(
        buffer(403, r#"{"error":{"message":"blocked"}}"#).native(),
        Err(Error::Failed("blocked".into()))
    );
}
#[test]
fn last_checkpoint_across_both_sources() {
    let old = json!({"type":"compaction","encrypted_content":"old"});
    let new = json!({"type":"compaction_summary","encrypted_content":"new"});
    let key = buffer(200, &json!({"output":[new]}).to_string())
        .native()
        .unwrap();
    let done = |item| event("response.output_item.done", json!({"item":item}));
    let end = |output| event("response.completed", json!({"response":{"output":output}}));
    for item in [json!({"type":"reasoning"}), old.clone()] {
        let stream = done(item) + &end(json!([old,new,{"type":"message"}]));
        assert_eq!(buffer(200, &stream).native(), Ok(key));
    }
    for (kind, response, expected) in [
        (
            "response.incomplete",
            json!({"incomplete_details":{"reason":"limit"}}),
            Error::Incomplete("limit".into()),
        ),
        (
            "response.completed",
            json!({"status":"failed"}),
            Error::Empty,
        ),
    ] {
        let stream = done(new.clone()) + &event(kind, json!({"response":response}));
        assert_eq!(buffer(200, &stream).native(), Err(expected));
    }
    let stream = done(new) + &end(json!([{"type":"reasoning"}]));
    assert_eq!(buffer(200, &stream).native(), Ok(key));
    let stream = done(json!({"type":"message","content":[{"text":"first"}]}))
        + &end(json!([{"type":"message","content":[{"text":"second"}]}]));
    expect_summary(
        ask()
            .summary(buffer(200, &stream), Attempt::Original, "id")
            .unwrap(),
        "first",
    );
}
#[test]
fn plain_error_body() {
    for body in [
        "upstream unavailable",
        "<html><title>upstream unavailable</title></html>",
    ] {
        assert!(
            matches!(buffer(502,body).native(),Err(Error::Failed(s)) if s.contains("upstream unavailable"))
        );
    }
}
#[test]
fn short_plain_reply_falls_back_locally() {
    let run = |code| {
        ask()
            .summary(
                buffer(code, "upstream: the reply ended before it was complete\n"),
                Attempt::Original,
                "id",
            )
            .unwrap()
    };
    let Next::Deliver(b) = run(502) else {
        panic!("missing local summary")
    };
    assert_eq!(b.status, 200);
    assert!(String::from_utf8(b.body).unwrap().contains("magpie1:"));
    assert!(matches!(run(500), Next::Refused(_)));
}
#[test]
fn empty_error_shapes() {
    for error in [json!({}), json!(""), json!(false), json!({"message":""})] {
        let body = json!({"error":error,"output":[{"type":"message","content":[{"text":"ok"}]}]})
            .to_string();
        expect_summary(
            ask()
                .summary(buffer(200, &body), Attempt::Original, "id")
                .unwrap(),
            "ok",
        );
    }
    assert_eq!(
        buffer(200, r#"{"status":"failed","error":{}}"#).native(),
        Err(Error::Failed("the model failed".into()))
    );
}
#[test]
fn whole_unfinished_is_not_a_cut_stream() {
    for status in ["in_progress", "cancelled"] {
        for output in [
            json!([]),
            json!([{"type":"message","content":[{"text":"partial"}]},{"type":"compaction","encrypted_content":"partial"}]),
        ] {
            let body = json!({"status":status,"output":output}).to_string();
            assert_eq!(buffer(200, &body).native(), Err(Error::Empty));
            assert!(matches!(
                ask().summary(buffer(200, &body), Attempt::Original, "id"),
                Ok(Next::Failed(Error::Empty))
            ));
        }
    }
}
#[tokio::test]
async fn native_limit() {
    for (mode, limit) in [
        (InputMode::Native, 64 << 20),
        (InputMode::Own, 64 << 20),
        (InputMode::Summary, 32 << 20),
    ] {
        for size in [limit, limit + 1] {
            let r = axum::http::Response::new(reqwest::Body::from(vec![0; size]));
            let got = collect(r.into(), mode).await.map(|b| b.body.len());
            assert_eq!(
                got,
                if size == limit {
                    Ok(size)
                } else {
                    Err(Error::Limit)
                }
            );
        }
    }
}
#[tokio::test]
async fn stage_loopback_and_cut() {
    use axum::{Router, routing::post};
    use futures_util::stream;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/compact",
        post(|| async {
            axum::Json(json!({"output":[{"type":"compaction","encrypted_content":"token"}]}))
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let r = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("http://{at}/compact"))
        .send()
        .await
        .unwrap();
    let b = collect(r, InputMode::Native).await.unwrap();
    server.abort();
    assert_eq!(b.headers["content-type"], "application/json");
    assert_eq!(
        b.native(),
        buffer(
            200,
            r#"{"output":[{"type":"compaction","encrypted_content":"token"}]}"#
        )
        .native()
    );
    let stream = stream::iter([Ok("{\"output\":[]}"), Err(std::io::Error::other("cut"))]);
    let r = axum::http::Response::new(reqwest::Body::wrap_stream(stream));
    assert_eq!(
        collect(r.into(), InputMode::Summary).await.unwrap_err(),
        Error::Read
    );
}
#[test]
fn decisions() {
    let a = ask();
    let run = |code, msg: &str, attempt| {
        a.summary(
            buffer(code, &json!({"error":{"message":msg}}).to_string()),
            attempt,
            "id",
        )
        .unwrap()
    };
    let refusal = buffer(
        503,
        r#"{"error":{"code":"unavailable","message":"retry later","detail":"response protection is unavailable"}}"#,
    );
    assert!(matches!(
        a.summary(refusal, Attempt::Original, "id"),
        Ok(Next::Retry(Attempt::Plain, _))
    ));
    for (code, msg) in [
        (404, "missing"),
        (405, "method"),
        (413, "large"),
        (501, "missing"),
        (400, "prompt is too long"),
        (422, "context_length_exceeded"),
        (400, "item with id 'rs_42' not found"),
        (400, "unsupported_input_item"),
        (502, "unknown item type"),
        (422, "Upstream Request Failed"),
        (503, "response protection is unavailable"),
        (200, "unknown item type"),
        (200, "response protection is unavailable"),
    ] {
        let n = run(code, msg, Attempt::Original);
        let Next::Retry(Attempt::Plain, b) = n else {
            panic!("{code} {msg} {n:?}")
        };
        assert_eq!(b, codex::plain_compact(a.input.body.clone()).unwrap());
    }
    for (code, msg) in [
        (401, "upstream request failed"),
        (403, "upstream request failed"),
        (429, "upstream request failed"),
        (500, "upstream request failed"),
        (400, "item with id 123 not found"),
        (400, "max_tokens prompt is too long"),
        (400, "item with id rs_42"),
        (429, "prompt is too long"),
        (500, "unknown item type"),
    ] {
        let Next::Refused(r) = run(code, msg, Attempt::Original) else {
            panic!("{code} {msg}")
        };
        assert_eq!(r.status.as_u16(), code);
    }
    assert!(matches!(
        run(
            502,
            "the reply ended before it was complete",
            Attempt::Original
        ),
        Next::Deliver(_)
    ));
    assert!(matches!(run(400, "bad", Attempt::Plain), Next::Deliver(_)));
    let run = |b: &str, attempt| a.summary(buffer(200, b), attempt, "id").unwrap();
    assert!(matches!(run("", Attempt::Original), Next::Deliver(_)));
    assert!(matches!(
        run("{}", Attempt::Original),
        Next::Failed(Error::Empty)
    ));
    assert!(matches!(
        run("{", Attempt::Original),
        Next::Failed(Error::Invalid)
    ));
    assert!(matches!(
        run(r#"{"status":"incomplete"}"#, Attempt::Plain),
        Next::Failed(Error::Incomplete(_))
    ));
    let tool = r#"{"output":[{"type":"function_call","name":"test"}]}"#;
    assert!(matches!(
        run(tool, Attempt::Original),
        Next::Retry(Attempt::ToolRetry, _)
    ));
    assert!(matches!(run(tool, Attempt::ToolRetry), Next::Deliver(_)));
}
#[test]
fn oldest_eviction_only_for_insert() {
    let mut guard = Failures::default();
    let mut a = ask();
    for _ in 0..3 {
        guard.record(&a, 500, 0);
    }
    let mut b = ask();
    for i in 1..4096 {
        b.key = Some(i.to_string());
        guard.record(&b, 500, 1);
    }
    guard.record(&b, 500, 2);
    assert!(guard.held(&a, 3));
    b.key = Some("extra".into());
    guard.record(&b, 500, 3);
    assert!(!guard.held(&a, 4));
    a.key = Some("4095".into());
    guard.record(&a, 500, 4);
    assert!(guard.held(&a, 4));
}
#[test]
fn local_turn_and_hold() {
    let mut a = ask();
    assert_eq!(a.key.as_deref(), Some("m\0key"));
    let mut h = HeaderMap::new();
    h.insert(
        "x-codex-turn-metadata",
        r#"{"compaction":{"implementation":"local","reason":"model_downshift"}}"#
            .parse()
            .unwrap(),
    );
    let b = br#"{"input":[{"type":"compaction_trigger"}]}"#;
    let q = prepare(&mut h, b.to_vec(), InputMode::Summary, None, false);
    assert!(
        q.previous
            && h["x-codex-turn-metadata"]
                .to_str()
                .unwrap()
                .contains("responses")
    );
    let native = prepare(&mut h, b.to_vec(), InputMode::Native, None, true);
    assert!(!native.previous && !native.input.compact);
    assert_eq!(native.input.body, b);
    let mut guard = Failures::default();
    for status in [401, 403, 500, 500] {
        guard.record(&a, status, 0);
    }
    assert!(!guard.held(&a, 0));
    guard.record(&a, 500, 0);
    assert!(guard.held(&a, 299_999));
    assert!(!guard.held(&a, 300_000));
    a.previous = true;
    assert!(!guard.held(&a, 1));
    assert!(matches!(
        a.summary(buffer(400, "{}"), Attempt::Original, "id")
            .unwrap(),
        Next::Deliver(_)
    ));
    a.previous = false;
    guard.record(&a, 200, 1);
    assert!(!guard.held(&a, 1));
    for _ in 0..3 {
        guard.record(&q, 500, 1);
    }
    assert!(!guard.held(&q, 1));
}
