use super::*;

const CHAT_THOUGHT: &str =
    "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"let me think\"}}]}\n\n";
const CHAT_ERROR: &str = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"error\"}]}\n\n";
const THOUGHT: &str =
    "data: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"thinking\"}\n\n";
const EMPTY: &str = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n";

async fn check_failure(p: Protocol, thought: &str, stop: &str, held: bool) {
    for mode in 0..4 {
        let mut r = rules(p);
        r.hold_thinking = held;
        let h = hold(chunks(&[thought, stop], mode), r, &mut KeepAlive::default()).await;
        let expected = format!("{thought}{stop}");
        let failure = if held {
            let f = failed(h);
            assert_eq!(f.body, expected);
            assert_eq!(f.stream_error, None);
            f
        } else {
            let (bytes, outcome) = collect(ready(h)).await;
            assert_eq!(bytes, expected);
            assert_eq!(outcome.ended, Ended::Failed);
            let f = outcome.failure.unwrap();
            assert_eq!(f.body, stop);
            assert_eq!(f.stream_error.as_deref(), Some(stop.as_bytes()));
            f
        };
        assert_eq!(failure.kind, Failed::StreamError);
        assert_eq!(failure.effective_status, 502);
    }
}

#[tokio::test]
async fn held_chat() {
    check_failure(Chat, CHAT_THOUGHT, CHAT_ERROR, true).await;
}
#[tokio::test]
async fn released_chat() {
    check_failure(Chat, CHAT_THOUGHT, CHAT_ERROR, false).await;
}
#[tokio::test]
async fn held_responses() {
    check_failure(Responses, THOUGHT, EMPTY, true).await;
}
#[tokio::test]
async fn released_responses() {
    check_failure(Responses, THOUGHT, EMPTY, false).await;
}

async fn held_status(p: Protocol, frames: &[&str], whole: bool) -> Option<u16> {
    let mut r = rules(p);
    r.whole = whole;
    match hold(chunks(frames, 1), r, &mut KeepAlive::default()).await {
        Held::Failed(f) => Some(f.effective_status),
        Held::Ready(pass) => {
            let (wire, outcome) = collect(pass).await;
            assert_eq!(wire, frames.concat());
            assert_eq!(outcome.ended, Ended::Complete);
            None
        }
    }
}

async fn compare_output(p: Protocol, whole: &str, frames: &[&str], expected: Option<u16>) {
    use moepie_core::outage::{Vendor, fault};
    let raw = frames.concat();
    let buffered = fault(Vendor::Other, 200, &Default::default(), raw.as_bytes());
    let results = [
        held_status(p, &[whole], true).await,
        held_status(p, frames, true).await,
        buffered.map(|f| f.status),
        held_status(p, frames, false).await,
    ];
    assert_eq!(results, [expected; 4], "{raw}");
}

// A whole completion contains its output. The matching SSE stream carries
// that output in earlier events and ends with just the usage summary.
fn completion(item: &str) -> String {
    EMPTY
        .trim()
        .strip_prefix("data: ")
        .unwrap()
        .replace("[]", &format!("[{item}]"))
}

#[tokio::test]
async fn visible_responses_events() {
    for (event, item) in [
        (
            r#"{"type":"response.mcp_call_arguments.delta","delta":"{\"x\":1}"}"#,
            "mcp_call",
        ),
        (
            r#"{"type":"response.output_audio.delta","delta":"YWJj"}"#,
            "output_audio",
        ),
        (r#"{"type":"response.audio.done"}"#, "audio"),
        (
            r#"{"type":"response.output_item.delta","delta":"x"}"#,
            "message",
        ),
        (
            r#"{"type":"response.content_part.delta","delta":"x"}"#,
            "output_text",
        ),
        (
            r#"{"type":"response.web_search_call.in_progress"}"#,
            "web_search_call",
        ),
        (
            r#"{"type":"response.mcp_list_tools.completed"}"#,
            "mcp_list_tools",
        ),
        (r#"{"type":"response.refusal.done"}"#, "refusal"),
        (
            r#"{"type":"response.refusal.delta","delta":"no"}"#,
            "refusal",
        ),
        (
            r#"{"type":"response.function_call_arguments.delta","delta":"{}"}"#,
            "function_call",
        ),
        (
            r#"{"type":"response.custom_tool_call_input.delta","delta":"x"}"#,
            "custom_tool_call",
        ),
        (
            r#"{"type":"response.output_text.done","text":"ok"}"#,
            "output_text",
        ),
    ] {
        let whole = completion(&serde_json::json!({"type":item}).to_string());
        compare_output(
            Responses,
            &whole,
            &[&format!("data: {event}\n\n"), EMPTY],
            None,
        )
        .await;
    }
}

#[tokio::test]
async fn empty_responses_events() {
    for event in [
        r#"{"type":"response.refusal.delta","delta":""}"#,
        r#"{"type":"response.function_call_arguments.delta","delta":""}"#,
        r#"{"type":"response.custom_tool_call_input.delta","delta":""}"#,
        r#"{"type":"response.mcp_call_arguments.delta","delta":""}"#,
        r#"{"type":"response.audio.delta","delta":""}"#,
        r#"{"type":"response.output_audio.delta"}"#,
        r#"{"type":"response.output_text.delta","delta":""}"#,
        r#"{"type":"response.output_text.done"}"#,
        r#"{"type":"response.output_text.done","text":""}"#,
        r#"{"type":"response.content_part.added","part":{"type":"output_text","text":""}}"#,
        r#"{"type":"response.reasoning_text.delta","delta":"thinking"}"#,
        r#"{"type":"response.reasoning_summary_text.done","text":"thinking"}"#,
        r#"{"type":"response.metadata","delta":"meta"}"#,
    ] {
        let first = format!("data: {event}\n\n");
        compare_output(Responses, &completion(""), &[&first, EMPTY], Some(502)).await;
        let text = "event: response.output_text.delta\ndata: {\"delta\":\"hello\"}\n\n";
        let whole = completion(r#"{"type":"output_text","text":"hello"}"#);
        compare_output(Responses, &whole, &[&first, text, EMPTY], None).await;
    }
}

#[tokio::test]
async fn false_chat_content_is_output() {
    let whole = r#"{"choices":[{"message":{"content":false},"finish_reason":"error"}]}"#;
    let first = "data: {\"choices\":[{\"delta\":{\"content\":false}}]}\n\n";
    compare_output(Chat, whole, &[first, CHAT_ERROR, DONE], None).await;
}

#[tokio::test]
async fn text_or_tool_before_stop_protects_partial_output() {
    for output in [
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
        "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"function_call\"}}\n\n",
    ] {
        let expected = format!("{THOUGHT}{output}{EMPTY}");
        let (bytes, outcome) =
            collect(ready(attempt(expected.clone(), rules(Responses)).await)).await;
        assert_eq!(bytes, expected);
        assert_eq!(outcome.ended, Ended::Complete);
    }
}
