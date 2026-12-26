//! A second upstream response belongs to the original client stream.
use super::passing::wait_for;
#[path = "continued.rs"]
mod continued;
#[path = "stream_restart.rs"]
mod restart;
use super::*;

pub(super) const START: Step = (
    200,
    concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_a\",\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n"
    ),
);
const HALF: Step = (
    200,
    concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_b\",\"usage\":{\"input_tokens\":6,\"output_tokens\":1}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hel\"}}\n\n"
    ),
);
pub(super) const FINISH: Step = (
    200,
    concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_c\",\"usage\":{\"input_tokens\":7,\"output_tokens\":1}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello world\"}}\n\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":4}}\n\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    ),
);

async fn messages(steps: &[Step]) -> Rig {
    Rig::configured(
        steps,
        |p| {
            let b = &mut p[1];
            b.endpoints.anthropic = b.endpoints.chat.take();
            b.routing.insert(
                "maxConcurrency".into(),
                serde_json::value::to_raw_value(&1).unwrap(),
            );
            b.billing.insert(
                "budgets".into(),
                serde_json::value::to_raw_value(&json!([{"period":"day","usd":1000}])).unwrap(),
            );
        },
        true,
    )
    .await
}
fn responses() -> Value {
    json!({"model":"b/m","input":"go","max_output_tokens":4096,"stream":true})
}
async fn stream(r: &Rig, path: &str, body: Value) -> String {
    let reply = r.post(path, body).await;
    assert_eq!(reply.status(), 200, "{:?}", r.keys());
    reply.text().await.unwrap()
}
fn frames(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter_map(|s| serde_json::from_str(s).ok())
        .collect()
}

fn with_tool() -> Value {
    let mut body = responses();
    body["tools"] = json!([{"type":"function","name":"ping","parameters":{"type":"object"}}]);
    body
}

fn failed_text(text: &str, expected: &str) {
    let events = frames(text);
    let said: String = events.iter().filter_map(|e| e["delta"].as_str()).collect();
    assert_eq!(said, expected, "{text}");
    assert_eq!(events.last().unwrap()["type"], "response.failed", "{text}");
}

const NAMED_START: Step = (
    200,
    concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"model\":\"actual-before-wait\",\"id\":\"msg_a\",\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello<tool_ca\"}}\n\n"
    ),
);

#[tokio::test]
async fn resumed_shutdown_preserves_the_served_model() {
    let r = messages(&[NAMED_START]).await;
    let clock = frozen();
    let request = r
        .client
        .post(format!("{}/v1/responses", r.url))
        .json(&with_tool());
    let task = tokio::spawn(async move { request.send().await.unwrap().text().await.unwrap() });
    patience::waiting(&r, 1).await;
    r.sockets.drain();
    patience::until(|| task.is_finished()).await;
    let text = task.await.unwrap();
    drop(clock);
    failed_text(&text, "hello<tool_ca");
    assert_eq!(r.keys(), ["b1"]);
    ledger::settled(&r, 1).await;
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let row = db.request(1).unwrap().unwrap().record;
    db.close().unwrap();
    assert_eq!((row.status, row.input, row.output), (503, 5, 2));
    assert_eq!(row.served, "actual-before-wait");
}

#[tokio::test]
async fn resumed_key_denial_counts_the_delivered_segment_once() {
    const UNMETERED: Step = (
        200,
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
    );
    for (step, usage) in [(NAMED_START, (5, 2)), (UNMETERED, (0, 0))] {
        denied_after_text(step, usage).await;
    }
}

