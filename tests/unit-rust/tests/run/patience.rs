use super::*;
use moepie_core::clock::{Clock as _, Timestamp};
use tokio::time::Instant;

pub(super) struct Clock(Timestamp, Instant);
impl Clock {
    pub fn new() -> Self {
        Self(SystemClock.now(), Instant::now())
    }
}
impl moepie_core::clock::Clock for Clock {
    fn now(&self) -> Timestamp {
        self.0.checked_add(self.1.elapsed()).unwrap()
    }
}
async fn advance(d: Duration) {
    // Tokio rounds deadlines up to the next millisecond.
    tokio::time::advance(d + Duration::from_millis(2)).await;
    tokio::task::yield_now().await;
}
pub(super) async fn until(check: impl Fn() -> bool) {
    // Tokio time stays paused while the OS and SQLite worker catch up.
    let start = std::time::Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "condition timed out"
        );
        tokio::task::yield_now().await;
    }
}
pub(super) async fn waiting(r: &Rig, n: usize) {
    until(|| r.keys().len() == n && r.gateway.admission().lanes().values().all(|l| l.busy == 0))
        .await;
    assert_eq!(r.gateway.trace().busy().requests, 1);
}
fn send(r: &Rig, model: &str, stream: bool) -> JoinHandle<reqwest::Response> {
    let mut body = request(model);
    body["stream"] = stream.into();
    let post = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .post(format!("{}{CHAT}", r.url))
        .json(&body);
    tokio::spawn(async move { post.send().await.unwrap() })
}
const SHORT: Step = (503, "temporary failure");
const NINE: Step = (503, "busy for nine");
#[tokio::test]
async fn round_waits_for_exhaustion_and_each_members_reset() {
    let r = Rig::new(&[NINE, SHORT, OK]).await;
    let _clock = frozen();
    let task = send(&r, "a/m", false);
    waiting(&r, 2).await;
    tokio::time::advance(Duration::from_millis(1999)).await;
    assert_eq!(r.keys(), ["a1", "a2"]);
    advance(Duration::from_millis(1)).await;
    until(|| task.is_finished()).await;
    assert_eq!(task.await.unwrap().status(), 200);
    assert_eq!(r.keys(), ["a1", "a2", "a2"]);
    r.idle();
}
#[tokio::test]
async fn responses_quiet_time_counts_before_the_first_comment() {
    for native in [false, true] {
        let r = Rig::configured(
            &[(8, ""), OK],
            |p| {
                p[1].options.patience_seconds = 240;
                if native {
                    p[1].endpoints.responses = p[1].endpoints.chat.take();
                }
            },
            false,
        )
        .await;
        let _clock = frozen();
        let response = r
            .post(
                "/v1/responses",
                json!({"model":"b/m","stream":true,"input":"hello"}),
            )
            .await;
        assert_eq!(response.status(), 503, "native={native}");
        assert_eq!(r.keys(), ["b1"]);
        r.idle();
    }
}

#[tokio::test]
async fn deferred_non_overload_survives_a_nonbusy_failure() {
    for (budget, steps, seconds, keys) in [
        (
            10,
            vec![NINE, SHORT, (401, "bad key"), OK],
            2,
            vec!["a1", "a2", "a2", "a1"],
        ),
        (8, vec![NINE, NINE, OK], 8, vec!["a1", "a2", "a1"]),
        (90, vec![BUSY, SHORT, OK], 2, vec!["a1", "a2", "a2"]),
    ] {
        let r = Rig::configured(&steps, |p| p[0].options.patience_seconds = budget, false).await;
        let _clock = frozen();
        let task = send(&r, "a/m", false);
        waiting(&r, 2).await;
        advance(Duration::from_secs(seconds)).await;
        until(|| task.is_finished()).await;
        assert_eq!(task.await.unwrap().status(), 200);
        assert_eq!(r.keys(), keys);
        r.idle();
    }
}

