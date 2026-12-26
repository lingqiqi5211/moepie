//! Checks across the boundary between selecting a route and extending a reply.
use super::*;

#[tokio::test]
async fn opening_comment_keeps_its_deadline_across_the_cut() {
    let (release, start) = tokio::sync::oneshot::channel();
    let gate = Arc::new(Mutex::new(Some(start)));
    let (base, server) = listen(Router::new().fallback(move || {
        let start = gate.lock().unwrap().take();
        async move {
            if let Some(start) = start {
                start.await.unwrap();
                reply(START)
            } else {
                reply(FINISH)
            }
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
    let _clock = frozen();
    let post = r
        .client
        .post(format!("{}/v1/responses", r.url))
        .json(&responses());
    let task = tokio::spawn(async move { post.send().await.unwrap() });
    patience::until(|| r.gateway.admission().lanes().values().any(|l| l.busy > 0)).await;
    tokio::time::advance(Duration::from_millis(3002)).await;
    let mut response = task.await.unwrap();
    assert_eq!(response.chunk().await.unwrap().unwrap(), ": keepalive\n");
    release.send(()).unwrap();
    let tail = tokio::spawn(async move { response.text().await.unwrap() });
    patience::until(|| r.gateway.admission().lanes().values().all(|l| l.busy == 0)).await;
    tokio::time::advance(Duration::from_millis(1002)).await;
    patience::until(|| tail.is_finished()).await;
    let text = tail.await.unwrap();
    assert!(text.contains("world"), "{text}");
    assert!(!text.contains(": keepalive"), "{text}");
    r.idle();
}

#[tokio::test]
async fn paid_prefill_failure_closes_its_own_attempt() {
    let denied = (
        400,
        r#"{"error":{"message":"does not support prefill"},"usage":{"input_tokens":11,"output_tokens":3}}"#,
    );
    let r = messages(&[START, HALF, denied]).await;
    let text = wait_for(
        &r,
        stream(&r, "/v1/responses", responses()),
        &[(1, 1), (2, 2)],
    )
    .await;
    assert!(
        text.contains("response.failed") && text.contains("hello"),
        "{text}"
    );
    assert!(!text.contains("does not support prefill"));
    assert_eq!(r.keys(), ["b1"; 3]);
    let route = cases::route(&r);
    assert!(route.done && route.tries.iter().all(|t| t.done));
    assert_eq!(
        route
            .tries
            .iter()
            .map(|t| t.result.status)
            .collect::<Vec<_>>(),
        [502, 502, 400]
    );
    assert_eq!(
        route.tries[2].result.fail,
        Some(moepie_gateway::trace::Failure::Http)
    );
    assert_eq!(route.result.status, 502);
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
    let conn = rusqlite::Connection::open(r.home.path("usage.sqlite3")).unwrap();
    assert_eq!(ledger::holds(&conn), 0);
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let row = db.request(1).unwrap().unwrap().record;
    assert_eq!(
        row.attempts
            .iter()
            .map(|a| a.status.unwrap())
            .collect::<Vec<_>>(),
        [502, 502, 400]
    );
    assert_eq!(
        (row.input, row.output, row.status, row.tries),
        (22, 6, 502, 3)
    );
    assert!(db.request(2).unwrap().is_none());
    db.close().unwrap();
}

#[tokio::test]
async fn continuation_error_preserves_only_a_recognized_prefill_cut() {
    let cut = (
        200,
        concat!(
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
            "data: {\"type\":\"error\",\"error\":{\"message\":\"original interruption\"}}\n\n"
        ),
    );
    for refusal in [
        (400, "does not support assistant message prefill"),
        (422, "Requests ending with a model turn are not supported"),
    ] {
        let r = messages(&[cut, refusal]).await;
        let text = wait_for(&r, stream(&r, "/v1/responses", responses()), &[(1, 1)]).await;
        assert!(text.contains("original interruption"), "{text}");
        assert!(!text.contains(refusal.1), "{text}");
        assert_eq!(r.keys(), ["b1"; 2]);
        r.gateway.services().shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn continuation_error_can_recover_after_a_server_refusal() {
    let denied = (
        503,
        r#"{"error":{"message":"temporary refusal","code":"busy"},"usage":{"input_tokens":6,"output_tokens":1}}"#,
    );
    let r = messages(&[START, denied, FINISH]).await;
    let text = wait_for(
        &r,
        stream(&r, "/v1/responses", responses()),
        &[(1, 1), (2, 2)],
    )
    .await;
    assert!(
        text.contains("response.completed") && text.contains("world"),
        "{text}"
    );
    assert!(!text.contains("temporary refusal"), "{text}");
    assert_eq!(r.keys(), ["b1"; 3]);
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let row = db.request(1).unwrap().unwrap().record;
    assert_eq!(
        row.attempts
            .iter()
            .map(|a| a.status.unwrap())
            .collect::<Vec<_>>(),
        [502, 503, 200]
    );
    assert_eq!((row.input, row.output, row.tries), (18, 7, 3));
    db.close().unwrap();
}

#[tokio::test]
async fn continuation_error_other_prefill_wording_reaches_chat() {
    let message = "prefill is not supported for this model";
    let r = messages(&[START, (400, message)]).await;
    let mut body = request("b/m");
    body["stream"] = true.into();
    let text = wait_for(&r, stream(&r, CHAT, body), &[(1, 1)]).await;
    assert!(text.contains("hello") && text.contains(message), "{text}");
    assert_eq!(r.keys(), ["b1"; 2]);
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn continuation_error_last_server_refusal_is_visible_and_billed() {
    let denied = (
        503,
        r#"{"error":{"message":"last upstream refusal: does not support prefill sk-fake123456789"},"usage":{"input_tokens":11,"output_tokens":3}}"#,
    );
    let r = messages(&[START, HALF, denied]).await;
    let text = wait_for(
        &r,
        stream(&r, "/v1/responses", responses()),
        &[(1, 1), (2, 2)],
    )
    .await;
    assert!(
        text.contains("response.failed") && text.contains("last upstream refusal"),
        "{text}"
    );
    assert!(!text.contains("sk-fake123456789"), "{text}");
    assert_eq!(r.keys(), ["b1"; 3]);
    let route = cases::route(&r);
    assert_eq!(
        route
            .tries
            .iter()
            .map(|t| t.result.status)
            .collect::<Vec<_>>(),
        [502, 502, 503]
    );
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let row = db.request(1).unwrap().unwrap().record;
    assert_eq!((row.input, row.output, row.tries), (22, 6, 3));
    assert!(db.request(2).unwrap().is_none());
    db.close().unwrap();
}

#[tokio::test]
async fn continuation_error_connection_failure_replaces_the_interruption() {
    let (sent, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let initial = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (base, task) = listen(Router::new().fallback(move || {
        let first = initial.swap(false, std::sync::atomic::Ordering::Relaxed);
        sent.send(()).unwrap();
        async move {
            if first {
                reply(START)
            } else {
                Response::new(Body::from_stream(futures_util::stream::once(async {
                    Err::<String, _>(std::io::Error::from(std::io::ErrorKind::ConnectionReset))
                })))
            }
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
    r.tasks.push(task);
    let _clock = frozen();
    let request = r
        .client
        .post(format!("{}/v1/responses", r.url))
        .json(&responses());
    let result = tokio::spawn(async move { request.send().await.unwrap().text().await.unwrap() });
    for delay in [1002, 2002] {
        patience::until(|| !calls.is_empty() || result.is_finished()).await;
        if result.is_finished() {
            break;
        }
        calls.try_recv().unwrap();
        patience::until(|| r.gateway.admission().lanes().values().all(|l| l.busy == 0)).await;
        tokio::time::advance(Duration::from_millis(delay)).await;
    }
    patience::until(|| result.is_finished()).await;
    let text = result.await.unwrap();
    assert!(text.contains("connection lost mid-reply"), "{text}");
    assert_eq!(cases::route(&r).tries.len(), 3);
}

#[tokio::test]
async fn continuation_error_non_stream_diagnostic_is_preserved() {
    let whole = (200, r#"{"error":{"message":"missing stream mode"}}"#);
    let r = messages(&[START, HALF, whole]).await;
    let text = wait_for(
        &r,
        stream(&r, "/v1/responses", responses()),
        &[(1, 1), (2, 2)],
    )
    .await;
    assert!(
        text.contains("did not stream: missing stream mode"),
        "{text}"
    );
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn continuation_error_non_stream_reply_does_not_append_generated_text() {
    let whole = (
        200,
        r#"{"type":"message","content":[{"type":"text","text":"not a continuation"}],"stop_reason":"end_turn"}"#,
    );
    let r = messages(&[START, HALF, whole]).await;
    let text = wait_for(
        &r,
        stream(&r, "/v1/responses", responses()),
        &[(1, 1), (2, 2)],
    )
    .await;
    assert!(
        text.contains("did not stream") && text.contains("response.failed"),
        "{text}"
    );
    assert!(!text.contains("not a continuation"), "{text}");
    assert_eq!(r.keys(), ["b1"; 3]);
    let route = cases::route(&r);
    let last = &route.tries[2];
    assert!(last.done);
    assert_eq!((last.result.status, last.result.fail), (200, None));
    assert_eq!(route.result.status, 502);
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let row = db.request(1).unwrap().unwrap().record;
    assert_eq!(row.attempts[2].status, Some(200));
    assert_eq!(row.status, 502);
    db.close().unwrap();
}

const GEMINI: &str = "/v1beta/models/b/m:streamGenerateContent?alt=sse";
fn google() -> Value {
    json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]})
}

#[tokio::test]
async fn gemini_coded_resume_error_stops_before_another_send() {
    let error = (
        200,
        "data: {\"type\":\"error\",\"error\":{\"code\":\"internal_stop\",\"message\":\"cannot continue\"}}\n\n",
    );
    let r = messages(&[START, error, FINISH]).await;
    let _clock = frozen();
    let send = stream(&r, GEMINI, google());
    let driver = async {
        patience::waiting(&r, 1).await;
        tokio::time::advance(Duration::from_millis(1002)).await;
        patience::until(|| {
            r.keys().len() == 2 && r.gateway.admission().lanes().values().all(|l| l.busy == 0)
        })
        .await;
        tokio::time::advance(Duration::from_millis(2002)).await;
    };
    let (text, _) = tokio::join!(send, driver);
    assert_eq!(r.keys(), ["b1"; 2], "{text}");
    assert!(
        text.contains("cannot continue") && !text.contains("internal_stop"),
        "{text}"
    );
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn gemini_does_not_forward_provider_comments() {
    let step = (
        200,
        concat!(
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
            ": ping\n\ndata: {\"type\":\"message_stop\"}\n\n"
        ),
    );
    let r = messages(&[step, step]).await;
    let gemini = stream(&r, GEMINI, google()).await;
    let chat = stream(&r, "/v1/responses", responses()).await;
    assert!(
        gemini.contains("hello") && !gemini.contains(": keepalive"),
        "{gemini}"
    );
    assert!(chat.contains(": keepalive"), "{chat}");
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn resumed_disconnect_counts_unread_and_repeated_usage_once() {
    // Hold sees counters on any event. Only message_start delivers an IR
    // usage snapshot here. The last snapshot stays local to the transport.
    const DELTA: &str = "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello world\"},\"usage\":{\"input_tokens\":7,\"output_tokens\":4}}\n\n";
    const READ: &str = concat!(
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_b\",\"usage\":{\"input_tokens\":7,\"output_tokens\":1}}}\n\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello world\"},\"usage\":{\"input_tokens\":7,\"output_tokens\":4}}\n\n"
    );
    for second in [DELTA, READ] {
        let r = messages(&[START, (12, second)]).await;
        let response = wait_for(
            &r,
            async {
                let mut response = r.post("/v1/responses", responses()).await;
                let mut data = String::new();
                while !data.contains("world") {
                    let chunk = response.chunk().await.unwrap().unwrap();
                    data.push_str(&String::from_utf8_lossy(&chunk));
                }
                response
            },
            &[(1, 1)],
        )
        .await;
        drop(response);
        ledger::settled(&r, 1).await;
        r.gateway.services().shutdown().await.unwrap();
        let db = SqliteLedger::open(r.home.home()).unwrap();
        let row = db.request(1).unwrap().unwrap().record;
        assert_eq!(
            (row.status, row.input, row.output),
            (499, 12, 6),
            "{second}"
        );
        db.close().unwrap();
        r.idle();
    }
}

#[tokio::test]
async fn group_resumes_cuts_but_never_an_in_band_error() {
    let event = (
        200,
        concat!(
            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
            "data: {\"type\":\"error\",\"error\":{\"message\":\"unavailable\"}}\n\n"
        ),
    );
    for (model, first, resume) in [
        ("a/m", event, true),
        ("team", START, true),
        ("team", event, false),
    ] {
        let r = Rig::configured(
            &[first, FINISH],
            |p| p[0].endpoints.anthropic = p[0].endpoints.chat.take(),
            false,
        )
        .await;
        let mut body = responses();
        body["model"] = model.into();
        let send = stream(&r, "/v1/responses", body);
        let text = if resume {
            wait_for(&r, send, &[(1, 1)]).await
        } else {
            send.await
        };
        assert_eq!(
            r.keys(),
            vec!["a1"; if resume { 2 } else { 1 }],
            "{model} {text}"
        );
        assert!(text.contains("hello"), "{text}");
        assert_eq!(text.contains("world"), resume, "{text}");
        assert_eq!(text.contains("response.failed"), !resume, "{text}");
        r.idle();
    }
}

#[tokio::test]
async fn one_floor_across_delay_and_account_switch() {
    let floor = (400, "max_tokens must be greater than 14");
    for (model, next, key, last) in [
        ("b/m", (503, "temporary failure"), "b1", floor),
        ("a/m", DENY, "a2", floor),
        (
            "a/m",
            DENY,
            "a2",
            (400, "max_tokens must be greater than 31"),
        ),
    ] {
        let r = Rig::new(&[floor, next, last, OK]).await;
        let mut body = request(model);
        body["max_tokens"] = 1.into();
        let reply = if next == DENY {
            r.post(CHAT, body).await
        } else {
            passing::delayed(&r, body, &[(2, 1)]).await
        };
        assert_eq!(reply.status(), 400, "{model} {:?}", r.keys());
        let seen = r.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[2].0, key);
        assert_eq!(
            seen.iter()
                .map(|(_, v)| v["max_tokens"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            [1, 15, 15]
        );
    }
}

#[tokio::test]
async fn constant_refusal_stops_after_the_last_effective_edit() {
    let floor = (400, "max_tokens must be greater than 14");
    let r = Rig::new(&[floor; 5]).await;
    let mut body = request("b/m");
    body["max_tokens"] = 1.into();
    assert_eq!(r.post(CHAT, body).await.status(), 400);
    assert_eq!(r.keys(), ["b1"; 2]);
    let seal = (400, "invalid encrypted content");
    let r = Rig::configured(
        &[seal; 5],
        |p| p[1].endpoints.responses = p[1].endpoints.chat.take(),
        false,
    )
    .await;
    let body = json!({"model":"b/m","input":[{"type":"reasoning","encrypted_content":"first"},{"type":"compaction","encrypted_content":"second"},{"role":"user","content":"hi"}]});
    assert_eq!(r.post("/v1/responses", body).await.status(), 400);
    assert_eq!(r.keys(), ["b1"; 3]);
}

#[tokio::test]
async fn two_seal_removals_across_accounts() {
    let seal = (400, "invalid encrypted content");
    let r = Rig::configured(
        &[seal, DENY, seal, seal, OK],
        |p| p[0].endpoints.responses = p[0].endpoints.chat.take(),
        false,
    )
    .await;
    let body = json!({"model":"a/m","input":[{"type":"reasoning","encrypted_content":"first"},{"type":"compaction","encrypted_content":"second"},{"role":"user","content":"hi"}]});
    let reply = r.post("/v1/responses", body).await;
    assert_eq!(r.keys(), ["a1", "a1", "a2", "a2"]);
    assert_eq!(reply.status(), 400);
    let seen = r.seen.lock().unwrap();
    assert_eq!(
        seen.iter()
            .map(|(_, v)| v["input"].as_array().unwrap().len())
            .collect::<Vec<_>>(),
        [3, 2, 2, 1]
    );
    assert_eq!(seen[2].1["input"][0]["type"], "compaction");
    assert_eq!(seen[3].1["input"][0]["content"], "hi");
}
