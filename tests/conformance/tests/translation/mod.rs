//! Real CLI, downstream HTTP client and a separately controlled upstream.
//! Sending the tail depends on receiving the first delta, never on a sleep.
use super::{CHAT, Cases, Gateway, Target, Upstream, expect, object};
use axum::{body::Body, response::Response};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::{sync::mpsc, time::timeout};
use tokio_stream::wrappers::ReceiverStream;

mod custom;
mod empty_error;
mod endings;
mod errors;
mod gemini;
mod messages;
mod written;

const RESPONSES: &str = "/v1/responses";
const R_HEAD: &str = concat!(
    "event: response.created\ndata: {\"type\":\"response.created\",\"sequence_number\":0,\"response\":{\"id\":\"resp_before\",\"created_at\":1234,\"model\":\"m\",\"status\":\"in_progress\"}}\n\n",
    "event: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"sequence_number\":3,\"output_index\":0,\"delta\":\"先到🪶\"}\r\n\r\n"
);
const R_END: &str = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n";
const C_HEAD: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"先到🪶\"}}]}\n\n";
const C_END: &str =
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

#[derive(Clone, Copy, Debug)]
enum End {
    Complete,
    Disconnect,
    CutAfterJson,
    CutAfterCompletedLine,
    Eof,
    Cancel,
}

fn stream<T: Into<axum::body::Bytes> + Send + 'static>() -> (Response, mpsc::Sender<io::Result<T>>)
{
    let (tx, rx) = mpsc::channel(8);
    let reply = Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(ReceiverStream::new(rx)))
        .unwrap();
    (reply, tx)
}