#[tokio::test]
async fn paid_wait_writes_the_final_status_without_billing_twice() {
    let paid = (
        503,
        r#"{"error":{"message":"paid wait"},"usage":{"prompt_tokens":6,"completion_tokens":2}}"#,
    );
    for drain in [true, false] {
        use moepie_core::routes::admission::Limits;
        let r = Rig::configured(
            &[paid],
            |p| {
                p[1].routing.insert(
                    "maxConcurrency".into(),
                    serde_json::value::to_raw_value(&1).unwrap(),
                );
            },
            true,
        )
        .await;
        let _clock = frozen();
        let lane = format!(
            "b#{}",
            r.frame.generation.providers.get("b").unwrap().keys[0].id
        );
        let admission = r.gateway.admission();
        admission.configure(
            &lane,
            Limits::checked(
                moepie_core::routes::admission::Concurrency {
                    provider: Some(1),
                    plugin: 0,
                    account: None,
                },
                0,
                0,
                0,
            )
            .unwrap(),
        );
        let earlier = admission.acquire("b", &lane).await.unwrap();
        let task = send(&r, "b/m", true);
        until(|| admission.lanes().values().any(|l| l.waiting == 1)).await;
        advance(Duration::from_millis(250)).await;
        drop(earlier);
        waiting(&r, 1).await;
        advance(Duration::from_secs(3)).await;
        until(|| task.is_finished()).await;
        let response = task.await.unwrap();
        if drain {
            r.sockets.drain();
            assert!(
                response
                    .text()
                    .await
                    .unwrap()
                    .contains("gateway shutting down")
            );
        } else {
            drop(response);
        }
        until(|| r.gateway.trace().busy().requests == 0).await;
        drop(_clock);
        r.gateway.services().shutdown().await.unwrap();
        let ledger = SqliteLedger::open(r.home.home()).unwrap();
        let first = ledger.request(1).unwrap().unwrap().record;
        assert!(first.handed_on);
        assert_eq!((first.input, first.output), (6, 2));
        let end = ledger.request(2).unwrap().unwrap().record;
        assert_eq!((first.provider.as_str(), first.tries), ("b", 1));
        assert!(first.up_bytes > 0);
        assert_eq!(first.queued_ms, 252);
        assert!(end.provider.is_empty() && end.provider_key_id.is_empty());
        assert!(end.served.is_empty() && end.upstream.is_empty());
        assert_eq!(end.requested, "b/m");
        assert_eq!((end.tries, end.up_bytes, end.queued_ms), (0, 0, 0));
        assert!(end.attempts.is_empty());
        assert!(!end.handed_on);
        assert_eq!(
            (end.status, end.input, end.output),
            (if drain { 503 } else { 499 }, 0, 0)
        );
        assert!(ledger.request(3).unwrap().is_none());
        ledger.close().unwrap();
    }
}

#[tokio::test]
async fn budget_expires_across_rounds_not_per_retry() {
    let r = Rig::configured(
        &[SHORT, SHORT, SHORT, SHORT],
        |p| p[0].options.patience_seconds = 5,
        false,
    )
    .await;
    let _clock = frozen();
    let task = send(&r, "a/m", false);
    waiting(&r, 2).await;
    advance(Duration::from_secs(2)).await;
    until(|| task.is_finished()).await;
    assert_eq!(task.await.unwrap().status(), 503);
    assert_eq!(r.keys(), ["a1", "a2", "a1", "a2"]);
    r.idle();
}
#[tokio::test]
async fn last_overload_answers_with_the_remaining_cooldown() {
    let r = Rig::configured(&[BUSY, OK], |p| p[1].options.patience_seconds = 29, false).await;
    let _clock = frozen();
    let task = send(&r, "b/m", false);
    waiting(&r, 1).await;
    advance(Duration::from_secs(29)).await;
    let reply = task.await.unwrap();
    assert_eq!(r.keys(), ["b1"]);
    assert_eq!(reply.status(), 503);
    assert_eq!(reply.headers()["retry-after"], "1");
    // The old upstream response can yield the same delay, but must not be replayed.
    let text = reply.text().await.unwrap();
    assert!(
        text.contains("all routes temporarily unavailable"),
        "{text}"
    );
    assert!(!text.contains("high demand"), "{text}");
}