async fn denied_after_text(step: Step, usage: (i64, i64)) {
    let mut r = messages(&[step, OK]).await;
    let who = r.restricted([credentials::tokens(1)]).await;
    let db = rusqlite::Connection::open(r.home.path("usage.sqlite3")).unwrap();
    let clock = frozen();
    let request = r
        .client
        .post(format!("{}/v1/responses", r.url))
        .json(&with_tool());
    let first = tokio::spawn(async move { request.send().await.unwrap().text().await.unwrap() });
    patience::waiting(&r, 1).await;
    // Use up the released key quota while the delivered provider usage is pending.
    let other = r.post(CHAT, super::request("a/m")).await;
    assert_eq!(other.status(), 200);
    assert_eq!(
        other.json::<Value>().await.unwrap()["usage"]["prompt_tokens"],
        8
    );
    patience::until(|| {
        db.query_row("SELECT count(*) FROM calls", [], |row| row.get::<_, i64>(0))
            .unwrap()
            == 1
    })
    .await;
    let held: i64 = db
        .query_row(
            "SELECT count(*) FROM usage_holds WHERE subject='b'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    tokio::time::advance(Duration::from_millis(1002)).await;
    patience::until(|| first.is_finished()).await;
    let text = first.await.unwrap();
    drop(clock);
    let expected = if step == NAMED_START {
        "hello<tool_ca"
    } else {
        "hello"
    };
    failed_text(&text, expected);
    assert_eq!(r.keys(), ["b1", "a1"]);
    ledger::settled(&r, 2).await;
    r.gateway.services().shutdown().await.unwrap();
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    let row = ledger.request(2).unwrap().unwrap().record;
    assert_eq!((row.input, row.output), usage);
    assert_eq!((row.ttft_ms, row.first_text_ms), (1, 1));
    check_budget(&ledger, &who, usage.0 + usage.1);
    assert_eq!(held, 1);
    assert!(!row.rejected && !row.handed_on);
    assert_eq!(
        (row.status, row.err_type.as_str()),
        (429, "gateway_key_limit")
    );
    assert_eq!(row.error, "gateway key limit reached");
    assert_eq!(
        row.served,
        if step == NAMED_START {
            "actual-before-wait"
        } else {
            ""
        }
    );
    ledger.close().unwrap();
}

fn check_budget(ledger: &SqliteLedger, who: &moepie_core::access::Identity, delivered: i64) {
    use moepie_core::{
        budget::{Account, Limiter, Scope},
        clock::TimeZone,
    };
    let gate = Limiter::new(ledger).unwrap();
    let provider =
        moepie_core::budget::Limits::read(Ok(br#"[{"period":"day","cost":1000}]"#)).unwrap();
    for (scope, id, limits, tokens, calls) in [
        (
            Scope::Key,
            who.key_id.as_str(),
            &who.limits,
            10 + delivered,
            2,
        ),
        (Scope::Provider, "b", &provider, delivered, 1),
    ] {
        let entry = gate
            .status(
                Account { scope, id, limits },
                SystemClock.now(),
                &TimeZone::UTC,
            )
            .unwrap()[0];
        assert_eq!(
            (entry.tokens, entry.calls, entry.in_flight),
            (tokens, calls, 0),
            "{id}"
        );
    }
}

#[tokio::test]
async fn continuation_quiet_limit_uses_last_delivered_text_not_comments() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for emit_more in [false, true] {
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let (tx, rx) = tokio::sync::mpsc::channel::<Result<&'static str, std::io::Error>>(4);
        tx.send(Ok(START.1)).await.unwrap();
        let pending = Arc::new(Mutex::new(Some(rx)));
        let (base, server) = listen(Router::new().fallback(move || {
            count.fetch_add(1, Ordering::SeqCst);
            let source = pending.lock().unwrap().take();
            async move {
                let Some(rx) = source else {
                    return reply(FINISH);
                };
                let events = futures_util::stream::unfold(rx, |mut rx| async move {
                    rx.recv().await.map(|v| (v, rx))
                });
                Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(events))
                    .unwrap()
            }
        }))
        .await;
        let mut r = Rig::configured(
            &[],
            |p| {
                p[1].endpoints.chat = None;
                p[1].endpoints.anthropic = Some(base);
            },
            false,
        )
        .await;
        r.tasks.push(server);
        r.client = reqwest::Client::builder().no_proxy().build().unwrap();
        let _clock = frozen();
        let mut response = r.post("/v1/responses", responses()).await;
        let mut out = String::new();
        while !out.contains("hello") {
            out.push_str(&String::from_utf8_lossy(
                &response.chunk().await.unwrap().unwrap(),
            ));
        }
        tokio::time::advance(Duration::from_secs(239)).await;
        if emit_more {
            tx.send(Ok("data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"!\"}}\n\n")).await.unwrap();
            while !out.contains('!') {
                out.push_str(&String::from_utf8_lossy(
                    &response.chunk().await.unwrap().unwrap(),
                ));
            }
        }
        drop(tx);
        let tail = tokio::spawn(async move { response.text().await.unwrap() });
        patience::until(|| r.gateway.admission().lanes().values().all(|l| l.busy == 0)).await;
        tokio::time::advance(Duration::from_millis(1002)).await;
        patience::until(|| tail.is_finished()).await;
        out.push_str(&tail.await.unwrap());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            if emit_more { 2 } else { 1 },
            "{out}"
        );
        assert!(
            out.contains(if emit_more {
                "response.completed"
            } else {
                "response.failed"
            }),
            "{out}"
        );
    }
}

