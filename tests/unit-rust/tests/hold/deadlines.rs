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