#[tokio::test]
async fn sent_failure_uses_earliest_cooldown_when_header_is_absent() {
    let r = Rig::configured(
        &[BUSY, (10, BUSY.1)],
        |p| p[0].options.patience_seconds = -1,
        false,
    )
    .await;
    let _clock = frozen();
    let reply = r.post(CHAT, request("a/m")).await;
    assert_eq!(r.keys(), ["a1", "a2"]);
    assert_eq!(reply.status(), 503);
    // The first lane has 24.75 seconds left when the second one fails.
    assert_eq!(reply.headers()["retry-after"], "25");
    assert!(reply.text().await.unwrap().contains("high demand"));
}
#[tokio::test]
async fn sent_failure_preserves_vendor_cooldown_without_waiting() {
    let r = Rig::configured(
        &[BUSY, (10, "overloaded for thirty")],
        |p| p[0].options.patience_seconds = -1,
        false,
    )
    .await;
    let _clock = frozen();
    let reply = r.post(CHAT, request("a/m")).await;
    assert_eq!(r.keys(), ["a1", "a2"]);
    assert_eq!(reply.status(), 503);
    assert_eq!(reply.headers()["retry-after"], "30");
}
#[tokio::test]
async fn overload_obeys_cooldown_and_only_two_asks() {
    // The second cooldown ends at 90s. Leave room for a third attempt so
    // only the per-lane limit can prevent it, not the default 60s window.
    let r = Rig::configured(
        &[BUSY, BUSY, OK],
        |p| p[1].options.patience_seconds = 120,
        false,
    )
    .await;
    let _clock = frozen();
    let task = send(&r, "b/m", false);
    waiting(&r, 1).await;
    advance(Duration::from_secs(29)).await;
    assert_eq!(r.keys(), ["b1"]);
    advance(Duration::from_secs(1)).await;
    until(|| task.is_finished()).await;
    let response = task.await.unwrap();
    assert_eq!(response.status(), 503);
    assert_eq!(response.headers()["retry-after"], "60");
    assert_eq!(r.keys(), ["b1", "b1"]);
    r.idle();
}
#[tokio::test]
async fn kept_arrival_is_not_busy() {
    let late = (
        400,
        r#"{"error":{"code":"invalid_request","message":"The request body did not arrive in time."}}"#,
    );
    let r = Rig::new(&[OK, late, OK]).await;
    for _ in 0..2 {
        let reply = r
            .client
            .post(format!("{}{CHAT}", r.url))
            .header("x-magpie-session", "fixture")
            .json(&request("keep"))
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
    }
    assert_eq!(r.keys(), ["a1", "a1", "a2"]);
}

#[tokio::test]
async fn kept_overload_counts_both_attempts_before_waiting() {
    let r = Rig::new(&[OK, BUSY, BUSY, QUOTA, QUOTA, OK]).await;
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let send_turn = || {
        let post = client
            .post(format!("{}{CHAT}", r.url))
            .header("x-magpie-session", "fixture")
            .json(&request("keep"));
        tokio::spawn(async move { post.send().await.unwrap() })
    };
    assert_eq!(send_turn().await.unwrap().status(), 200);
    let _clock = frozen();
    let task = send_turn();
    waiting(&r, 2).await;
    advance(Duration::from_secs(1)).await;
    until(|| {
        task.is_finished()
            || r.keys().len() == 5 && r.gateway.admission().lanes().values().all(|l| l.busy == 0)
    })
    .await;
    advance(Duration::from_secs(31)).await;
    until(|| task.is_finished() || r.keys().len() > 5).await;
    assert_eq!(r.keys(), ["a1", "a1", "a1", "a2", "b1"]);
    assert_eq!(task.await.unwrap().status(), 503);
    r.idle();
}

