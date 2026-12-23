//! Intentional improvements over the reference gateway.
use super::{
    C_HEAD, CHAT, Cases, Gateway, R_HEAD, RESPONSES, Upstream,
    endings::{C_ERROR, R_ERROR, send},
};
use serde_json::{Value, json};

pub(super) async fn exercise(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let sse = Some("text/event-stream");
    let r = send(g, up, CHAT, "resp/m", false, sse, R_HEAD.into()).await;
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
        let r = send(g, up, path, model, false, sse, format!("{head}{error}")).await;
        assert_eq!(r.status(), 502);
        let data = r.json::<Value>().await.unwrap();
        assert_eq!(data["error"]["message"], "quota is gone");
        assert!(!data.to_string().contains("先到"));
        cases.record(format!(
            "{path} does not return partial JSON after an error"
        ));
        for stream in [false, true] {
            let r = send(g, up, path, model, stream, None, json.to_string()).await;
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
    for (path, model, key) in [
        (CHAT, "resp/m", "resp-key"),
        (RESPONSES, "chat/m", "chat-key"),
        (CHAT, "chat/m", "chat-key"),
        (RESPONSES, "resp/m", "resp-key"),
    ] {
        for stream in [false, true] {
            let payload = json!({"error":{"message":format!("rejected {key} Bearer private"),"debug":"hidden"}});
            let (mime, body) = if stream {
                (sse, format!("data: {payload}\n\n"))
            } else {
                (Some("application/json"), payload.to_string())
            };
            let r = send(g, up, path, model, stream, mime, body).await;
            assert_eq!(r.status(), if stream { 200 } else { 502 });
            let text = r.text().await.unwrap();
            assert!(
                text.contains("rejected [redacted] Bearer [redacted]"),
                "{text}"
            );
            assert!(!text.contains(key) && !text.contains("private") && !text.contains("hidden"));
            cases.record(format!(
                "{path} via {model} filters in-band errors stream={stream}"
            ));
        }
    }
    let too_long = json!({"type":"error","message":"a".repeat(8193)});
    let r = send(
        g,
        up,
        CHAT,
        "resp/m",
        false,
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
}