#[tokio::test]
async fn continuation_comments_during_headers_and_first_frame_share_one_clock() {
    for gemini in [false, true] {
        let (headers, waiting) = tokio::sync::oneshot::channel();
        let (frame, body) = tokio::sync::oneshot::channel();
        let gates = Arc::new(Mutex::new(Some((waiting, body))));
        let (reached, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (url, server) = listen(Router::new().fallback(move || {
            let step = if first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                None
            } else {
                Some(gates.lock().unwrap().take().unwrap())
            };
            let reached = reached.clone();
            async move {
                let Some((headers, frame)) = step else {
                    return reply(START);
                };
                reached.send(()).unwrap();
                let _ = headers.await;
                let stream = futures_util::stream::once(async move {
                    reached.send(()).unwrap();
                    let _ = frame.await;
                    Ok::<_, std::io::Error>(FINISH.1)
                });
                Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(stream))
                    .unwrap()
            }
        }))
        .await;
        let mut r = Rig::configured(
            &[],
            |p| {
                p[1].endpoints.chat = None;
                p[1].endpoints.anthropic = Some(url);
            },
            false,
        )
        .await;
        r.tasks.push(server);
        let _clock = frozen();
        let mut response = if gemini {
            r.post(
                "/v1beta/models/b/m:streamGenerateContent?alt=sse",
                json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
            )
            .await
        } else {
            r.post("/v1/responses", responses()).await
        };
        let content = Arc::new(Mutex::new(String::new()));
        let received = content.clone();
        let task = tokio::spawn(async move {
            while let Some(chunk) = response.chunk().await.unwrap() {
                received
                    .lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&chunk));
            }
        });
        patience::until(|| {
            content.lock().unwrap().contains("hello")
                && r.gateway.admission().lanes().values().all(|l| l.busy == 0)
        })
        .await;
        tokio::time::advance(Duration::from_millis(1002)).await;
        patience::until(|| !rx.is_empty()).await;
        rx.recv().await.unwrap();
        tokio::time::advance(Duration::from_millis(2002)).await;
        let comments = || content.lock().unwrap().matches(": keepalive\n").count();
        if !gemini {
            patience::until(|| comments() == 1).await;
        }
        headers.send(()).unwrap();
        patience::until(|| !rx.is_empty()).await;
        tokio::time::advance(Duration::from_millis(5002)).await;
        if !gemini {
            patience::until(|| comments() == 2).await;
        }
        frame.send(()).unwrap();
        patience::until(|| task.is_finished()).await;
        task.await.unwrap();
        assert_eq!(comments(), if gemini { 0 } else { 2 });
        let content = content.lock().unwrap();
        assert!(content.contains("world"));
        if !gemini {
            let (_, tail) = content.rsplit_once("response.completed").unwrap();
            assert!(!tail.contains(": keepalive"), "{content}");
        }
        r.idle();
    }
}

