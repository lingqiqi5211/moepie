use super::*;
use serde_json::json;

fn frame(p: Protocol, reasoning: bool, s: &str) -> String {
    let v = match (p, reasoning) {
        (Chat, true) => json!({"choices":[{"delta":{"reasoning_content":s}}]}),
        (Chat, false) => json!({"choices":[{"delta":{"content":s}}]}),
        (Messages, true) => {
            json!({"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":s}})
        }
        (Messages, false) => {
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":s}})
        }
        (Responses, true) => json!({"type":"response.reasoning_summary_text.delta","delta":s}),
        (Responses, false) => json!({"type":"response.output_text.delta","delta":s}),
        (Gemini, t) => json!({"candidates":[{"content":{"parts":[{"text":s,"thought":t}]}}]}),
    };
    format!("data: {v}\n\n")
}

#[tokio::test]
async fn loop_window() {
    for (n, distinct, trips) in [(255, 24, false), (256, 25, false), (256, 24, true)] {
        let s = (0..n)
            .map(|i| format!("Line {}! ", i % distinct))
            .collect::<String>();
        let raw = frame(Chat, true, &s);
        let h = attempt(format!("{raw}{TEXT}"), rules(Chat)).await;
        if trips {
            assert_eq!(failed(h).kind, Failed::Looped);
        } else {
            assert_eq!(collect(ready(h)).await.1.ended, Ended::Complete);
        }
    }
    let s = "0x00, 0x00\n42\n---\n".repeat(300);
    let args = json!({"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"again\n".repeat(300)}}]}}]});
    let raw = format!("{}data: {args}\n\n", frame(Chat, false, &s));
    assert_eq!(
        collect(ready(attempt(raw.clone(), rules(Chat)).await))
            .await
            .0,
        raw
    );
    let raw = frame(Chat, false, &"repeat。".repeat(256));
    let mut r = rules(Chat);
    r.loop_guard = false;
    assert_eq!(collect(ready(attempt(raw.clone(), r).await)).await.0, raw);
}

#[tokio::test]
async fn run_on() {
    for word in [
        "mcp",
        "mcp, MCP, ",
        "重复说mcp",
        "call the tool then call the tool ",
    ] {
        let text = word.repeat(16000 / word.len());
        let wire = frame(Chat, true, &text);
        assert_eq!(
            failed(attempt(wire, rules(Chat)).await).kind,
            Failed::Looped
        );
    }
    let digits = frame(Chat, false, &"01234567".repeat(1024));
    let (out, outcome) = collect(ready(attempt(digits.clone(), rules(Chat)).await)).await;
    assert_eq!(out, digits);
    assert_eq!(outcome.ended, Ended::Complete);
    let diverse = (0..5000)
        .map(|i| format!("record id={i} "))
        .collect::<String>();
    let wire = frame(Chat, false, &diverse);
    assert_eq!(
        collect(ready(attempt(wire.clone(), rules(Chat)).await))
            .await
            .0,
        wire
    );
}

#[tokio::test]
async fn loop_after_text() {
    for p in [Chat, Messages, Responses, Gemini] {
        let before = frame(p, false, "hello");
        let repeat = frame(p, true, &"again. ".repeat(256));
        assert_eq!(
            failed(attempt(repeat.clone(), rules(p)).await).kind,
            Failed::Looped
        );
        for reason in [true, false] {
            let raw = format!("{before}{}", frame(p, reason, &"again. ".repeat(256)));
            let (out, o) = collect(ready(attempt(format!("{raw}{DONE}"), rules(p)).await)).await;
            assert!(out.starts_with(raw.as_bytes()));
            assert!(String::from_utf8_lossy(&out).contains("stuck in a loop"));
            assert_eq!(o.ended, Ended::Failed);
            assert!(o.splice.is_none());
            assert_eq!(o.failure.unwrap().kind, Failed::Looped);
        }
    }
    let mut r = rules(Chat);
    r.hold_thinking = false;
    r.handover = true;
    let (out, o) = collect(ready(
        attempt(
            format!("{THINK}{}", frame(Chat, true, &"again. ".repeat(256))),
            r,
        )
        .await,
    ))
    .await;
    assert_eq!(o.ended, Ended::HandOver);
    assert!(o.splice.is_some());
    assert!(out.starts_with(THINK.as_bytes()));
}

#[tokio::test]
async fn reasoning_loop_without_handover_budget() {
    let mut r = rules(Chat);
    r.hold_thinking = false;
    let raw = format!("{THINK}{}", frame(Chat, true, &"again. ".repeat(256)));
    let (out, o) = collect(ready(attempt(raw, r).await)).await;
    assert_eq!(o.ended, Ended::Failed);
    assert!(o.splice.is_none());
    assert_eq!(o.failure.unwrap().kind, Failed::Looped);
    assert!(String::from_utf8_lossy(&out).contains("stuck in a loop"));
}
