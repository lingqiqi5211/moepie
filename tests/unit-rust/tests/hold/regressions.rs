use super::*;
use serde_json::{Value, json};
use tokio::time::{advance, timeout};

const CREATED: &str = "event: response.created\ndata: {\"response\":{\"id\":\"resp_first\",\"created_at\":17},\"sequence_number\":3}\n\n";
const DELTA: &str =
    "event: response.output_text.delta\ndata: {\"delta\":\"hello\",\"sequence_number\":7}\n\n";
const FAILED: &str = "event: response.failed\r\ndata: {\"sequence_number\":8,\"response\":{\"id\":\"resp_first\",\"status\":\"failed\",\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"too long\"}}}\r\n\r\n";

fn open(raw: impl Into<Bytes>) -> reqwest::Response {
    response(stream::iter([Ok(raw.into())]).chain(stream::pending()))
}

#[tokio::test(start_paused = true)]
async fn empty_open_and_prompt_only() {
    let input = "data: {\"usage\":{\"prompt_tokens\":41}}\n\n";
    let h = timeout(
        Duration::from_secs(1),
        hold(
            open(format!("{input}{STOP}")),
            rules(Chat),
            &mut KeepAlive::default(),
        ),
    )
    .await
    .unwrap();
    let f = failed(h);
    assert_eq!(f.kind, Failed::Empty);
    assert_eq!(f.usage.unwrap().input, Some(41));
    let raw=json!({"choices":[{"finish_reason":"stop","message":{"content":""}}],"usage":{"prompt_tokens":41}}).to_string();
    let f = failed(attempt(raw, rules(Chat)).await);
    assert_eq!(f.kind, Failed::Empty);
    assert_eq!(f.usage.unwrap().input, Some(41));
}

#[tokio::test]
async fn quoted_error_is_text() {
    let message = json!({"choices":[{"delta":{"content":"HTTP 429: content_filter, upstream error, too many requests"}}]});
    let raw = format!("data: {message}\n\n{DONE}");
    let (out, o) = collect(ready(attempt(raw.clone(), rules(Chat)).await)).await;
    assert_eq!(out, raw);
    assert_eq!(o.ended, Ended::Complete);
}

#[tokio::test]
async fn late_errors_keep_the_wire() {
    for (p, start, error) in [
        (Chat, TEXT, ERROR),
        (Responses, DELTA, FAILED),
        (
            Messages,
            "event: content_block_delta\ndata: {\"delta\":{\"type\":\"text_delta\",\"text\":\"hi\"}}\n\n",
            "event: error\ndata: {\"error\":{\"type\":\"busy\",\"message\":\"busy\"}}\n\n",
        ),
        (
            Gemini,
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hello\"}]}}]}\n\n",
            ERROR,
        ),
    ] {
        for mode in 0..4 {
            let up = chunks(&[start, error], mode);
            let (b, o) = collect(ready(hold(up, rules(p), &mut KeepAlive::default()).await)).await;
            assert_eq!(o.ended, Ended::Failed);
            let failure = o.failure.unwrap();
            assert_eq!(failure.body, error);
            assert_eq!(b, format!("{start}{error}"), "{p:?}/{mode}");
            assert_eq!(failure.stream_error.unwrap(), error);
        }
    }
}

#[tokio::test]
async fn cut_bounds_response_id_in_bytes() {
    for (suffix, keep) in [("a", true), ("ab", false)] {
        let id = format!("{}{suffix}", "界".repeat(85));
        let created = CREATED.replace("resp_first", &id);
        let prefix = format!("{created}{DELTA}");
        let (wire, outcome) = collect(ready(attempt(prefix.clone(), rules(Responses)).await)).await;
        let failure = outcome.failure.unwrap();
        assert_eq!(failure.kind, Failed::Cut);
        let error = failure.stream_error.unwrap();
        assert_eq!(wire, [prefix.as_bytes(), &error].concat());
        let value: Value = serde_json::from_slice(
            error
                .strip_prefix(b"event: response.failed\ndata: ")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            value["response"]["id"],
            if keep { id.as_str() } else { "resp_hold" }
        );
        assert_eq!(value["sequence_number"], 8);
    }
}