#[tokio::test]
async fn planned_retry_discards_unconfirmed_echo_even_if_prefill_fails() {
    // Only a mismatch confirms that a partial prefix is new text. Go's
    // continuation.unecho never flushes seen on a failed last segment.
    let mismatch = (
        200,
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hel!\"}}\n\n",
    );
    for (last, expected) in [
        ((400, "does not support prefill"), "hello"),
        (HALF, "hello"),
        (mismatch, "hellohel!"),
    ] {
        let r = messages(&[START, HALF, last]).await;
        let text = wait_for(
            &r,
            stream(&r, "/v1/responses", responses()),
            &[(1, 1), (2, 2)],
        )
        .await;
        let events = frames(&text);
        let said: String = events.iter().filter_map(|e| e["delta"].as_str()).collect();
        assert_eq!(r.keys(), ["b1"; 3]);
        assert_eq!(said, expected, "{text}");
        assert_eq!(events.last().unwrap()["type"], "response.failed");
        r.gateway.services().shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn two_cuts_keep_one_response_and_one_usage_total() {
    let r = messages(&[(400, "max_tokens limit 512"), START, HALF, FINISH]).await;
    let text = wait_for(
        &r,
        stream(&r, "/v1/responses", responses()),
        &[(2, 1), (3, 2)],
    )
    .await;
    let events = frames(&text);
    let deltas: String = events
        .iter()
        .filter(|e| e["type"] == "response.output_text.delta")
        .map(|e| e["delta"].as_str().unwrap())
        .collect();
    assert_eq!(deltas, "hello world", "{text}");
    assert_eq!(
        events
            .iter()
            .filter(|e| e["type"] == "response.created")
            .count(),
        1
    );
    for pair in events.windows(2) {
        assert_eq!(
            pair[1]["sequence_number"],
            pair[0]["sequence_number"].as_u64().unwrap() + 1
        );
    }
    let end = events.last().unwrap();
    assert_eq!(end["type"], "response.completed");
    assert_eq!(end["response"]["usage"]["input_tokens"], 18);
    assert_eq!(end["response"]["usage"]["output_tokens"], 7);
    assert_eq!(r.keys(), ["b1"; 4]);
    {
        let seen = r.seen.lock().unwrap();
        for (_, body) in &seen[2..] {
            assert_eq!(body["max_tokens"], 512);
            let turns = body["messages"].as_array().unwrap();
            assert_eq!(turns.len(), 2);
            assert_eq!(turns[1]["content"][0]["text"], "hello");
        }
    }
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
    let conn = rusqlite::Connection::open(r.home.path("usage.sqlite3")).unwrap();
    assert_eq!(ledger::holds(&conn), 0);
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let row = db.request(1).unwrap().unwrap().record;
    assert_eq!(
        (row.input, row.output, row.status, row.tries),
        (18, 7, 200, 4)
    );
    assert!(db.request(2).unwrap().is_none());
    db.close().unwrap();
}
#[tokio::test]
async fn refused_prefill_preserves_the_cut_and_disables_future_resume() {
    let r = messages(&[START, (400, "does not support prefill"), START, FINISH]).await;
    for i in 0..2 {
        let send = stream(&r, "/v1/responses", responses());
        let text = if i == 0 {
            wait_for(&r, send, &[(1, 1)]).await
        } else {
            send.await
        };
        assert!(
            text.contains("response.failed") && text.contains("hello"),
            "{text}"
        );
        assert!(!text.contains("does not support prefill"));
    }
    assert_eq!(r.keys(), ["b1"; 3]);
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn chat_prefix_keeps_message_blocks_and_uses_the_beta_root() {
    let cut = (
        200,
        concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"plan\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
            "data: {\"error\":{\"message\":\"stream reset\"}}\n\n"
        ),
    );
    let finish = (
        200,
        concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"second\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello world\"}}]}\n\n",
            "data: [DONE]\n\n"
        ),
    );
    let r = Rig::configured(
        &[cut, finish],
        |p| p[1].models.push("deepseek-test".into()),
        false,
    )
    .await;
    let mut body = request("b/deepseek-test");
    body["stream"] = true.into();
    body["max_tokens"] = 4096.into();
    let text = wait_for(&r, stream(&r, "/v1/messages", body), &[(1, 1)]).await;
    let events = frames(&text);
    let indices = |kind: &str| {
        events
            .iter()
            .filter(|e| e["type"] == kind)
            .map(|e| e["index"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(indices("content_block_start"), [0, 1], "{text}");
    assert_eq!(indices("content_block_stop"), [0, 1]);
    assert_eq!(events.last().unwrap()["type"], "message_stop");
    assert!(!text.contains("second"));
    let said: String = events
        .iter()
        .filter_map(|e| e["delta"]["text"].as_str())
        .collect();
    assert_eq!(said, "hello world");
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].1["fixture_path"], "/v1/chat/completions");
    assert_eq!(seen[1].1["fixture_path"], "/beta/chat/completions");
    let tail = seen[1].1["messages"].as_array().unwrap().last().unwrap();
    assert_eq!(tail["prefix"], true);
    assert_eq!(tail["reasoning_content"], "plan");
}

#[tokio::test]
async fn failed_resume_releases_only_the_last_streams_tool_text() {
    let refusal = (400, "does not support assistant message prefill");
    let second = (
        200,
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello again<tool_c\"}}\n\n",
    );
    for (next, expected) in [
        (None, "hello<tool_ca"),
        (Some((503, "temporary refusal")), "hello<tool_ca"),
        (Some(second), "hello again<tool_c"),
        (Some(HALF), "hello"),
    ] {
        let mut steps = vec![NAMED_START];
        steps.extend(next);
        steps.push(refusal);
        let r = messages(&steps).await;
        let waits = [(1, 1), (2, 2)];
        let text = wait_for(
            &r,
            stream(&r, "/v1/responses", with_tool()),
            &waits[..steps.len() - 1],
        )
        .await;
        failed_text(&text, expected);
        assert_eq!(r.keys().len(), steps.len());
        r.gateway.services().shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn cut_tool_text_is_held_until_the_retry_decision() {
    let body = with_tool();
    let r = messages(&[NAMED_START, FINISH]).await;
    let text = wait_for(&r, stream(&r, "/v1/responses", body.clone()), &[(1, 1)]).await;
    let events = frames(&text);
    let said: String = events.iter().filter_map(|e| e["delta"].as_str()).collect();
    assert_eq!(
        r.seen.lock().unwrap()[1].1["messages"][1]["content"][0]["text"],
        "hello"
    );
    assert_eq!(said, "hello world", "{text}");
    assert_eq!(
        events.last().unwrap()["response"]["output"][0]["content"][0]["text"],
        said
    );
    r.gateway.services().shutdown().await.unwrap();

    let r = messages(&[(200, "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hello<tool_ca\"}}\n\ndata: {\"type\":\"error\",\"error\":{\"code\":\"rejected\",\"message\":\"stop\"}}\n\n")]).await;
    let text = stream(&r, "/v1/responses", body).await;
    let events = frames(&text);
    let said: String = events.iter().filter_map(|e| e["delta"].as_str()).collect();
    assert_eq!(said, "hello<tool_ca");
    assert_eq!(r.keys(), ["b1"]);
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn coded_error_after_text_cannot_resume() {
    for error in [
        concat!(
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"visible\"}}\n\n",
            "data: {\"type\":\"error\",\"error\":{\"code\":\"rejected\",\"message\":\"unavailable\"}}\n\n"
        ),
        concat!(
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"visible\"}}\n\n",
            "data: {\"type\":\"error\",\"error\":{\"status\":400,\"message\":\"unavailable\"}}\n\n"
        ),
    ] {
        let r = messages(&[(200, error), FINISH]).await;
        let text = stream(&r, "/v1/responses", responses()).await;
        assert!(
            text.contains("visible") && text.contains("response.failed"),
            "{text}"
        );
        assert_eq!(r.keys(), ["b1"]);
        r.gateway.services().shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn held_effort_uses_only_the_status_from_the_event() {
    let unnamed = (
        200,
        "data: {\"error\":{\"message\":\"Invalid reasoning_effort expected one of low, high\"}}\n\n",
    );
    let explicit = (
        200,
        "data: {\"error\":{\"status\":502,\"message\":\"Invalid reasoning_effort expected one of low, high\"}}\n\n",
    );
    for first in [unnamed, explicit] {
        let r = Rig::new(&[first, OK]).await;
        let mut body = request("a/m");
        body["stream"] = true.into();
        body["reasoning_effort"] = "none".into();
        stream(&r, CHAT, body).await;
        let retry = first == unnamed;
        assert_eq!(r.keys(), if retry { ["a1", "a1"] } else { ["a1", "a2"] });
        assert_eq!(
            r.seen.lock().unwrap()[1].1["reasoning_effort"],
            if retry { "low" } else { "none" }
        );
    }
}
