//! Real CLI, downstream HTTP client and a separately controlled upstream.
//! Sending the tail depends on receiving the first delta, never on a sleep.
use super::{CHAT, Cases, Gateway, Target, Upstream, expect, object};
use axum::{body::Body, response::Response};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::{sync::mpsc, time::timeout};
use tokio_stream::wrappers::ReceiverStream;

const RESPONSES: &str = "/v1/responses";
const R_HEAD: &str = "event: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"先到🪶\"}\r\n\r\n";
const R_END: &str = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n";
const C_HEAD: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"先到🪶\"}}]}\n\n";
const C_END: &str =
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

#[derive(Clone, Copy, Debug)]
enum End {
    Complete,
    Disconnect,
    Eof,
    Cancel,
}

fn stream() -> (Response, mpsc::Sender<io::Result<&'static [u8]>>) {
    let (tx, rx) = mpsc::channel(8);
    let reply = Response::builder()
        .header("content-type", "text/event-stream")
        .body(Body::from_stream(ReceiverStream::new(rx)))
        .unwrap();
    (reply, tx)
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

async fn exercise_stream(g: &Gateway, up: &mut Upstream, path: &str, model: &str, end: End) {
    let (head, tail) = if model.starts_with("chat/") {
        (C_HEAD, C_END)
    } else {
        (R_HEAD, R_END)
    };
    let (answer, tx) = stream();
    let head = head.as_bytes();
    let split = head.iter().position(|b| !b.is_ascii()).unwrap() + 1;
    for bytes in [&head[..3], &head[3..split], &head[split..]] {
        tx.try_send(Ok(bytes)).unwrap();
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
    match end {
        End::Cancel => {
            drop(response);
            timeout(Duration::from_secs(4), tx.closed())
                .await
                .expect("upstream survived client cancellation");
        }
        End::Complete => {
            tx.send(Ok(tail.as_bytes())).await.unwrap();
            let rest = timeout(Duration::from_secs(4), response.text())
                .await
                .expect("waited for upstream EOF")
                .unwrap();
            assert!(rest.contains(terminal), "{rest}");
        }
        End::Eof | End::Disconnect => {
            if matches!(end, End::Disconnect) {
                tx.send(Ok(b"data: {\"partial\":")).await.unwrap();
                tx.send(Err(io::Error::other("upstream disconnected")))
                    .await
                    .unwrap();
            }
            drop(tx);
            timeout(Duration::from_secs(4), async {
                loop {
                    match response.chunk().await {
                        Err(_) => break,
                        Ok(None) => panic!("clean EOF on interrupted stream"),
                        Ok(Some(bytes)) => {
                            got.extend_from_slice(&bytes);
                            assert!(got.len() < 32768);
                        }
                    }
                }
            })
            .await
            .expect("did not surface interruption");
            assert!(!String::from_utf8_lossy(&got).contains(terminal));
        }
    }
}

pub(super) async fn exercise(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let base = format!("{}/v1", up.url);
    let g = target
        .launch(
            json!([
                {"id":"chat","chat":base,"models":["m"]},
                {"id":"resp","responses":base,"models":["m"]},
                {"id":"both","chat":base,"responses":base,"key":"provider-test","models":["m"]}
            ]),
            None,
            false,
        )
        .await;
    for (path, model) in [
        (CHAT, "resp/m"),
        (RESPONSES, "chat/m"),
        (RESPONSES, "resp/m"),
        (CHAT, "chat/m"),
    ] {
        for end in [End::Complete, End::Eof, End::Disconnect, End::Cancel] {
            exercise_stream(&g, up, path, model, end).await;
            cases.record(format!("{path} via {model} first delta then {end:?}"));
        }
    }
    for (path, model, head) in [(CHAT, "resp/m", R_HEAD), (RESPONSES, "chat/m", C_HEAD)] {
        let (answer, tx) = stream();
        tx.try_send(Ok(head.as_bytes())).unwrap();
        drop(tx);
        let (_, r) = up
            .exchange(g.post(path, &request(path, model, false)), answer)
            .await;
        assert_eq!(r.status(), 502);
        assert!(!r.text().await.unwrap().contains("先到"));
        cases.record(format!("{path} refuses an incomplete buffered response"));
    }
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
