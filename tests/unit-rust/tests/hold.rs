use axum::{
    body::{Bytes, to_bytes},
    http::Response,
};
use futures_util::{StreamExt, stream};
use moepie_gateway::hold::*;
use moepie_protocol::Protocol::{self, *};
use std::{io, time::Duration};
use tokio::{sync::oneshot, time::Instant};

#[path = "hold/continuing.rs"]
mod continuing;
#[path = "hold/deadlines.rs"]
mod deadlines;
#[path = "hold/http.rs"]
mod http;
#[path = "hold/lifecycle.rs"]
mod lifecycle;
#[path = "hold/loops.rs"]
mod loops;
#[path = "hold/metadata.rs"]
mod metadata;
#[path = "hold/oracle.rs"]
mod oracle;
#[path = "hold/regressions.rs"]
mod regressions;
#[path = "hold/splice.rs"]
mod splice;
#[path = "hold/thinking.rs"]
mod thinking;
#[path = "hold/whole.rs"]
mod whole;

fn rules(p: Protocol) -> HoldRules {
    HoldRules::new(p, Instant::now())
}
fn response(
    s: impl futures_util::Stream<Item = io::Result<Bytes>> + Send + 'static,
) -> reqwest::Response {
    Response::builder()
        .body(reqwest::Body::wrap_stream(s))
        .unwrap()
        .into()
}
fn reply(bytes: impl Into<Bytes>) -> reqwest::Response {
    response(stream::iter([Ok(bytes.into())]))
}
async fn attempt(b: impl Into<Bytes>, r: HoldRules) -> Held {
    hold(reply(b), r, &mut KeepAlive::default()).await
}
fn ready(h: Held) -> Passing {
    match h {
        Held::Ready(p) => p,
        Held::Failed(f) => panic!("unexpected {:?}", f.kind),
    }
}
fn failed(h: Held) -> Failure {
    match h {
        Held::Ready(_) => panic!("unexpected release"),
        Held::Failed(f) => *f,
    }
}
async fn collect(p: Passing) -> (Bytes, Outcome) {
    let (tx, rx) = oneshot::channel();
    let body = p.into_body(move |o| assert!(tx.send(o).is_ok()));
    let b = to_bytes(body, 16 << 20).await.unwrap();
    (b, rx.await.unwrap())
}

const TEXT: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n";
const THINK: &str = "data: {\"choices\":[{\"delta\":{\"reasoning\":\"why\"}}]}\n\n";
const ERROR: &str = "data: {\"error\":{\"code\":429,\"message\":\"busy\"}}\n\n";
const FILTER: &str = "data: {\"choices\":[{\"finish_reason\":\"content_filter\"}]}\n\n";
const DONE: &str = "data:[DONE]\n\n";
const STOP: &str = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";

fn chunks(events: &[&str], mode: u8) -> reqwest::Response {
    let mut out = Vec::new();
    let mut seed = std::env::var("MOEPIE_HOLD_SEED").map_or(0x5d02_u32, |v| v.parse().unwrap());
    let mut b = Bytes::from(events.concat());
    let mut i = 0;
    while !b.is_empty() {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let n = match mode {
            0 => 1,
            1 => events[i].len(),
            2 => 1 + seed as usize % 79,
            _ => b.len(),
        };
        out.push(Ok(b.split_to(n.min(b.len()))));
        i += 1;
    }
    response(stream::iter(out))
}

#[tokio::test]
async fn split_matrix() {
    for (p, first, end, refusal) in [
        (Chat, TEXT, DONE, FILTER),
        (
            Messages,
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"你好\"}}\r\n\r\n",
            "event: message_stop\ndata: {}\n\n",
            "event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"refusal\"}}\n\n",
        ),
        (
            Responses,
            "event: response.output_text.delta\ndata: {\"delta\":\"hi\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\"}}\n\n",
            "event: response.incomplete\ndata: {\"response\":{\"incomplete_details\":{\"reason\":\"content_filter\"}}}\n\n",
        ),
        (
            Gemini,
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hi\"}]}}]}\n\n",
            "data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n",
            "data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}\n\n",
        ),
    ] {
        let pre = "id: 7\r\nretry: 12\r\n: comment\r\n\r\n";
        for (frames, kind) in [
            (vec![pre, first, end], None),
            (vec![pre, ERROR], Some(Failed::StreamError)),
            (vec![pre, refusal], Some(Failed::Refused)),
            (vec![pre, first, ERROR], None),
        ] {
            let mut expected = None;
            for mode in 0..4 {
                let h = hold(chunks(&frames, mode), rules(p), &mut KeepAlive::default()).await;
                if let Some(k) = kind {
                    let f = failed(h);
                    assert_eq!(f.kind, k, "{p:?}/{mode}");
                    assert_eq!(f.body, frames.concat());
                    assert_eq!(
                        f.effective_status,
                        if k == Failed::Refused { 400 } else { 429 }
                    );
                } else {
                    let pass = ready(h);
                    assert!(pass.streaming);
                    let (bytes, o) = collect(pass).await;
                    if frames[2] == ERROR {
                        assert_eq!(o.ended, Ended::Failed);
                        assert!(bytes.starts_with(format!("{pre}{first}").as_bytes()));
                        assert!(String::from_utf8_lossy(&bytes).contains("429"));
                    } else {
                        assert_eq!(o.ended, Ended::Complete);
                        assert_eq!(bytes, frames.concat());
                    }
                    assert_eq!(&bytes, expected.get_or_insert_with(|| bytes.clone()));
                }
            }
        }
    }
}

