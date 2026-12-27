//! Query the same four completed requests through both CLIs. The upstream
//! counts cache hits in the prompt except on the Messages wire.
use super::{Gateway, Target, Upstream, Value, catalog, json, object, protocols::Protocol, reply};
use std::time::Duration;

async fn committed(g: &Gateway) -> Value {
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            tick.tick().await;
            let page = object(g.get("/v1/magpie/usage/requests?period=7d"), 200, "ledger").await;
            if page["rows"].as_array().unwrap().len() >= 4 {
                return page;
            }
        }
    })
    .await
    .expect("the four upstream calls never reached the ledger")
}

#[tokio::test]
async fn cached_prompt_charges_match_the_reference() {
    use Protocol::*;
    let target = Target::selected();
    let mut up = Upstream::start().await;
    let g = target.priced(catalog(&up.url)).await;
    let answers = [
        (
            Chat,
            json!({"id":"c1","object":"chat.completion","model":"m1","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],
            "usage":{"prompt_tokens":185670,"completion_tokens":2240,"prompt_tokens_details":{"cached_tokens":181266,"cache_write_tokens":4400}}}),
        ),
        (
            Responses,
            json!({"id":"resp_1","object":"response","model":"m1","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}],
            "usage":{"input_tokens":23,"output_tokens":7,"input_tokens_details":{"cached_tokens":12,"cache_write_tokens":2},"output_tokens_details":{"reasoning_tokens":3}}}),
        ),
        (
            Anthropic,
            json!({"id":"msg_1","type":"message","role":"assistant","model":"m1","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn",
            "usage":{"input_tokens":5,"output_tokens":6,"cache_read_input_tokens":8,"cache_creation_input_tokens":4,"cache_creation":{"ephemeral_1h_input_tokens":3,"ephemeral_5m_input_tokens":1}}}),
        ),
        (
            Gemini,
            json!({"candidates":[{"content":{"role":"model","parts":[{"text":"ok"}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":31,"cachedContentTokenCount":20,"candidatesTokenCount":4,"thoughtsTokenCount":2}}),
        ),
    ];
    for (wire, answer) in answers {
        let stream = wire == Gemini;
        let request = g.post(
            &wire.path(wire.model(), stream),
            &wire.input(wire.model(), stream).to_string(),
        );
        let source = if stream {
            reply(200, "text/event-stream", format!("data: {answer}\n\n"))
        } else {
            reply(200, "application/json", answer.to_string())
        };
        let (_, response) = up.exchange(request, source).await;
        assert_eq!(response.status(), 200, "{wire:?}");
        assert!(response.text().await.unwrap().contains("ok"), "{wire:?}");
    }
    let result = committed(&g).await;
    let rows = result["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    // Hourly writes are a subset of writes. Counting hits twice on the first
    // row would also push it past the 200k pricing threshold.
    for (provider, counts, micros) in [
        ("chat", [4, 2240, 181266, 4400, 0], 278906),
        ("responses", [9, 7, 12, 2, 0], 266),
        ("anthropic", [5, 6, 8, 4, 3], 265),
        ("gen", [11, 6, 20, 0, 0], 250),
    ] {
        let row = rows.iter().find(|r| r["provider"] == provider).unwrap();
        let observed = ["in", "out", "cache_read", "cache_write", "cache_write_1h"]
            .map(|k| row[k].as_i64().unwrap_or_default());
        assert_eq!(observed, counts, "{provider}");
        assert_eq!(
            row["cost"].as_f64(),
            Some(f64::from(micros) / 1e6),
            "{provider}"
        );
    }
    assert_eq!(result["calls"], 4);
    up.assert_idle();
    drop(g);
    up.stop().await;
}
