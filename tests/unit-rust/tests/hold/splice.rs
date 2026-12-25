use super::*;

fn show(p: Protocol) -> HoldRules {
    let mut r = rules(p);
    r.handover = true;
    r.hold_thinking = false;
    r
}

#[tokio::test]
async fn splice_reasoning() {
    for mode in 0..4 {
        let filter = FILTER.replace("content_filter", "content-filter");
        let mut alive = KeepAlive::default();
        let (out, o) = collect(ready(
            hold(
                chunks(&[THINK, &filter, DONE], mode),
                show(Chat),
                &mut alive,
            )
            .await,
        ))
        .await;
        assert_eq!(out, THINK);
        assert_eq!(o.ended, Ended::HandOver);
        let f = o.failure.unwrap();
        assert_eq!(f.kind, Failed::Refused);
        assert!(f.stream_error.is_some());
        let mut r = show(Chat);
        r.splice = o.splice;
        assert_eq!(r.splice.as_ref().unwrap().protocol(), Chat);
        let (out, o) = collect(ready(
            hold(chunks(&[TEXT, DONE], mode), r, &mut alive).await,
        ))
        .await;
        assert!(alive.committed());
        assert_eq!(out, format!("{TEXT}{DONE}"));
        assert_eq!(o.ended, Ended::Complete);
    }
    let think = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"idea\",\"thought\":true}]}}]}\n\n";
    let (out, o) = collect(ready(
        attempt(
            format!("{think}data: {{\"candidates\":[{{\"finishReason\":\"SAFETY\"}}]}}\n\n"),
            show(Gemini),
        )
        .await,
    ))
    .await;
    assert!(out.starts_with(think.as_bytes()));
    assert_eq!(o.ended, Ended::Failed);
    assert!(o.splice.is_none());
}

#[tokio::test]
async fn splice_messages_closes_each_open_block_once() {
    let start =
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":8}}}\n\n";
    let block = "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\"}}\n\n";
    let refuse = "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"refusal\"},\"usage\":{\"output_tokens\":5}}\n\n";
    let mut r = show(Messages);
    for i in 0..2 {
        let (out, o) = collect(ready(attempt(format!("{start}{block}{refuse}"), r).await)).await;
        assert_eq!(o.ended, Ended::HandOver);
        assert_eq!(o.usage.input, Some(8));
        assert_eq!(o.usage.output, Some(5));
        let prefix = if i == 0 { start } else { "" };
        let shifted = block.replace("\"index\":0", &format!("\"index\":{i}"));
        assert_eq!(
            out,
            format!(
                "{prefix}{shifted}event: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":{i}}}\n\n"
            )
        );
        r = show(Messages);
        r.splice = o.splice;
        assert_eq!(r.splice.as_ref().unwrap().offset(), i + 1);
    }
    let text = "data: {\"type\":\"content_block_delta\", \"index\": 0, \"delta\":{\"type\":\"text_delta\",\"index\":0,\"text\":\"hi\"}}\r\n\r\n";
    let stop = "data: {\"type\":\"message_stop\"}\n\n";
    let (out, o) = collect(ready(attempt(format!("{start}{text}{stop}"), r).await)).await;
    assert_eq!(
        out,
        format!("{}{stop}", text.replace("index\": 0", "index\": 2"))
    );
    assert_eq!(o.ended, Ended::Complete);
}

#[tokio::test]
async fn splice_skips_closed_blocks() {
    let mut prefix = String::new();
    for index in 0..3 {
        prefix.push_str(&format!("data: {{\"type\":\"content_block_start\",\"index\":{index},\"content_block\":{{\"type\":\"thinking\"}}}}\n\n"));
    }
    prefix.push_str("data: {\"type\":\"content_block_stop\",\"index\":1}\n\n");
    let raw = format!(
        "{prefix}event: message_delta\ndata: {{\"delta\":{{\"stop_reason\":\"refusal\"}}}}\n\n"
    );
    let (out, o) = collect(ready(attempt(raw, show(Messages)).await)).await;
    assert_eq!(o.ended, Ended::HandOver);
    for index in [0, 2] {
        prefix.push_str(&format!("event: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":{index}}}\n\n"));
    }
    assert_eq!(out, prefix);
}

#[tokio::test]
async fn splice_responses_sequences() {
    let start = "data: {\"type\":\"response.created\",\"sequence_number\":0}\n\n";
    let think = "data: {\"type\":\"response.output_item.added\",\"item\":{\"type\":\"reasoning\",\"encrypted_content\":\"opaque\"},\"sequence_number\":9,\"output_index\":2}\n\n";
    let filter = "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"content_filter\"}}}\n\n";
    let (out, o) = collect(ready(
        attempt(format!("{start}{think}{filter}"), show(Responses)).await,
    ))
    .await;
    assert_eq!(out, format!("{start}{think}"));
    assert!(o.timing.hidden_reasoning);
    let mut r = show(Responses);
    r.splice = o.splice;
    assert_eq!(r.splice.as_ref().unwrap().sequence(), 10);
    let text = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\",\"sequence_number\":0,\ndata: \"output_index\":0}\n\n";
    let stop = "data: {\"type\":\"response.completed\",\"sequence_number\":1}\n\n";
    let (out, o) = collect(ready(attempt(format!("{start}{text}{stop}"), r).await)).await;
    assert_eq!(
        out,
        format!(
            "{}{}",
            text.replace("number\":0", "number\":10")
                .replace("index\":0", "index\":3"),
            stop.replace("number\":1", "number\":11")
        )
    );
    assert_eq!(o.ended, Ended::Complete);
}