#[tokio::test]
async fn kept_retry_waits_without_a_permit_and_can_drain() {
    for drain in [false, true] {
        let r = Rig::new(&[OK, SHORT, OK]).await;
        let send_kept = || {
            let post = r
                .client
                .post(format!("{}{CHAT}", r.url))
                .header("x-magpie-session", "fixture")
                .json(&request("keep"));
            tokio::spawn(async move { post.send().await.unwrap() })
        };
        assert_eq!(send_kept().await.unwrap().status(), 200);
        let _clock = frozen();
        let task = send_kept();
        waiting(&r, 2).await;
        tokio::time::advance(Duration::from_millis(999)).await;
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
        assert_eq!(r.keys(), ["a1", "a1"]);
        assert!(!task.is_finished());
        if drain {
            r.sockets.drain();
        } else {
            advance(Duration::from_millis(1)).await;
        }
        until(|| task.is_finished()).await;
        assert_eq!(task.await.unwrap().status(), if drain { 503 } else { 200 });
        assert_eq!(r.keys(), vec!["a1"; if drain { 2 } else { 3 }]);
        r.idle();
    }
}
#[tokio::test]
async fn drain_interrupts_a_wait_without_retrying() {
    let r = Rig::new(&[NINE, OK]).await;
    let _clock = frozen();
    let task = send(&r, "b/m", false);
    waiting(&r, 1).await;
    r.sockets.drain();
    until(|| task.is_finished()).await;
    let response = task.await.unwrap();
    assert_eq!(response.status(), 503);
    assert!(response.text().await.unwrap().contains("shutting down"));
    assert_eq!(r.keys(), ["b1"]);
    r.idle();
}
#[tokio::test]
async fn resumed_chat_does_not_open_a_second_assistant_turn() {
    const START: &str = "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_first\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n";
    const END: &str = "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_second\"}}\n\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello world\"}}\n\ndata: {\"type\":\"message_stop\"}\n\n";
    let r = Rig::configured(
        &[(200, START), (200, END)],
        |p| {
            p[1].endpoints.anthropic = p[1].endpoints.chat.take();
        },
        false,
    )
    .await;
    let mut body = request("b/m");
    body["stream"] = true.into();
    let text = super::passing::wait_for(
        &r,
        async { r.post(CHAT, body).await.text().await.unwrap() },
        &[(1, 1)],
    )
    .await;
    let frames: Vec<Value> = text
        .lines()
        .filter_map(|s| s.strip_prefix("data: "))
        .filter(|s| *s != "[DONE]")
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let deltas: Vec<_> = frames.iter().map(|v| &v["choices"][0]["delta"]).collect();
    assert_eq!(
        deltas.iter().filter(|d| d["role"] == "assistant").count(),
        1,
        "{text}"
    );
    assert_eq!(
        deltas
            .iter()
            .filter_map(|d| d["content"].as_str())
            .collect::<Vec<_>>(),
        ["", "hello", " world"],
        "{text}"
    );
    assert_eq!(text.matches("[DONE]").count(), 1);
    assert_eq!(r.keys(), ["b1", "b1"]);
}

#[tokio::test]
async fn committed_error_opens_with_the_requested_model() {
    for path in [CHAT, "/v1/messages"] {
        let r = Rig::new(&[NINE, (400, "final error")]).await;
        let _clock = frozen();
        let mut body = request("b/m");
        body["stream"] = true.into();
        body["max_tokens"] = 32.into();
        let post = r.client.post(format!("{}{path}", r.url)).json(&body);
        let task = tokio::spawn(async move { post.send().await.unwrap() });
        waiting(&r, 1).await;
        advance(Duration::from_secs(3)).await;
        let mut response = task.await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.chunk().await.unwrap().unwrap(), ": keepalive\n");
        advance(Duration::from_secs(6)).await;
        let body = response.text().await.unwrap();
        let frames: Vec<Value> = body
            .lines()
            .filter_map(|s| s.strip_prefix("data: "))
            .filter(|s| *s != "[DONE]")
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(frames.len(), 2, "{body}");
        if path == CHAT {
            assert_eq!(frames[0]["model"], "b/m");
            assert_eq!(frames[0]["choices"][0]["delta"]["role"], "assistant");
            assert_eq!(frames[0]["choices"][0]["delta"]["content"], "");
        } else {
            assert_eq!(frames[0]["type"], "message_start");
            assert_eq!(frames[0]["message"]["model"], "b/m");
        }
        assert_eq!(frames[1]["error"]["message"], "final error");
        assert_eq!(r.keys(), ["b1", "b1"]);
    }
}

