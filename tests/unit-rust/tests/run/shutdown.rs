use super::*;
use rusqlite::Connection;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn drain_refuses_new_work_and_records_pending_reservation() {
    let (r, url, db) = ledger::broken(&[(0, "")]).await;
    db.execute_batch("DROP TRIGGER fault").unwrap();
    let mut input = request("b/m");
    input["stream"] = true.into();
    let mut live = r.post(CHAT, input).await;
    live.chunk().await.unwrap().unwrap();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let post = r.client.post(format!("{url}{CHAT}")).json(&request("a/m"));
    let task = tokio::spawn(async move { post.send().await.unwrap() });
    patience::until(|| task.is_finished() || r.gateway.trace().busy().requests == 2).await;
    locks::contention(&r).await;
    let (stop, ()) = tokio::join!(biased; r.gateway.services().shutdown(),async {
        let reply=r.post(CHAT,request("b/m")).await;
        assert_eq!(reply.status(),503);
        let text=reply.text().await.unwrap();
        assert!(text.contains("gateway shutting down"),"{text}");
        // The waiter must observe shutdown without relying on SQLite waking up.
        let reply=tokio::time::timeout(Duration::from_secs(2),task).await.unwrap().unwrap();
        assert_eq!(reply.status(),503);
        assert!(reply.text().await.unwrap().contains("gateway shutting down"));
        db.execute_batch("ROLLBACK").unwrap();
        drop(live);
    });
    stop.unwrap();
    assert_eq!(ledger::holds(&db), 0);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM details WHERE line->>'status'=503",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn closing_before_backoff_keeps_the_limited_final_row() {
    use moepie_core::access::{FILE_NAME, KeyStore, NewKey};
    let (release, gate) = tokio::sync::oneshot::channel();
    let gate = Arc::new(Mutex::new(Some(gate)));
    let (arrived, sent) = tokio::sync::oneshot::channel();
    let arrived = Arc::new(Mutex::new(Some(arrived)));
    let (base, server) = listen(Router::new().fallback(move || {
        let gate = gate.lock().unwrap().take().unwrap();
        arrived.lock().unwrap().take().unwrap().send(()).unwrap();
        async move {
            gate.await.unwrap();
            reply((503, "busy for nine"))
        }
    }))
    .await;
    let mut r = Rig::configured(
        &[(0, "")],
        |p| p[1].endpoints.chat = Some(format!("{base}/v1")),
        true,
    )
    .await;
    r.tasks.push(server);
    let keys = KeyStore::create(&r.home.path(FILE_NAME)).unwrap();
    let key = keys.add("limited", NewKey::Generated).unwrap();
    let mut who = keys.check(key.secret(), SystemClock.now()).unwrap();
    who.limits =
        moepie_core::budget::Limits::read(Ok(br#"[{"period":"day","tokens":1000}]"#)).unwrap();
    let (url, server) = listen(moepie_gateway::routes(
        r.gateway.authenticated(Arc::new(who)),
    ))
    .await;
    r.tasks.push(server);
    let mut stream = request("a/m");
    stream["stream"] = true.into();
    let mut live = r.post(CHAT, stream).await;
    live.chunk().await.unwrap().unwrap();
    let post = r.client.post(format!("{url}{CHAT}")).json(&request("b/m"));
    let pending = tokio::spawn(async move { post.send().await.unwrap() });
    sent.await.unwrap();
    let (stop, ()) = tokio::join!(biased; r.gateway.services().shutdown(),async {
        release.send(()).unwrap();
        patience::until(|| r.gateway.admission().lanes().values().map(|l|l.busy).sum::<usize>()==1).await;
        r.sockets.drain();
        let response=pending.await.unwrap();
        assert_eq!(response.status(),503);
        assert!(response.text().await.unwrap().contains("gateway shutting down"));
        drop(live);
    });
    stop.unwrap();
    let db = Connection::open(r.home.path("usage.sqlite3")).unwrap();
    assert_eq!(ledger::holds(&db), 0);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM details WHERE line->>'status'=503",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn immediate_shutdown_retries_fifty_settlements_under_a_write_lock() {
    let active = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let credits = release.clone();
    let started = active.clone();
    let (base, server) = listen(Router::new().fallback(move || {
        let gate = credits.clone();
        started.fetch_add(1, Ordering::SeqCst);
        async move {
            gate.acquire().await.unwrap().forget();
            reply(OK)
        }
    }))
    .await;
    let mut r = Rig::configured(
        &[],
        |p| {
            p[0].endpoints.chat = Some(format!("{base}/v1"));
            p[0].billing.insert(
                "budgets".into(),
                serde_json::value::to_raw_value(&json!([{"period":"day","usd":1000}])).unwrap(),
            );
            p[0].routing.insert(
                "maxConcurrency".into(),
                serde_json::value::to_raw_value(&50).unwrap(),
            );
        },
        true,
    )
    .await;
    r.tasks.push(server);
    let db = Connection::open(r.home.path("usage.sqlite3")).unwrap();
    let requests = (0..50).map(|_| async {
        let res = r.post(CHAT, request("a/m")).await;
        assert_eq!(res.status(), 200);
        res.bytes().await.unwrap();
    });
    tokio::join!(futures_util::future::join_all(requests), async {
        patience::until(|| active.load(Ordering::SeqCst) == 50).await;
        assert_eq!(ledger::holds(&db), 50);
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        release.add_permits(50);
    });
    r.idle();
    // A count request goes through the same worker's read barrier without
    // taking another reservation or adding a call to the ledger.
    assert_eq!(
        r.post("/v1/messages/count_tokens", request("a/m"))
            .await
            .status(),
        200
    );
    let (stop, ()) = tokio::join!(biased; r.gateway.services().shutdown(), async {
        // Keep the lock through a complete sweep (50 × 25 ms plus I/O).
        for _ in 0..8 {
            locks::contention(&r).await;
        }
        db.execute_batch("ROLLBACK").unwrap();
    });
    stop.unwrap();
    assert_eq!(ledger::holds(&db), 0);
    assert_eq!(
        db.query_row(
            "SELECT count(*),sum(input),sum(output) FROM calls",
            [],
            |row| Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?
            ))
        )
        .unwrap(),
        (50, 400, 100)
    );
}
