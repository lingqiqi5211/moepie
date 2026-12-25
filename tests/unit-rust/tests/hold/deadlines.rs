use super::*;
use tokio::time::{advance, timeout};

fn declared(body: impl Into<Bytes>) -> reqwest::Response {
    let mut up = reply(body);
    up.headers_mut()
        .insert("content-type", "text/event-stream".parse().unwrap());
    up
}

#[tokio::test]
async fn truncated_stream_is_not_json() {
    for p in [Chat, Responses, Messages, Gemini] {
        for raw in ["da", "event", "\r\n", " ", "{\"incomplete\":"] {
            for last in [false, true] {
                let mut r = rules(p);
                r.last = last;
                let f = failed(hold(declared(raw), r, &mut KeepAlive::default()).await);
                assert_eq!((f.kind, f.effective_status), (Failed::Cut, 502));
                assert_eq!(f.body, raw);
            }
        }
        let valid = " \r\n{\"ok\":true}";
        let p = ready(hold(declared(valid), rules(p), &mut KeepAlive::default()).await);
        assert!(!p.streaming);
        assert_eq!(collect(p).await.0, valid);
    }
}

#[tokio::test]
async fn truncated_first_data_line_is_a_cut() {
    for raw in [
        "data:",
        "event: response.created",
        "data: {\"choices\":[",
        "data: [DON",
        ": keepalive\n\n",
    ] {
        let mut r = rules(Chat);
        r.last = true;
        let f = failed(hold(declared(raw), r, &mut KeepAlive::default()).await);
        assert_eq!((f.kind, f.effective_status), (Failed::Cut, 502));
        assert_eq!(f.body, raw);
    }
    for raw in [TEXT.trim_end(), "data: [DONE]"] {
        let mut r = rules(Chat);
        r.last = true;
        let p = ready(hold(declared(raw), r, &mut KeepAlive::default()).await);
        assert!(p.streaming);
        assert_eq!(collect(p).await.0, raw);
    }
}

#[tokio::test]
async fn delimited_opaque_data_is_not_an_eof_cut() {
    let raw = format!("data: {{\n\n{TEXT}{DONE}");
    let (out, outcome) = collect(ready(attempt(raw.clone(), rules(Chat)).await)).await;
    assert_eq!(out, raw);
    assert_eq!(outcome.ended, Ended::Complete);
}

#[tokio::test]
async fn cut_after_preamble_is_retryable() {
    for (protocol, preamble) in [
        (
            Chat,
            "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n",
        ),
        (Messages, "event: message_start\ndata: {}\n\n"),
        (Responses, "event: response.created\ndata: {}\n\n"),
    ] {
        let raw = format!("{preamble}data: {{\"delta\":\"hel");
        for up in [declared(raw.clone()), reply(raw.clone())] {
            let f = failed(hold(up, rules(protocol), &mut KeepAlive::default()).await);
            assert_eq!((f.kind, f.effective_status), (Failed::Cut, 502));
            assert_eq!(f.body, raw);
            assert!(f.stream_error.is_none());
        }
    }
}

#[tokio::test]
async fn cut_after_delivery_needs_a_terminal_event() {
    let partial = "data: {\"delta\":\"hel";
    let (out, o) = collect(ready(
        attempt(format!("{TEXT}{partial}"), rules(Chat)).await,
    ))
    .await;
    assert_eq!(o.ended, Ended::Failed);
    let f = o.failure.unwrap();
    assert_eq!((f.kind, f.body.as_ref()), (Failed::Cut, partial.as_bytes()));
    assert_eq!(out, [TEXT.as_bytes(), &f.stream_error.unwrap()].concat());
    for whole in [true, false] {
        let mut r = rules(Chat);
        r.whole = whole;
        let upstream = declared(format!("{TEXT}{DONE}{partial}"));
        let (out, o) = collect(ready(hold(upstream, r, &mut KeepAlive::default()).await)).await;
        assert_eq!(o.ended, Ended::Complete);
        assert!(out.starts_with(format!("{TEXT}{DONE}").as_bytes()));
    }
}

