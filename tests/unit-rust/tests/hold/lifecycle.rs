use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::task::Poll;
use tokio::time::{advance, sleep};

pub(super) fn stalled(
    first: Option<&'static str>,
) -> (reqwest::Response, oneshot::Receiver<()>, Arc<AtomicUsize>) {
    let (tx, rx) = oneshot::channel();
    let n = Arc::new(AtomicUsize::new(0));
    let polls = n.clone();
    let tail = stream::poll_fn(move |_| {
        let _ = &tx;
        polls.fetch_add(1, Ordering::Relaxed);
        Poll::Pending
    });
    (
        response(stream::iter(first.map(|s| Ok(Bytes::from_static(s.as_bytes())))).chain(tail)),
        rx,
        n,
    )
}

#[tokio::test(start_paused = true)]
async fn finish_once() {
    for consume in 0..3 {
        let metered = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}],\"usage\":{\"prompt_tokens\":11}}\n\n";
        let (up, mut closed, polls) = stalled(Some(metered));
        let p = ready(hold(up, rules(Chat), &mut KeepAlive::default()).await);
        let (tx, rx) = oneshot::channel();
        let mut body = p
            .into_body(move |o| assert!(tx.send(o).is_ok()))
            .into_data_stream();
        if consume != 0 {
            assert_eq!(body.next().await.unwrap().unwrap(), metered);
        }
        advance(Duration::from_secs(30)).await;
        assert_eq!(polls.load(Ordering::Relaxed), 0);
        if consume == 2 {
            assert_eq!(body.next().await.unwrap().unwrap(), ": keepalive\n");
            assert!(futures_util::poll!(body.next()).is_pending());
            assert!(polls.load(Ordering::Relaxed) > 0);
        }
        assert!(matches!(
            closed.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        drop(body);
        assert!(
            closed
                .try_recv()
                .is_err_and(|e| e == oneshot::error::TryRecvError::Closed)
        );
        let o = rx.await.unwrap();
        assert_eq!(o.ended, Ended::Disconnected);
        assert_eq!(o.usage.input, Some(11));
        assert_eq!(o.timing.elapsed, Duration::from_secs(30));
    }
    // Clients may close on the terminal record without polling EOF.
    for consumed in [false, true] {
        let (up, closed, _) = stalled(Some(DONE));
        let pass = ready(hold(up, rules(Chat), &mut KeepAlive::default()).await);
        let (tx, rx) = oneshot::channel();
        let mut body = pass
            .into_body(move |o| tx.send(o.ended).unwrap())
            .into_data_stream();
        if consumed {
            assert_eq!(body.next().await.unwrap().unwrap(), DONE);
        }
        drop(body);
        assert!(closed.await.is_err());
        assert_eq!(
            rx.await.unwrap(),
            if consumed {
                Ended::Complete
            } else {
                Ended::Disconnected
            }
        );
    }
    let (up, closed, _) = stalled(None);
    let mut alive = KeepAlive::default();
    let mut fut = Box::pin(hold(up, rules(Chat), &mut alive));
    assert!(futures_util::poll!(&mut fut).is_pending());
    drop(fut);
    assert!(closed.await.is_err());
}

#[tokio::test(start_paused = true)]
async fn stale_comments_do_not_start_or_extend_a_new_idle_window() {
    let (mut alive, mut comments) = KeepAlive::channel();
    alive.comment(Chat);
    assert_eq!(comments.try_recv().unwrap(), ": keepalive\n");
    advance(Duration::from_secs(301)).await;
    let (up, closed, _) = stalled(None);
    let mut pending = Box::pin(hold(up, rules(Chat), &mut alive));
    assert!(futures_util::poll!(&mut pending).is_pending());
    assert!(comments.try_recv().is_err());
    advance(Duration::from_secs(3)).await;
    assert!(futures_util::poll!(&mut pending).is_pending());
    assert_eq!(comments.try_recv().unwrap(), ": keepalive\n");
    // The timer scheduled at second eight is overdue when polled at second 300.
    advance(Duration::from_secs(297)).await;
    assert!(futures_util::poll!(&mut pending).is_pending());
    assert!(comments.try_recv().is_err());
    drop(pending);
    assert!(closed.await.is_err());
}

