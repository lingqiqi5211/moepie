//! Native providers can include an empty error envelope on successful replies.
use super::{C_END, C_HEAD, CHAT, Cases, Gateway, R_HEAD, RESPONSES, Upstream, endings::send};
use serde_json::{Value, json};

pub(super) async fn exercise(g: &Gateway, up: &mut Upstream, cases: &mut Cases, native: bool) {
    for (path, model) in [(CHAT, "chat/m"), (RESPONSES, "resp/m")] {
        let chat = path == CHAT;
        let client = match (native, chat) {
            (true, _) => path,
            (false, true) => RESPONSES,
            (false, false) => CHAT,
        };
        for error in [
            Value::Null,
            json!(false),
            json!(""),
            json!({}),
            json!({"message":"","type":"","code":null}),
        ] {
            let case = format!("{client} via {model} empty error {error}");
            let whole = if chat {
                json!({"error":error,"choices":[{"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]})
            } else {
                json!({"status":"completed","error":error,"output":[{"type":"message","role":"assistant","phase":"final_answer","content":[{"type":"output_text","text":"ok"}]}]})
            };
            let r = send(
                g,
                up,
                client,
                model,
                false,
                Some("application/json"),
                whole.to_string(),
            )
            .await;
            assert_eq!(r.status(), 200, "{case}");
            let reply = r.json::<Value>().await.unwrap();
            let text = if client == CHAT {
                &reply["choices"][0]["message"]["content"]
            } else {
                &reply["output"][0]["content"][0]["text"]
            };
            assert_eq!(text, "ok", "{case} {reply}");
            if native {
                assert_eq!(reply.get("error"), Some(&error), "{case}");
            }
            cases.record(format!("{case} JSON"));

            let (delta, end) = if chat {
                (
                    json!({"error":error,"choices":[{"delta":{"content":"ok"}}]}),
                    C_END.to_owned(),
                )
            } else {
                let done = json!({"type":"response.completed","response":whole});
                (
                    json!({"type":"response.output_text.delta","error":error,"delta":"ok"}),
                    format!("data: {done}\n\n"),
                )
            };
            // 0.1.17 retries non-null errors on the first event, even when
            // empty. After the first delta its native relay preserves them.
            let head = match (native, chat) {
                (true, true) => C_HEAD,
                (true, false) => R_HEAD,
                (false, _) => "",
            };
            let wire = format!("{head}data: {delta}\n\n{end}");
            let r = send(g, up, client, model, true, Some("text/event-stream"), wire).await;
            assert_eq!(r.status(), 200, "{case}");
            let raw = r.text().await.unwrap();
            let events: Vec<Value> = raw
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .filter(|data| data.trim() != "[DONE]")
                .map(|data| serde_json::from_str(data).unwrap())
                .collect();
            if native {
                assert!(events.contains(&delta), "{case} {raw}");
            }
            if client == CHAT {
                assert!(
                    events
                        .iter()
                        .any(|v| v["choices"][0]["delta"]["content"] == "ok"),
                    "{case} {raw}"
                );
                assert!(
                    events
                        .iter()
                        .any(|v| v["choices"][0]["finish_reason"] == "stop"),
                    "{case} {raw}"
                );
                assert!(raw.trim_end().ends_with("data: [DONE]"), "{case} {raw}");
            } else {
                assert!(
                    events
                        .iter()
                        .any(|v| v["type"] == "response.output_text.delta" && v["delta"] == "ok"),
                    "{case} {raw}"
                );
                assert_eq!(
                    events.last().unwrap()["type"],
                    "response.completed",
                    "{case} {raw}"
                );
            }
            cases.record(format!("{case} SSE"));
        }
    }
}