/// Check the assistant prefill on the wire, including the UTF-8 split in the first reply.
async fn continuation(up: &mut Upstream, original: &[u8], prefix: &str, answer: Option<Response>) {
    let reply = answer.unwrap_or_else(|| {
        Response::builder()
            .status(400)
            .header("content-type", "application/json")
            .body(Body::from(r#"{"type":"error","error":{"type":"invalid_request_error","message":"This model does not support assistant message prefill."}}"#))
            .unwrap()
    });
    let call = up.answer(reply).await;
    assert_eq!(call.uri, "/v1/messages");
    let body: Value = serde_json::from_slice(&call.body).unwrap();
    assert_eq!(body["stream"], true);
    let turns = body["messages"].as_array().unwrap();
    assert_eq!(turns.len(), 2, "{body}");
    assert_eq!(turns[0]["role"], "user");
    let first: Value = serde_json::from_slice(original).unwrap();
    let prompt = &first["messages"][0];
    assert_eq!(prompt["content"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(
        &turns[0], prompt,
        "continuation must preserve the cached prompt"
    );
    assert_eq!(
        turns[1],
        json!({"role":"assistant","content":[{"type":"text","text":prefix}]})
    );
}

fn request(path: &str, model: &str, streaming: bool) -> String {
    let mut body = json!({"model":model,"stream":streaming});
    if path == CHAT {
        body["messages"] = json!([{"role":"user","content":"ping"}]);
    } else {
        body["input"] = json!("ping");
    }
    body.to_string()
}

async fn first_delta(response: &mut reqwest::Response, path: &str) -> (Vec<u8>, &'static str) {
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-cache");
    let mut got = Vec::new();
    timeout(Duration::from_secs(4), async {
        while !String::from_utf8_lossy(&got).contains("先到🪶") {
            let bytes = response.chunk().await.unwrap().expect("missing delta");
            got.extend_from_slice(&bytes);
            assert!(got.len() < 32768);
        }
    })
    .await
    .expect("first delta waits for the final event");
    let terminal = if path == CHAT {
        "[DONE]"
    } else {
        "response.completed"
    };
    assert!(!String::from_utf8_lossy(&got).contains(terminal));
    (got, terminal)
}

async fn exercise_stream(g: &Gateway, up: &mut Upstream, path: &str, model: &str, end: End) {
    let (head, tail) = if model.starts_with("chat/") {
        (C_HEAD, C_END)
    } else {
        (R_HEAD, R_END)
    };
    let head = if matches!(end, End::CutAfterJson) {
        // Put a complete second JSON value in the same upstream write, but
        // withhold the newline. Seeing the first delta gates the reset.
        "data: {\"choices\":[{\"delta\":{\"content\":\"先到🪶\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"kept\"}}]}"
    } else {
        head
    };
    let (answer, tx) = stream();
    let mut head = head.as_bytes().to_vec();
    if matches!(end, End::CutAfterCompletedLine) {
        // The last write carries both the first visible delta and the
        // completed data line. Only the record separator is missing.
        head.extend_from_slice(R_END.strip_suffix('\n').unwrap().as_bytes());
    }
    let split = head.iter().position(|b| !b.is_ascii()).unwrap() + 1;
    for bytes in [&head[..3], &head[3..split], &head[split..]] {
        tx.try_send(Ok(bytes.to_vec())).unwrap();
    }
    let (call, mut response) = up
        .exchange(g.post(path, &request(path, model, true)), answer)
        .await;
    assert_eq!(
        call.uri,
        if model.starts_with("chat/") {
            CHAT
        } else {
            RESPONSES
        }
    );
    let (mut got, terminal) = first_delta(&mut response, path).await;
    match end {
        End::Cancel => {
            drop(response);
            timeout(Duration::from_secs(4), tx.closed())
                .await
                .expect("upstream survived client cancellation");
        }
        End::Complete => {
            tx.send(Ok(tail.as_bytes().to_vec())).await.unwrap();
            let rest = timeout(Duration::from_secs(4), response.text())
                .await
                .expect("waited for upstream EOF")
                .unwrap();
            assert!(rest.contains(terminal), "{rest}");
        }
        End::Eof | End::Disconnect | End::CutAfterJson | End::CutAfterCompletedLine => {
            let cut = !matches!(end, End::Eof);
            if matches!(end, End::Disconnect) {
                tx.send(Ok(b"data: {\"partial\":".to_vec())).await.unwrap();
            }
            if cut {
                tx.send(Err(io::Error::other("upstream disconnected")))
                    .await
                    .unwrap();
            }
            drop(tx);
            // A failed upstream read is an error *event*. Returning an HTTP
            // body error here used to discard already accepted bytes.
            got.extend(
                timeout(Duration::from_secs(4), response.bytes())
                    .await
                    .unwrap()
                    .unwrap(),
            );
            let text = String::from_utf8(got).unwrap();
            if matches!(end, End::Eof) && model.starts_with("chat/") {
                assert!(
                    !text.contains("\"error\":{") && !text.contains("response.failed"),
                    "{text}"
                );
                assert_eq!(text.contains(terminal), path == RESPONSES, "{text}");
            } else {
                if matches!(end, End::CutAfterJson) {
                    assert!(text.contains("kept"), "{text}");
                }
                let reason = if cut {
                    "connection lost mid-reply"
                } else {
                    "ended before it was complete"
                };
                endings::failure(&text, path, model, reason, cut);
                if matches!(end, End::CutAfterCompletedLine) {
                    for data in text.lines().filter_map(|line| line.strip_prefix("data:")) {
                        let v: Value = serde_json::from_str(data).unwrap();
                        assert!(v["choices"][0]["finish_reason"].is_null(), "{text}");
                        assert_ne!(v["type"], "response.incomplete", "{text}");
                        assert_ne!(v["response"]["status"], "completed", "{text}");
                    }
                }
            }
        }
    }
    up.assert_idle();
}

async fn launch(target: &Target, up: &Upstream) -> Gateway {
    let base = format!("{}/v1", up.url);
    target
        .launch(
            json!([
                {"id":"chat","name":"Chat","chat":base,"key":"chat-key","models":["m"]},
                {"id":"resp","name":"Responses","responses":base,"key":"resp-key","models":["m"]},
                {"id":"both","chat":base,"responses":base,"key":"provider-test","models":["m"]}
            ]),
            None,
            false,
        )
        .await
}

pub(super) async fn shared(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    gemini::shared(target, up, cases).await;
    messages::shared(target, up, cases).await;
    endings::exercise(target, up, cases).await;
    let g = launch(target, up).await;
    empty_error::exercise(&g, up, cases, true).await;
    let null_input = r#"{"model":"chat/m","input":null,"stream":true}"#;
    let answer = Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from(format!("{C_HEAD}{C_END}")))
        .unwrap();
    let (sent, reply) = up.exchange(g.post(RESPONSES, null_input), answer).await;
    assert_eq!(reply.status(), 200);
    assert!(reply.text().await.unwrap().contains("response.completed"));
    let body: Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(body["messages"], json!([{"role":"user","content":""}]));
    cases.record("explicit null Responses input becomes an empty Chat turn".into());
    let follow_up =
        r#"{"model":"chat/m","input":"continue","previous_response_id":"resp_missing"}"#;
    let reply = object(g.post(RESPONSES, follow_up), 400, "missing history").await;
    assert_eq!(
        reply["error"],
        json!({
            "code":"previous_response_not_found", "type":"invalid_request_error",
            "message":"Previous response with id 'resp_missing' not found.", "param":"previous_response_id"
        })
    );
    up.assert_idle();
    cases.record("missing Responses history never reaches Chat".into());
    let call =
        json!({"type":"function_call","id":"fc_1","name":"now","call_id":"c1","arguments":""});
    let added = json!({"type":"response.output_item.added","output_index":0,"item":call});
    let done = json!({"type":"response.output_item.done","output_index":0,"item":call});
    let end =
        json!({"type":"response.completed","response":{"status":"completed","output":[call]}});
    let r = endings::send(
        &g,
        up,
        endings::Route::new(CHAT, "resp/m", false),
        Some("text/event-stream"),
        format!("data: {added}\n\ndata: {done}\n\ndata: {end}\n\n"),
    )
    .await;
    assert_eq!(r.status(), 200);
    let reply = r.json::<Value>().await.unwrap();
    let calls = &reply["choices"][0]["message"]["tool_calls"];
    assert_eq!(calls[0]["function"], json!({"name":"now","arguments":"{}"}));
    cases.record("buffered Chat call defaults missing arguments to an object".into());
    for (path, model, field, answer) in [
        (CHAT, "chat/m", "reasoning_effort", C_HEAD),
        (RESPONSES, "resp/m", "reasoning", R_HEAD),
    ] {
        let mut req: Value = serde_json::from_str(&request(path, model, true)).unwrap();
        req[field] = if path == CHAT {
            json!("ultra")
        } else {
            json!({"effort":"ultra","summary":"auto"})
        };
        let end = if path == CHAT { C_END } else { R_END };
        let response = Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from(format!("{answer}{end}")))
            .unwrap();
        let (sent, reply) = up.exchange(g.post(path, &req.to_string()), response).await;
        assert_eq!(reply.status(), 200);
        reply.bytes().await.unwrap();
        let sent: Value = serde_json::from_slice(&sent.body).unwrap();
        let level = if path == CHAT {
            &sent[field]
        } else {
            &sent[field]["effort"]
        };
        assert_eq!(level, "max");
        cases.record(format!("{path} native ultra maps to max"));
    }
}

pub(super) async fn exercise(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    gemini::local(target, up, cases).await;
    messages::local(target, up, cases).await;
    let g = launch(target, up).await;
    for (path, model) in [(CHAT, "chat/m"), (RESPONSES, "resp/m")] {
        exercise_stream(&g, up, path, model, End::Complete).await;
        cases.record(format!("{path} via {model} first delta then Complete"));
    }
    for path in [RESPONSES, CHAT] {
        exercise_stream(&g, up, path, "resp/m", End::CutAfterCompletedLine).await;
        cases.record(format!(
            "{path} reset after completed data line before blank line"
        ));
    }
    written::exercise(&g, up, cases).await;
    custom::exercise(&g, up, cases).await;
    empty_error::exercise(&g, up, cases, false).await;
    errors::exercise(&g, up, cases).await;
    for (path, expected, body, reply) in [
        (
            "/responses",
            RESPONSES,
            r#"{ "model":"both/m","input":"hi","include":["reasoning.encrypted_content"],"previous_response_id":"r","n":1.50 }"#,
            r#"{"model":"m","output":[]}"#,
        ),
        (
            CHAT,
            CHAT,
            r#"{ "model":"both/m","messages":[],"n":1.50 }"#,
            r#"{"model":"m","choices":[]}"#,
        ),
    ] {
        let (call, r) = up
            .exchange(
                g.post(path, body)
                    .header("cookie", "private=1")
                    .bearer_auth("ignored"),
                super::upstream::json_reply(reply),
            )
            .await;
        assert_eq!(call.uri, expected);
        assert_eq!(call.headers["authorization"], "Bearer provider-test");
        assert!(!call.headers.contains_key("cookie"));
        assert_eq!(call.body, body.replace("both/m", "m"));
        assert_eq!(r.json::<Value>().await.unwrap()["model"], "both/m");
        cases.record(format!("native preference and raw fields {path}"));
    }
    let info = object(g.get("/v1/models/both/m"), 200, "dual endpoints").await;
    assert_eq!(info["native_endpoints"], json!([CHAT, RESPONSES]));
    cases.record("dual endpoint discovery".into());
    for path in [RESPONSES, "/responses"] {
        let body = request(RESPONSES, "both/m", false);
        expect(g.post(path, &body).header("origin", "null"), 403, path).await;
        expect(
            g.post_raw(path, &body)
                .header("content-type", "text/plain")
                .header("origin", "http://localhost"),
            415,
            path,
        )
        .await;
        cases.record(format!("Responses origin and media guards {path}"));
    }
    let invalid = r#"{"model":"chat/m","input":[{"role":"user","content":[{"type":"input_image","file_id":"file-abc"}]}]}"#;
    let rejection = object(g.post(RESPONSES, invalid), 400, "unresolvable image").await;
    let detail = rejection["error"]["message"].as_str().unwrap();
    assert!(detail.contains("image URL") && !detail.contains("file-abc"));
    up.assert_idle();
    cases.record("reject Responses file handle before Chat forwarding".into());
}