#[tokio::test]
async fn empty_end() {
    for (p, raw, whole) in [
        (
            Chat,
            STOP,
            r#"{"choices":[{"message":{"content":""},"finish_reason":"stop"}]}"#,
        ),
        (
            Messages,
            "event: message_delta\ndata: {\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n",
            r#"{"content":[],"stop_reason":"end_turn"}"#,
        ),
        (
            Responses,
            "event: response.completed\ndata: {\"response\":{\"status\":\"completed\",\"output\":[]}}\n\n",
            r#"{"status":"completed","output":[]}"#,
        ),
        (
            Gemini,
            "data: {\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n",
            r#"{"candidates":[{"finishReason":"STOP"}]}"#,
        ),
    ] {
        for b in [raw, whole] {
            assert_eq!(failed(attempt(b, rules(p)).await).kind, Failed::Empty);
        }
    }
    for b in [
        format!("{THINK}{STOP}"),
        STOP.replace("stop", "length"),
        STOP.replace("{}", "{\"tool_calls\":[{}]}"),
    ] {
        assert_eq!(
            collect(ready(attempt(b.clone(), rules(Chat)).await))
                .await
                .0,
            b
        );
    }
}

#[tokio::test]
async fn whole_cut_and_hold_limit() {
    let whole = || {
        let mut r = rules(Chat);
        r.whole = true;
        r
    };
    assert_eq!(failed(attempt(TEXT, whole()).await).kind, Failed::Cut);
    let b = format!("{TEXT}{DONE}");
    for mode in 0..4 {
        let mut r = whole();
        r.whole_limit = b.len() - 1;
        let f = failed(hold(chunks(&[TEXT, DONE], mode), r, &mut KeepAlive::default()).await);
        assert_eq!(f.kind, Failed::Limit);
        assert!(f.body.len() < b.len());
    }
    let mut r = whole();
    r.whole_limit = b.len();
    assert_eq!(collect(ready(attempt(b.clone(), r).await)).await.0, b);
    let mut r = rules(Responses);
    r.whole = true;
    assert_eq!(
        failed(attempt("data: {\"type\":\"response.incomplete\"}\n\n", r).await).kind,
        Failed::Cut
    );
    let mut r = whole();
    r.whole_limit = 5;
    assert_eq!(failed(attempt("{\"x\":1}", r).await).kind, Failed::Limit);
}

#[tokio::test]
async fn failure_bytes_and_refusal_facts() {
    let raw = format!(
        "{{\"error\":{{\"message\":\"{}\",\"code\":429}},\"extra\":17}}",
        "x".repeat(100_000)
    );
    let upstream = Response::builder()
        .status(429)
        .header("retry-after", "999999")
        .header("x-upstream", "other")
        .body(raw.clone())
        .unwrap();
    let f = failed(hold(upstream.into(), rules(Chat), &mut KeepAlive::default()).await);
    assert_eq!(
        (f.status, f.effective_status, f.kind),
        (429, 429, Failed::Http)
    );
    assert_eq!(f.body, raw);
    assert_eq!(f.headers["retry-after"], "999999");
    assert_eq!(f.headers["x-upstream"], "other");
    let json = r#"{"stop_reason":"refusal","usage":{"input_tokens":3,"output_tokens":7}}"#;
    let f = failed(attempt(json, rules(Messages)).await);
    assert_eq!(f.usage.unwrap().output, Some(7));
    assert!(f.refusal.is_some());
    let used = "data: {\"usage\":{\"completion_tokens\":19},\"choices\":[]}\n\n";
    for mode in 0..4 {
        let frames = [THINK, FILTER, used, DONE];
        let f = failed(
            hold(
                chunks(&frames, mode),
                rules(Chat),
                &mut KeepAlive::default(),
            )
            .await,
        );
        assert_eq!(f.kind, Failed::Refused);
        assert_eq!(f.body, frames.concat());
        assert_eq!(f.usage.unwrap().output, Some(19));
    }
    let up = Response::builder()
        .header("x-magpie-named-status", "503")
        .body(TEXT)
        .unwrap();
    let f = failed(hold(up.into(), rules(Chat), &mut KeepAlive::default()).await);
    assert_eq!((f.status, f.effective_status), (200, 503));
    assert_eq!(f.body, TEXT);
    let up = Response::builder()
        .status(403)
        .header("x-magpie-refused", "1")
        .body("denied")
        .unwrap();
    let f = failed(hold(up.into(), rules(Chat), &mut KeepAlive::default()).await);
    assert_eq!(f.kind, Failed::Refused);
    assert_eq!(f.headers["x-magpie-refused"], "1");
    let up = Response::builder()
        .header("x-magpie-refused", "1")
        .header("x-magpie-zdr-refused", "1")
        .header("content-type", "application/json")
        .body(TEXT)
        .unwrap();
    let pass = ready(hold(up.into(), rules(Chat), &mut KeepAlive::default()).await);
    assert!(pass.streaming);
    assert!(!pass.headers.contains_key("x-magpie-refused"));
    assert!(!pass.headers.contains_key("x-magpie-zdr-refused"));
}