#[tokio::test(start_paused = true)]
async fn silent_json_headers_count_as_started() {
    let mut r = rules(Chat);
    r.first_wait = Some(Duration::from_secs(10));
    let mut up = response(stream::pending());
    up.headers_mut()
        .insert("content-type", "application/json".parse().unwrap());
    let (mut alive, mut comments) = KeepAlive::channel();
    assert!(
        timeout(Duration::from_secs(30), hold(up, r, &mut alive))
            .await
            .is_err()
    );
    assert!(comments.try_recv().is_err());
    assert!(!alive.committed());
}

const USAGE: &str = "data: {\"usage\":{\"completion_tokens\":50},\"choices\":[]}\n\n";

#[tokio::test(start_paused = true)]
async fn held_tail_drains_entire_chunk_at_deadline() {
    for first in [DONE, FILTER] {
        let up = response(
            stream::iter([Ok(Bytes::from_static(first.as_bytes()))])
                .chain(stream::once(async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Ok(Bytes::from(format!(": relay\n\n{USAGE}")))
                }))
                .chain(stream::iter([Ok(Bytes::from_static(ERROR.as_bytes()))])),
        );
        let mut r = rules(Chat);
        r.whole = true;
        let start = r.started;
        let held = hold(up, r, &mut KeepAlive::default()).await;
        let expected = format!("{first}: relay\n\n{USAGE}");
        if first == FILTER {
            let f = failed(held);
            assert_eq!(f.kind, Failed::Refused);
            assert_eq!(f.body, expected);
            assert_eq!(f.usage.unwrap().output, Some(50));
        } else {
            let (wire, o) = collect(ready(held)).await;
            assert_eq!(wire, expected);
            assert_eq!(o.usage.output, Some(50));
            assert_eq!(o.ended, Ended::Complete);
        }
        assert_eq!(start.elapsed(), Duration::from_secs(5));
    }
}

#[tokio::test(start_paused = true)]
async fn passing_tail_stops_after_4096_ready_chunks() {
    let tail = stream::iter((0..4097).map(|i| Ok(Bytes::from(format!(": {i}\n\n")))));
    let up = response(stream::iter([Ok(Bytes::from_static(DONE.as_bytes()))]).chain(tail));
    let pass = ready(hold(up, rules(Chat), &mut KeepAlive::default()).await);
    advance(Duration::from_secs(6)).await;
    let (wire, o) = collect(pass).await;
    let expected = (0..4096).map(|i| format!(": {i}\n\n")).collect::<String>();
    assert_eq!(wire.len(), DONE.len() + expected.len());
    assert_eq!(wire, format!("{DONE}{expected}"));
    assert_eq!(o.ended, Ended::Complete);
}

#[tokio::test(start_paused = true)]
async fn slow_reader_keeps_ready_tail() {
    let (tx, rx) = oneshot::channel();
    let up = response(
        stream::iter(
            [TEXT, DONE, &USAGE[..10], &USAGE[10..]].map(|s| Ok(Bytes::from_static(s.as_bytes()))),
        )
        .chain(stream::pending()),
    );
    let p = ready(hold(up, rules(Chat), &mut KeepAlive::default()).await);
    let mut body = p
        .into_body(|o| assert!(tx.send(o).is_ok()))
        .into_data_stream();
    assert_eq!(body.next().await.unwrap().unwrap(), TEXT);
    assert_eq!(body.next().await.unwrap().unwrap(), DONE);
    advance(Duration::from_secs(6)).await;
    let now = Instant::now();
    assert_eq!(body.next().await.unwrap().unwrap(), USAGE);
    assert!(body.next().await.is_none());
    assert_eq!(now.elapsed(), Duration::ZERO);
    let o = rx.await.unwrap();
    assert_eq!(o.ended, Ended::Complete);
    assert_eq!(o.usage.output, Some(50));
}

#[tokio::test(start_paused = true)]
async fn passing_tail_budget_does_not_restart() {
    let up = response(
        stream::iter([Ok(Bytes::from(format!("{TEXT}{DONE}")))])
            .chain(stream::once(async {
                tokio::time::sleep(Duration::from_secs(4)).await;
                Ok(Bytes::from_static(USAGE.as_bytes()))
            }))
            .chain(stream::pending()),
    );
    let now = Instant::now();
    let (b, o) = collect(ready(
        hold(up, rules(Chat), &mut KeepAlive::default()).await,
    ))
    .await;
    assert_eq!(now.elapsed(), Duration::from_secs(5));
    assert_eq!(b, format!("{TEXT}{DONE}{USAGE}"));
    assert_eq!(o.usage.output, Some(50));
}
