use super::*;
use tokio::time::{advance, timeout};

const CREATED: &str =
    "event: response.created\ndata: {\"response\":{\"id\":\"r2\"},\"sequence_number\":0}\n\n";
const FAILED: &str = "event: response.failed\ndata: {\"type\":\"response.failed\",\"sequence_number\":1,\"response\":{\"id\":\"r2\",\"status\":\"failed\",\"error\":{\"code\":\"server_error\",\"message\":\"busy\"}}}\n\n";
const THINKING: &str = "data: {\"type\":\"response.reasoning_text.delta\",\"delta\":\"why\",\"output_index\":2,\"sequence_number\":9}\n\n";
const FILTERED: &str = "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"content_filter\"}},\"sequence_number\":10}\n\n";

async fn resume(alive: &mut KeepAlive, delay: u64) -> HoldRules {
    let mut first = rules(Responses);
    first.handover = true;
    first.hold_thinking = false;
    let up = reply(format!("{THINKING}{FILTERED}"));
    let p = ready(hold(up, first, alive).await);
    advance(Duration::from_secs(delay)).await;
    let (out, o) = collect(p).await;
    assert_eq!(out, THINKING);
    assert_eq!(o.ended, Ended::HandOver);
    let splice = o.splice.unwrap();
    assert_eq!((splice.sequence(), splice.offset()), (10, 3));
    let mut next = rules(Responses);
    next.splice = Some(splice);
    next
}

