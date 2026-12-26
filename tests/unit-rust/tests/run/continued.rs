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
