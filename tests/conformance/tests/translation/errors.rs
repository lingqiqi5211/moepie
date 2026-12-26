//! Intentional improvements over the reference gateway.
use super::{
    C_HEAD, CHAT, Cases, Gateway, R_HEAD, RESPONSES, Upstream,
    endings::{C_ERROR, R_ERROR, Route, send},
};
use serde_json::{Value, json};

fn first_failure(text: &str, model: &str) {
    let events: Vec<Value> = text
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|data| serde_json::from_str(data).unwrap())
        .collect();
    let last = events.last().unwrap();
    assert_eq!(last["type"], "response.failed");
    assert_eq!(last["sequence_number"], events.len() - 1);
    let response = &last["response"];
    assert!(response["id"].as_str().unwrap().starts_with("resp_"));
    assert!(response["created_at"].as_u64().unwrap() > 0);
    assert_eq!(response["object"], "response");
    assert_eq!(response["status"], "failed");
    assert_eq!(response["model"], model);
    assert_eq!(response["output"], json!([]));
    assert!(response["error"]["message"].is_string());
}

pub(super) async fn exercise(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let sse = Some("text/event-stream");
    let r = send(g, up, Route::new(CHAT, "resp/m", false), sse, R_HEAD.into()).await;
    assert_eq!(r.status(), 502);
    assert!(!r.text().await.unwrap().contains("先到"));
    cases.record("Responses EOF refuses an incomplete buffered response".into());
    for (path, model, head, error, json) in [
        (
            CHAT,
            "resp/m",
            R_HEAD,
            R_ERROR,
            json!({"status":"completed","output":[{"type":"message","content":[{"text":"完整"}]}]}),
        ),
        (
            RESPONSES,
            "chat/m",
            C_HEAD,
            C_ERROR,
            json!({"choices":[{"message":{"content":"完整"}}]}),
        ),
    ] {
        let r = send(
            g,
            up,
            Route::new(path, model, false),
            sse,
            format!("{head}{error}"),
        )
        .await;
        assert_eq!(r.status(), 502);
        let data = r.json::<Value>().await.unwrap();
        assert_eq!(data["error"]["message"], "quota is gone");
        assert!(!data.to_string().contains("先到"));
        up.assert_idle();
        cases.record(format!(
            "{path} does not return partial JSON after an error"
        ));
        for stream in [false, true] {
            let r = send(
                g,
                up,
                Route::new(path, model, stream),
                None,
                json.to_string(),
            )
            .await;
            assert_eq!(r.status(), 200);
            let text = r.text().await.unwrap();
            assert!(text.contains("完整"));
            assert_eq!(
                text.contains(if path == CHAT {
                    "[DONE]"
                } else {
                    "response.completed"
                }),
                stream
            );
            cases.record(format!(
                "{path} accepts whole JSON instead of SSE stream={stream}"
            ));
        }
    }
    in_band_redaction(g, up, cases).await;
    oversized_diagnostics(g, up, cases).await;
}

async fn in_band_redaction(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let sse = Some("text/event-stream");
    for (path, model, key) in [
        (CHAT, "resp/m", "resp-key"),
        (RESPONSES, "chat/m", "chat-key"),
        (CHAT, "chat/m", "chat-key"),
        (RESPONSES, "resp/m", "resp-key"),
    ] {
        for stream in [false, true] {
            // A temporary 502 is retried. This relay reports a permanent
            // protocol mismatch so we can inspect the first diagnostic.
            let diagnostic = format!("rejected {key} Bearer private");
            let message = if !stream && (path == CHAT) != (model == "chat/m") {
                diagnostic
            } else {
                format!("upstream did not stream: {diagnostic}")
            };
            let payload = if stream && model == "chat/m" {
                json!({"error":message})
            } else if stream {
                json!({"type":"error","error":{"message":message,"debug":"hidden"}})
            } else {
                json!({"error":{"message":message,"debug":"hidden"}})
            };
            let (mime, body) = if stream {
                (sse, format!("data: {payload}\n\n"))
            } else {
                (Some("application/json"), payload.to_string())
            };
            let r = send(g, up, Route::new(path, model, stream), mime, body).await;
            assert_eq!(r.status(), if stream { 200 } else { 502 });
            let text = r.text().await.unwrap();
            assert!(
                text.contains("rejected [redacted] Bearer [redacted]"),
                "{text}"
            );
            if stream && path == RESPONSES {
                first_failure(&text, model);
            }
            assert!(!text.contains(key) && !text.contains("private") && !text.contains("hidden"));
            up.assert_idle();
            cases.record(format!(
                "{path} via {model} filters in-band errors stream={stream}"
            ));
        }
    }
}

async fn oversized_diagnostics(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let sse = Some("text/event-stream");
    let prefix = "upstream did not stream: ";
    let too_long =
        json!({"type":"error","message":format!("{prefix}{}", "a".repeat(8193 - prefix.len()))});
    let r = send(
        g,
        up,
        Route::new(CHAT, "resp/m", false),
        sse,
        format!("data: {too_long}\n\n"),
    )
    .await;
    assert_eq!(r.status(), 502);
    assert_eq!(
        r.json::<Value>().await.unwrap()["error"]["message"],
        "provider rejected the request"
    );
    cases.record("oversized event diagnostic is discarded whole".into());
    for stream in [false, true] {
        // Start the message with the configured test key and run well past
        // the 64 KiB inspection window in one JSON value or SSE data line.
        let message = format!("chat-key {prefix}{}", "privateXYZ".repeat(9000));
        let payload = json!({"error":{"message":message}});
        let (mime, body) = if stream {
            (sse, format!("data: {payload}\n\n"))
        } else {
            (Some("application/json"), payload.to_string())
        };
        let r = send(g, up, Route::new(CHAT, "chat/m", stream), mime, body).await;
        let status = r.status();
        let text = r.text().await.unwrap();
        assert!(!text.contains("chat-key") && !text.contains("privateXYZ"));
        assert_eq!(status, if stream { 200 } else { 502 });
        let data = if stream {
            let records = text.strip_suffix("\n\n").unwrap();
            let (opening, error) = records.split_once("\n\n").unwrap();
            let start: Value =
                serde_json::from_str(opening.strip_prefix("data: ").unwrap()).unwrap();
            assert_eq!(start["model"], "chat/m");
            assert_eq!(
                start["choices"][0]["delta"],
                json!({"role":"assistant","content":""})
            );
            assert!(start["choices"][0]["finish_reason"].is_null());
            error.strip_prefix("data: ").unwrap()
        } else {
            &text
        };
        // Parse the entire remainder to reject stray fragments or extra records.
        assert_eq!(
            serde_json::from_str::<Value>(data).unwrap(),
            json!({"error":{
                "message":"Chat: provider response exceeds the size limit",
                "type":"api_error", "code":null, "param":null
            }})
        );
        cases.record(format!(
            "native Chat discards a 90 KB error stream={stream}"
        ));
    }
}