#[tokio::test]
async fn held_thinking_last_member_and_after_text() {
    let b = format!("{THINK}{FILTER}");
    assert_eq!(
        failed(attempt(b.clone(), rules(Chat)).await).kind,
        Failed::Refused
    );
    let mut r = rules(Chat);
    r.last = true;
    let (out, o) = collect(ready(attempt(b, r).await)).await;
    assert_eq!(out, format!("{THINK}{FILTER}"));
    assert_eq!(o.ended, Ended::Failed);
    assert!(o.splice.is_none());
    let mut last = rules(Chat);
    last.last = true;
    assert_eq!(collect(ready(attempt(STOP, last).await)).await.0, STOP);
    let mut r = rules(Chat);
    r.handover = true;
    let b = format!("{TEXT}{FILTER}{DONE}");
    let (out, o) = collect(ready(attempt(b.clone(), r).await)).await;
    assert_eq!(out, b);
    assert_eq!(o.ended, Ended::Complete);
    assert!(o.splice.is_none());
}

#[tokio::test(start_paused = true)]
async fn open_error_and_large_success() {
    let pending = |b: &'static str| {
        response(stream::iter([Ok(Bytes::from_static(b.as_bytes()))]).chain(stream::pending()))
    };
    let h = tokio::time::timeout(
        Duration::from_secs(1),
        hold(pending(ERROR), rules(Chat), &mut KeepAlive::default()),
    )
    .await
    .unwrap();
    assert_eq!(failed(h).effective_status, 429);
    let finish_error = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"error\"}]}\n\n";
    let f = failed(
        tokio::time::timeout(
            Duration::from_secs(1),
            hold(
                pending(finish_error),
                rules(Chat),
                &mut KeepAlive::default(),
            ),
        )
        .await
        .unwrap(),
    );
    assert_eq!((f.kind, f.effective_status), (Failed::StreamError, 502));
    let mut alive = KeepAlive::default();
    let start = Instant::now();
    let f = tokio::time::timeout(
        Duration::from_secs(6),
        hold(pending(FILTER), rules(Chat), &mut alive),
    )
    .await
    .unwrap();
    assert_eq!(failed(f).kind, Failed::Refused);
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    let start = Instant::now();
    let p = ready(hold(pending(DONE), rules(Chat), &mut alive).await);
    let (out, o) = tokio::time::timeout(Duration::from_secs(6), collect(p))
        .await
        .unwrap();
    assert_eq!(out, DONE);
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    assert_eq!(o.timing.elapsed, Duration::ZERO);
    assert_eq!(o.ended, Ended::Complete);
    let (up, closed, _) = lifecycle::stalled(Some(TEXT));
    let p = ready(
        tokio::time::timeout(
            Duration::from_secs(1),
            hold(up, rules(Chat), &mut KeepAlive::default()),
        )
        .await
        .unwrap(),
    );
    drop(p);
    assert!(closed.await.is_err());
    let large = format!(
        "{{\"choices\":[{{\"message\":{{\"content\":\"{}\"}}}}],\"usage\":{{\"completion_tokens\":33}}}}",
        "y".repeat(2 << 20)
    );
    let (out, o) = collect(ready(attempt(large.clone(), rules(Chat)).await)).await;
    assert_eq!(out, large);
    assert_eq!(o.usage.output, Some(33));
    let huge = format!(
        "{{\"padding\":\"{}\",\"error\":{{\"code\":429}}}}",
        "z".repeat(1 << 20)
    );
    assert_eq!(
        failed(attempt(huge, rules(Chat)).await).effective_status,
        429
    );
}