#[tokio::test]
async fn resumed_body_dropped_before_first_poll_keeps_held_usage() {
    use moepie_gateway::retry::resume::{Cut, plan};
    use moepie_protocol::{
        ir::{Event, Usage},
        quirks::Rules,
    };
    let mut echo = plan(
        Rules::new("", "", "m"),
        Messages,
        br#"{"messages":[{"role":"user","content":"hi"}]}"#,
        Cut {
            text: "hello",
            usage: Usage {
                input: Some(5),
                output: Some(2),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap()
    .echo;
    let data = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"b\",\"usage\":{\"input_tokens\":7,\"output_tokens\":4}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello world\"}}\n\n"
    );
    let pass = ready(attempt(data, rules(Messages)).await);
    let (tx, rx) = oneshot::channel();
    drop(pass.into_body(move |raw| assert!(tx.send(raw.usage).is_ok())));
    let held = rx.await.unwrap();
    assert_eq!((held.input, held.output), (Some(7), Some(4)));
    for _ in 0..2 {
        let _ = echo.filter(Event::Usage(held)).next();
        assert_eq!(
            (echo.usage().input, echo.usage().output),
            (Some(12), Some(6))
        );
    }
}

#[tokio::test(start_paused = true)]
async fn truncated_continuation_can_try_another_route() {
    let mut alive = KeepAlive::default();
    let r = resume(&mut alive, 0).await;
    let raw = format!("{CREATED}event: response.metadata\ndata: {{}}\n\ndata: {{\"delta\":\"hel");
    let f = failed(hold(reply(raw.clone()), r, &mut alive).await);
    assert_eq!(f.kind, Failed::Cut);
    assert_eq!(f.body, raw);
    assert!(alive.committed());
    let error = String::from_utf8(f.stream_error.unwrap().to_vec()).unwrap();
    assert!(error.contains("response.failed"));
    assert!(error.contains("\"sequence_number\":10"));
}

#[tokio::test(start_paused = true)]
async fn disconnect_after_a_named_stop_keeps_the_spliced_wire() {
    let mut alive = KeepAlive::default();
    let r = resume(&mut alive, 0).await;
    let stop = "event: response.done\n\n";
    let mut up = response(stream::iter([
        Ok(Bytes::from(format!("{CREATED}{stop}"))),
        Err(io::Error::other("cut")),
    ]));
    up.headers_mut()
        .insert("content-type", "text/event-stream".parse().unwrap());
    let (wire, o) = collect(ready(hold(up, r, &mut alive).await)).await;
    assert_eq!(o.ended, Ended::Complete);
    assert_eq!(wire, stop);
}

#[tokio::test(start_paused = true)]
async fn quiet_drains_received_chunk() {
    let mut alive = KeepAlive::default();
    let first = rules(Responses);
    advance(Duration::from_secs(240)).await;
    assert_eq!(
        failed(hold(reply(ERROR), first, &mut alive).await).effective_status,
        429
    );
    let raw = format!("{CREATED}{FAILED}");
    let f = failed(hold(reply(raw.clone()), rules(Responses), &mut alive).await);
    assert_eq!(f.kind, Failed::StreamError);
    assert_eq!(f.body, raw);
}

#[tokio::test(start_paused = true)]
async fn suppressed_start_never_commits() {
    let mut alive = KeepAlive::default();
    let r = resume(&mut alive, 0).await;
    let up = response(
        stream::iter([Ok(Bytes::from_static(CREATED.as_bytes()))]).chain(stream::once(async {
            tokio::time::sleep(Duration::from_secs(241)).await;
            Ok(Bytes::from_static(FAILED.as_bytes()))
        })),
    );
    let f = failed(hold(up, r, &mut alive).await);
    assert_eq!(f.kind, Failed::StreamError);
    assert_eq!(f.body, format!("{CREATED}{FAILED}"));
}

#[tokio::test(start_paused = true)]
async fn quiet_counts_from_last_delivery() {
    let (mut alive, mut comments) = KeepAlive::channel();
    let mut r = resume(&mut alive, 235).await;
    let start = r.started;
    r.first_wait = Some(Duration::from_secs(300));
    let frame = "event: response.metadata\ndata: {\"sequence_number\":1}\n\n";
    let up =
        response(stream::iter([Ok(Bytes::from_static(frame.as_bytes()))]).chain(stream::pending()));
    let p = ready(
        timeout(Duration::from_secs(241), hold(up, r, &mut alive))
            .await
            .unwrap(),
    );
    assert_eq!(start.elapsed(), Duration::from_secs(240));
    assert_eq!(comments.try_recv().unwrap(), ": keepalive\n");
    let mut body = p.into_body(|_| {}).into_data_stream();
    assert_eq!(
        body.next().await.unwrap().unwrap(),
        frame.replace(":1}", ":10}")
    );
}

#[tokio::test(start_paused = true)]
async fn later_reasoning_resets_quiet_but_comments_do_not() {
    let mut alive = KeepAlive::default();
    let mut r = rules(Responses);
    r.hold_thinking = false;
    r.handover = true;
    let up = reply(format!("{THINKING}{THINKING}: keepalive\n\n{FILTERED}"));
    let p = ready(hold(up, r, &mut alive).await);
    let (tx, rx) = oneshot::channel();
    let mut body = p
        .into_body(|o| assert!(tx.send(o).is_ok()))
        .into_data_stream();
    assert_eq!(body.next().await.unwrap().unwrap(), THINKING);
    advance(Duration::from_secs(100)).await;
    assert_eq!(body.next().await.unwrap().unwrap(), THINKING);
    let sent = Instant::now();
    advance(Duration::from_secs(20)).await;
    assert_eq!(body.next().await.unwrap().unwrap(), ": keepalive\n\n");
    assert!(body.next().await.is_none());
    let mut r = rules(Responses);
    r.splice = Some(rx.await.unwrap().splice.unwrap());
    let up = response(
        stream::iter([Ok(Bytes::from_static(THINKING.as_bytes()))]).chain(stream::pending()),
    );
    let _pass = ready(
        timeout(Duration::from_secs(241), hold(up, r, &mut alive))
            .await
            .unwrap(),
    );
    assert_eq!(sent.elapsed(), Duration::from_secs(240));
}

#[tokio::test(start_paused = true)]
async fn late_failure_keeps_sequence_and_original_evidence() {
    let text = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\",\"sequence_number\":0,\"output_index\":0}\n\n";
    let shifted = text
        .replace("number\":0", "number\":10")
        .replace("index\":0", "index\":3");
    for (code, kind) in [
        ("server_error", Failed::StreamError),
        ("content_policy_violation", Failed::Refused),
    ] {
        let mut alive = KeepAlive::default();
        let r = resume(&mut alive, 0).await;
        let error = FAILED.replace("server_error", code);
        let tail = error.replace("number\":1", "number\":11");
        let (out, o) = collect(ready(
            hold(reply(format!("{text}{error}")), r, &mut alive).await,
        ))
        .await;
        assert_eq!(out, format!("{shifted}{tail}"));
        let f = o.failure.unwrap();
        assert_eq!(f.kind, kind);
        assert_eq!(f.body, error);
        assert_eq!(f.stream_error.unwrap(), tail);
    }
}

#[tokio::test(start_paused = true)]
async fn loop_and_filter_use_one_sequence_each() {
    let mut alive = KeepAlive::default();
    let mut r = resume(&mut alive, 0).await;
    r.hold_thinking = false;
    let repeat = THINKING.replace("why", &"again. ".repeat(256));
    let (out, o) = collect(ready(
        hold(reply(format!("{THINKING}{repeat}")), r, &mut alive).await,
    ))
    .await;
    let wire = std::str::from_utf8(&out).unwrap();
    let seq: Vec<_> = wire
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|s| {
            serde_json::from_str::<serde_json::Value>(s).unwrap()["sequence_number"]
                .as_u64()
                .unwrap()
        })
        .collect();
    assert_eq!(seq, [10, 11, 12]);
    assert_eq!(o.failure.unwrap().kind, Failed::Looped);
    let mut r = resume(&mut alive, 0).await;
    r.hold_thinking = false;
    let (out, o) = collect(ready(
        hold(reply(format!("{THINKING}{FILTERED}")), r, &mut alive).await,
    ))
    .await;
    assert!(out.ends_with(FILTERED.replace("number\":10", "number\":11").as_bytes()));
    assert_eq!(o.failure.unwrap().kind, Failed::Refused);
}