#[tokio::test(start_paused = true)]
async fn quiet_stream_silent_timeout_and_committed_error() {
    for p in [Chat, Messages, Responses, Gemini] {
        let mut r = rules(p);
        r.first_wait = Some(Duration::from_secs(11));
        let (mut alive, mut comments) = KeepAlive::channel();
        advance(Duration::from_secs(2)).await;
        let (up, closed, _) = stalled(Some(": hello\n\n"));
        let mut fut = Box::pin(hold(up, r, &mut alive));
        for elapsed in [2, 3, 7, 8] {
            if elapsed > 2 {
                advance(Duration::from_secs(if elapsed == 7 { 4 } else { 1 })).await;
            }
            assert!(futures_util::poll!(&mut fut).is_pending());
            let expected = matches!(elapsed, 3 | 8) && p != Gemini;
            assert_eq!(
                comments.try_recv().ok().as_deref(),
                expected.then_some(b": keepalive\n".as_slice())
            );
        }
        let f = failed(fut.await);
        assert!(closed.await.is_err());
        assert_eq!(f.kind, Failed::Slow);
        assert_eq!(f.timing.elapsed, Duration::from_secs(11));
        assert_eq!(alive.committed(), p != Gemini);
        assert_eq!(f.stream_error.is_some(), p != Gemini);
        if let Some(b) = f.stream_error {
            let s = String::from_utf8_lossy(&b);
            assert!(s.contains("504") && s.contains("data:"));
            if p == Responses {
                assert!(s.contains("response.failed"));
            }
        }
    }
    let mut alive = KeepAlive::default();
    alive.mark_open();
    let f = failed(hold(reply(ERROR), rules(Chat), &mut alive).await);
    assert_eq!(f.status, 200);
    assert!(f.stream_error.unwrap().starts_with(b"data: "));
}

#[tokio::test]
async fn stream_end() {
    let cut = |b: &'static str| {
        response(stream::iter([
            Ok(Bytes::from_static(b.as_bytes())),
            Err(io::Error::other("cut")),
        ]))
    };
    let f = failed(hold(cut(THINK), rules(Chat), &mut KeepAlive::default()).await);
    assert_eq!(f.kind, Failed::Cut);
    let (out, o) = collect(ready(
        hold(cut(TEXT), rules(Chat), &mut KeepAlive::default()).await,
    ))
    .await;
    assert_eq!(o.ended, Ended::Failed);
    assert_eq!(o.failure.unwrap().kind, Failed::Cut);
    assert!(out.starts_with(TEXT.as_bytes()));
    assert!(String::from_utf8_lossy(&out).contains("error"));
    assert!(!String::from_utf8_lossy(&out).contains("finish_reason"));
    assert_eq!(
        collect(ready(attempt(TEXT, rules(Chat)).await))
            .await
            .1
            .ended,
        Ended::Complete
    );
    assert_eq!(
        collect(ready(
            hold(cut("data:[DONE]\n"), rules(Chat), &mut KeepAlive::default()).await
        ))
        .await
        .1
        .ended,
        Ended::Complete
    );
}

#[tokio::test(start_paused = true)]
async fn first_token_kinds_and_burst_timing() {
    let usage = "data: {\"choices\":[],\"usage\":{\"completion_tokens\":7,\"completion_tokens_details\":{\"reasoning_tokens\":2}}}\n\n";
    let frames = [": hello\n\n", THINK, THINK, TEXT, TEXT, TEXT, usage, DONE];
    let up = response(stream::iter(frames).then(|s| async move {
        sleep(Duration::from_millis(100)).await;
        Ok(Bytes::from_static(s.as_bytes()))
    }));
    let mut r = rules(Chat);
    r.first_wait = Some(Duration::from_millis(250));
    let (out, o) = collect(ready(hold(up, r, &mut KeepAlive::default()).await)).await;
    assert_eq!(out, frames.concat());
    assert_eq!(o.usage.output, Some(7));
    assert_eq!(o.usage.reasoning, Some(2));
    let ms = |n| Some(Duration::from_millis(n));
    assert_eq!(o.timing.first, ms(200));
    assert_eq!(o.timing.first_text, ms(400));
    assert_eq!(o.timing.reasoning_start, ms(200));
    assert!(!o.timing.hidden_reasoning);
    assert_eq!(o.timing.flow, ms(250));
    assert_eq!(o.timing.elapsed, Duration::from_millis(800));
    let (_, burst) = collect(ready(attempt(frames.concat(), rules(Chat)).await)).await;
    assert_eq!(burst.timing.flow, ms(1));
    assert_eq!(burst.timing.reasoning_start, None);
    let (_, o) = collect(ready(
        attempt(r#"{"choices":[{"message":{"content":"hi"}}]}"#, rules(Chat)).await,
    ))
    .await;
    assert!(o.timing.first.is_none());
}