#[tokio::test]
async fn comment_commits_stream_and_error_stays_in_band() {
    let r = Rig::new(&[NINE, (400, "final error")]).await;
    let _clock = frozen();
    let task = send(&r, "b/m", true);
    waiting(&r, 1).await;
    advance(Duration::from_secs(3)).await;
    until(|| task.is_finished()).await;
    let mut response = task.await.unwrap();
    assert_eq!(response.status(), 200);
    // No member is being asked between rounds.
    assert!(!response.headers().contains_key("x-magpie-provider"));
    assert!(!response.headers().contains_key("x-magpie-model"));
    assert_eq!(response.chunk().await.unwrap().unwrap(), ": keepalive\n");
    advance(Duration::from_secs(5)).await;
    assert_eq!(response.chunk().await.unwrap().unwrap(), ": keepalive\n");
    assert_eq!(r.keys(), ["b1"]);
    advance(Duration::from_secs(1)).await;
    until(|| r.gateway.trace().busy().requests == 0).await;
    let body = response.text().await.unwrap();
    assert!(
        body.contains("data:") && body.contains("final error"),
        "{body}"
    );
    assert_eq!(r.keys(), ["b1", "b1"]);
    r.idle();
}
#[tokio::test]
async fn responses_declines_a_pause_that_would_cross_four_minutes() {
    // The first attempt takes 5s before patience starts. A 9s + 230s pause
    // fits the member budget but would leave the Responses client quiet for 244s.
    let r = Rig::configured(
        &[(5, ""), (503, "back later"), OK],
        |p| {
            p[1].options.patience_seconds = 240;
            p[1].endpoints.responses = p[1].endpoints.chat.take();
        },
        false,
    )
    .await;
    let _clock = frozen();
    let post = r
        .client
        .post(format!("{}/v1/responses", r.url))
        .json(&json!({"input":"hi","model":"b/m","stream":true}));
    let task = tokio::spawn(async move { post.send().await.unwrap() });
    waiting(&r, 1).await;
    advance(Duration::from_secs(3)).await;
    until(|| task.is_finished()).await;
    let mut response = task.await.unwrap();
    assert_eq!(response.chunk().await.unwrap().unwrap(), ": keepalive\n");
    advance(Duration::from_secs(6)).await;
    until(|| r.gateway.trace().busy().requests == 0).await;
    let body = response.text().await.unwrap();
    assert!(body.contains("\"model\":\"b/m\""), "{body}");
    assert!(
        body.contains("response.failed") && body.contains("back later"),
        "{body}"
    );
    assert_eq!(r.keys(), ["b1", "b1"]);
}
#[tokio::test]
async fn cancellation_during_pause_releases_reservations_and_records_gone() {
    let (mut r, url, db) = super::ledger::broken(&[NINE, NINE, OK]).await;
    db.execute_batch("DROP TRIGGER fault").unwrap();
    r.url = url;
    let _clock = frozen();
    let task = send(&r, "a/m", true);
    waiting(&r, 2).await;
    until(|| super::ledger::holds(&db) == 0).await;
    advance(Duration::from_secs(3)).await;
    until(|| task.is_finished()).await;
    drop(task.await.unwrap());
    until(|| r.gateway.trace().busy().requests == 0).await;
    drop(_clock);
    r.gateway.services().shutdown().await.unwrap();
    assert_eq!(r.keys(), ["a1", "a2"]);
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    assert_eq!(ledger.request(1).unwrap().unwrap().record.status, 499);
    assert!(ledger.request(2).unwrap().is_none());
    r.idle();
}
