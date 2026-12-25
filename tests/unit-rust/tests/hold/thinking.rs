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