#[tokio::test]
async fn cut_continues_response_identity() {
    let prefix = format!("{CREATED}{DELTA}");
    let (b, o) = collect(ready(attempt(prefix.clone(), rules(Responses)).await)).await;
    assert_eq!(o.failure.unwrap().kind, Failed::Cut);
    let tail = std::str::from_utf8(b.strip_prefix(prefix.as_bytes()).unwrap()).unwrap();
    let raw = tail.strip_prefix("event: response.failed\ndata: ").unwrap();
    let v: Value = serde_json::from_str(raw).unwrap();
    assert_eq!(v["response"]["id"], "resp_first");
    assert_eq!(v["response"]["created_at"], 17);
    assert_eq!(v["sequence_number"], 8);
    assert_eq!(v["response"]["status"], "failed");
}

#[tokio::test]
async fn empty_summary_after_output() {
    let tail = "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n";
    assert_eq!(
        failed(attempt(tail, rules(Responses)).await).effective_status,
        502
    );
    for whole in [false, true] {
        let mut r = rules(Responses);
        r.whole = whole;
        let raw = format!("{DELTA}{tail}");
        let (b, o) = collect(ready(attempt(raw.clone(), r).await)).await;
        assert_eq!(o.ended, Ended::Complete);
        assert_eq!(b, raw);
    }
}

#[tokio::test]
async fn named_chat_and_gemini_content() {
    for (p,raw) in [(Chat,format!("event: message\n{TEXT}event: message\n{STOP}")),
        (Gemini,"event: message\ndata: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hi\"}]},\"finishReason\":\"STOP\"}]}\n\n".to_owned())] {
        let (b,o)=collect(ready(attempt(raw.clone(),rules(p)).await)).await;
        assert_eq!(b,raw);
        assert_eq!(o.ended,Ended::Complete);
        assert!(o.timing.first_text.is_some());
    }
}

#[tokio::test]
async fn named_stream_failures() {
    for (p, raw, kind) in [
        (Chat, FILTER, Failed::Refused),
        (
            Chat,
            "data: {\"choices\":[{\"finish_reason\":\"error\"}]}\n\n",
            Failed::StreamError,
        ),
        (
            Gemini,
            "data: {\"candidates\":[{\"finishReason\":\"SAFETY\"}]}\n\n",
            Failed::Refused,
        ),
    ] {
        let f = failed(attempt(format!("event: message\n{raw}"), rules(p)).await);
        assert_eq!(f.kind, kind);
    }
    for p in [Chat, Gemini] {
        let raw = "event: error\ndata: {\"type\":\"message\",\"message\":\"bad\"}\n\n";
        assert_eq!(
            failed(attempt(raw, rules(p)).await).kind,
            Failed::StreamError
        );
    }
}

#[tokio::test]
async fn placeholder_fields_are_not_content() {
    let first = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"node\",\"tool_calls\":[]},\"finish_reason\":\"\"}]}\n\n";
    let end = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"tool_calls\":[]},\"finish_reason\":\"content_filter\"}]}\n\n";
    let f = failed(attempt(format!("{first}{end}{DONE}"), rules(Chat)).await);
    assert_eq!(f.kind, Failed::Refused);
    assert_eq!(f.body, format!("{first}{end}{DONE}"));
    assert_eq!(
        failed(attempt(end.replace("content_filter", "stop"), rules(Chat)).await).kind,
        Failed::Empty
    );
}

#[tokio::test]
async fn zero_byte_event_stream() {
    for p in [Chat, Responses, Messages, Gemini] {
        for whole in [false, true] {
            let mut r = rules(p);
            r.whole = whole;
            r.last = true;
            let up = Response::builder()
                .header("content-type", "text/event-stream; charset=utf-8")
                .body("")
                .unwrap();
            assert_eq!(
                failed(hold(up.into(), r, &mut KeepAlive::default()).await).kind,
                Failed::Cut
            );
        }
    }
}

#[tokio::test]
async fn large_chat_status() {
    for (reason, expected) in [
        ("content_filter", Failed::Refused),
        ("error", Failed::StreamError),
    ] {
        let raw=json!({"choices":[{"message":{"content":"","reasoning_content":"y".repeat(1<<20)},"finish_reason":reason}],"usage":{"completion_tokens":27}}).to_string();
        let f = failed(attempt(raw.clone(), rules(Chat)).await);
        assert_eq!(f.kind, expected);
        assert_eq!(f.usage.unwrap().output, Some(27));
        assert_eq!(f.body, raw);
    }
    for error in [json!({}), json!("")] {
        let raw=json!({"choices":[{"message":{"content":"y".repeat(1<<20)},"finish_reason":"content_filter"}],"error":error}).to_string();
        let (b, o) = collect(ready(attempt(raw.clone(), rules(Chat)).await)).await;
        assert_eq!(b, raw);
        assert_eq!(o.ended, Ended::Complete);
    }
}

