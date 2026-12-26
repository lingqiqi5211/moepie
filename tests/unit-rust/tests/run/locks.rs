//! Exercise the actual busy handler. With the write lock held, a second
//! connection must exhaust a 300 ms SQLite lock attempt, even on a frozen clock.
use super::*;
use rusqlite::Connection;

pub(super) async fn contention(r: &Rig) {
    let path = r.home.path("usage.sqlite3");
    tokio::task::spawn_blocking(move || {
        let other = Connection::open(path).unwrap();
        other.busy_timeout(Duration::from_millis(300)).unwrap();
        let err = other.execute_batch("BEGIN IMMEDIATE").unwrap_err();
        assert_eq!(
            err.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
    })
    .await
    .unwrap();
}

async fn blocked(r: &Rig, url: &str) -> JoinHandle<reqwest::Response> {
    let post = r.client.post(format!("{url}{CHAT}")).json(&request("a/m"));
    let task = tokio::spawn(async move { post.send().await.unwrap() });
    patience::until(|| task.is_finished() || r.gateway.trace().busy().requests == 1).await;
    contention(r).await;
    assert!(!task.is_finished(), "a short lock is not a refusal");
    assert!(r.keys().is_empty());
    assert!(r.gateway.admission().lanes().values().all(|l| l.busy == 0));
    task
}

#[tokio::test]
async fn brief_write_lock_keeps_the_key_and_provider_candidate() {
    for key in [true, false] {
        let (r, url, db) = ledger::broken(&[OK]).await;
        db.execute_batch("DROP TRIGGER fault; BEGIN IMMEDIATE")
            .unwrap();
        let task = blocked(&r, if key { &url } else { &r.url }).await;
        db.execute_batch("ROLLBACK").unwrap();
        let res = task.await.unwrap();
        assert_eq!(res.status(), 200, "{}", res.text().await.unwrap());
        res.bytes().await.unwrap();
        assert_eq!(r.keys(), ["a1"]);
        r.gateway.services().shutdown().await.unwrap();
        assert_eq!(ledger::holds(&db), 0);
        assert_eq!(
            db.query_row("SELECT count(*),sum(input) FROM calls", [], |row| Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?
            )))
            .unwrap(),
            (1, 8)
        );
    }
}

// Count requests read through the same FIFO without reserving a slot.
async fn read_barrier(r: &Rig) {
    assert_eq!(
        r.post("/v1/messages/count_tokens", request("a/m"))
            .await
            .status(),
        200
    );
}

#[tokio::test]
async fn write_lock_released_in_the_last_tenth_of_a_second_still_succeeds() {
    let (r, url, db) = ledger::broken(&[OK]).await;
    db.execute_batch("DROP TRIGGER fault; BEGIN IMMEDIATE")
        .unwrap();
    let clock = frozen();
    let task = blocked(&r, &url).await;
    tokio::time::advance(Duration::from_millis(4900)).await;
    // Give the reservation worker a turn at 4.9 s while the lock still holds.
    // Merely checking task.is_finished() here would race the HTTP response.
    contention(&r).await;
    read_barrier(&r).await;
    db.execute_batch("ROLLBACK").unwrap();
    // Read jobs can run during the 25 ms backoff. The waiter must not spin.
    for _ in 0..3 {
        read_barrier(&r).await;
        assert!(r.keys().is_empty());
        assert_eq!(ledger::holds(&db), 0);
    }
    tokio::time::advance(Duration::from_millis(50)).await;
    let reply = task.await.unwrap();
    assert_eq!(reply.status(), 200);
    reply.bytes().await.unwrap();
    drop(clock);
    r.gateway.services().shutdown().await.unwrap();
    assert_eq!(r.keys(), ["a1"]);
    assert_eq!(ledger::holds(&db), 0);
    assert_eq!(
        db.query_row("SELECT sum(input) FROM calls", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        8
    );
}

#[tokio::test]
async fn waiting_survives_another_callers_cancellation() {
    let (r, url, db) = ledger::broken(&[OK]).await;
    db.execute_batch("DROP TRIGGER fault; BEGIN IMMEDIATE")
        .unwrap();
    let first = blocked(&r, &url).await;
    let post = r.client.post(format!("{url}{CHAT}")).json(&request("a/m"));
    let second = tokio::spawn(async move { post.send().await.unwrap() });
    patience::until(|| r.gateway.trace().busy().requests == 2).await;
    contention(&r).await;
    first.abort();
    assert!(first.await.unwrap_err().is_cancelled());
    patience::until(|| r.gateway.trace().busy().requests == 1).await;
    // Process End before SQLite can grant either reservation.
    read_barrier(&r).await;
    assert!(!second.is_finished());
    db.execute_batch("ROLLBACK").unwrap();
    let reply = second.await.unwrap();
    assert_eq!(reply.status(), 200);
    reply.bytes().await.unwrap();
    r.gateway.services().shutdown().await.unwrap();
    assert_eq!(r.keys(), ["a1"]);
    assert_eq!(ledger::holds(&db), 0);
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM details WHERE line->>'status'=499",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn corrupted_hold_table_fails_closed_without_waiting_for_a_retry() {
    let (r, url, db) = ledger::broken(&[]).await;
    db.execute_batch("DROP TRIGGER fault; CREATE TRIGGER damaged BEFORE INSERT ON usage_holds BEGIN SELECT RAISE(ABORT,'damaged'); END").unwrap();
    let clock = frozen();
    let start = tokio::time::Instant::now();
    let res = r
        .client
        .post(format!("{url}{CHAT}"))
        .json(&request("a/m"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 503);
    assert_eq!(start.elapsed(), Duration::ZERO);
    drop(clock);
    assert!(r.keys().is_empty());
    r.gateway.services().shutdown().await.unwrap();
    assert_eq!(ledger::holds(&db), 0);
}

#[tokio::test]
async fn write_lock_has_one_deadline_and_disconnect_removes_the_waiter() {
    for cancel in [false, true] {
        let (r, url, db) = ledger::broken(&[]).await;
        db.execute_batch("DROP TRIGGER fault; BEGIN IMMEDIATE")
            .unwrap();
        let clock = frozen();
        let start = tokio::time::Instant::now();
        let task = blocked(&r, &url).await;
        tokio::time::advance(Duration::from_millis(4900)).await;
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        if cancel {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
            patience::until(|| r.gateway.trace().busy().requests == 0).await;
        } else {
            tokio::time::advance(Duration::from_millis(102)).await;
            let res = task.await.unwrap();
            assert_eq!(res.status(), 503);
            assert_eq!(res.headers()["x-should-retry"], "false");
            assert_eq!(start.elapsed(), Duration::from_millis(5002));
        }
        db.execute_batch("ROLLBACK").unwrap();
        drop(clock);
        r.gateway.services().shutdown().await.unwrap();
        assert!(r.keys().is_empty());
        assert_eq!(ledger::holds(&db), 0);
    }
}