#[tokio::test]
async fn large_gemini_refusal() {
    let raw=json!({"candidates":[{"content":{"parts":[]},"finishReason":"SAFETY"}],"padding":"x".repeat(1<<20)}).to_string();
    assert_eq!(
        failed(attempt(raw, rules(Gemini)).await).kind,
        Failed::Refused
    );
}

#[tokio::test(start_paused = true)]
async fn whole_terminal_has_one_tail_budget() {
    let mut r = rules(Chat);
    r.whole = true;
    let start = r.started;
    let raw = format!("{TEXT}{DONE}");
    let usage = "data: {\"usage\":{\"completion_tokens\":17}}\n\n";
    let up = response(
        stream::iter([Ok(Bytes::from(raw.clone()))])
            .chain(stream::once(async move {
                tokio::time::sleep(Duration::from_secs(4)).await;
                Ok(Bytes::from_static(usage.as_bytes()))
            }))
            .chain(stream::pending()),
    );
    let h = timeout(
        Duration::from_secs(6),
        hold(up, r, &mut KeepAlive::default()),
    )
    .await
    .unwrap();
    let (b, o) = collect(ready(h)).await;
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    assert_eq!(b, format!("{raw}{usage}"));
    assert_eq!(o.usage.output, Some(17));
    assert_eq!(o.ended, Ended::Complete);
    assert_eq!(o.timing.elapsed, Duration::ZERO);
}

#[tokio::test(start_paused = true)]
async fn framework_only_handover() {
    let mut r = rules(Responses);
    r.handover = true;
    let later = stream::once(async {
        tokio::time::sleep(Duration::from_secs(241)).await;
        Ok(Bytes::from_static(
            b"data: {\"type\":\"response.metadata\",\"safety_buffering\":true}\n\n",
        ))
    });
    let refusal = FAILED.replace("context_length_exceeded", "content_policy_violation");
    let up = response(
        stream::iter([Ok(Bytes::from_static(CREATED.as_bytes()))])
            .chain(later)
            .chain(stream::iter([Ok(Bytes::from(refusal))])),
    );
    let (b, o) = collect(ready(hold(up, r, &mut KeepAlive::default()).await)).await;
    assert_eq!(o.ended, Ended::HandOver);
    assert_eq!(o.splice.unwrap().sequence(), 4);
    assert!(!String::from_utf8_lossy(&b).contains("response.failed"));
}

#[tokio::test(start_paused = true)]
async fn silent_responses_release_across_attempts() {
    let mut alive = KeepAlive::default();
    let first = rules(Responses);
    let started = first.started;
    advance(Duration::from_secs(30)).await;
    assert_eq!(
        failed(hold(reply(ERROR), first, &mut alive).await).effective_status,
        429
    );
    let pass = ready(
        timeout(
            Duration::from_secs(211),
            hold(open(CREATED), rules(Responses), &mut alive),
        )
        .await
        .unwrap(),
    );
    assert_eq!(started.elapsed(), Duration::from_secs(240));
    let mut stream = pass
        .into_body(|o| assert_eq!(o.ended, Ended::Disconnected))
        .into_data_stream();
    assert_eq!(stream.next().await.unwrap().unwrap(), CREATED);
}

#[tokio::test(start_paused = true)]
async fn detected_stream_restores_deadlines() {
    let mut r = rules(Chat);
    r.first_wait = Some(Duration::from_secs(10));
    let (mut alive, mut comments) = KeepAlive::channel();
    let mut up = open("data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n");
    up.headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    let f = failed(
        timeout(Duration::from_secs(11), hold(up, r, &mut alive))
            .await
            .unwrap(),
    );
    assert_eq!(f.kind, Failed::Slow);
    assert_eq!(f.timing.elapsed, Duration::from_secs(10));
    assert_eq!(comments.try_recv().unwrap(), ": keepalive\n");
    assert!(f.stream_error.is_some());
}
