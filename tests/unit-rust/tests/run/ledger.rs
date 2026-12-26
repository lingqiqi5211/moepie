use super::*;
use moepie_core::access::{FILE_NAME, KeyStore, NewKey};
use rusqlite::Connection;

pub(super) async fn broken(steps: &[Step]) -> (Rig, String, Connection) {
    let mut rig = Rig::configured(
        steps,
        |p| {
            p[0].billing.insert(
                "budgets".into(),
                serde_json::value::to_raw_value(&json!([{"period":"day","usd":1000}])).unwrap(),
            );
        },
        true,
    )
    .await;
    let keys = KeyStore::create(&rig.home.path(FILE_NAME)).unwrap();
    let key = keys.add("limited", NewKey::Generated).unwrap();
    let mut who = keys.check(key.secret(), SystemClock.now()).unwrap();
    who.limits =
        moepie_core::budget::Limits::read(Ok(br#"[{"period":"day","tokens":1000}]"#)).unwrap();
    let (url, task) = listen(moepie_gateway::routes(
        rig.gateway.authenticated(Arc::new(who)),
    ))
    .await;
    rig.tasks.push(task);
    let db = Connection::open(rig.home.path("usage.sqlite3")).unwrap();
    db.execute_batch("CREATE TRIGGER fault BEFORE INSERT ON calls WHEN NEW.provider='a' BEGIN SELECT RAISE(ABORT,'blocked'); END").unwrap();
    (rig, url, db)
}
pub(super) fn holds(db: &Connection) -> i64 {
    db.query_row("SELECT count(*) FROM usage_holds", [], |r| r.get(0))
        .unwrap()
}
pub(super) async fn settled(r: &Rig, count: i64) {
    let db = Connection::open(r.home.path("usage.sqlite3")).unwrap();
    super::patience::until(|| {
        db.query_row("SELECT count(*) FROM calls", [], |row| row.get::<_, i64>(0))
            .unwrap()
            == count
            && holds(&db) == 0
    })
    .await;
}

async fn limited(r: &Rig, url: &str) -> u16 {
    let reply = r
        .client
        .post(format!("{url}{CHAT}"))
        .json(&request("a/m"))
        .send()
        .await
        .unwrap();
    let status = reply.status().as_u16();
    reply.bytes().await.unwrap();
    status
}
async fn recover(db: &Connection) {
    let _clock = frozen();
    db.execute_batch("DROP TRIGGER fault").unwrap();
    let start = std::time::Instant::now();
    while holds(db) != 0 {
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "holds remain after recovery"
        );
        tokio::time::advance(Duration::from_millis(50)).await;
        tokio::task::yield_now().await;
    }
}
#[tokio::test]
async fn retry_keeps_both_guards_but_unlimited_calls_still_run() {
    let (r, url, db) = broken(&[]).await;
    assert_eq!(limited(&r, &url).await, 200);
    assert_eq!(limited(&r, &url).await, 503);
    assert_eq!(holds(&db), 2);
    assert_eq!(r.post(CHAT, request("b/m")).await.status(), 200);
    assert_eq!(r.post(CHAT, request("a/m")).await.status(), 503);
    assert_eq!(r.keys(), ["a1", "b1"]);
    // The unreserved writer and the reservation worker commit independently.
    // Observe both denials and the unlimited call before removing the fault.
    super::patience::until(|| {
        db.query_row("SELECT count(*) FROM calls", [], |row| row.get::<_, i64>(0))
            .unwrap()
            == 3
    })
    .await;
    recover(&db).await;
    assert_eq!(limited(&r, &url).await, 200);
    assert_eq!(r.post(CHAT, request("b/m")).await.status(), 200);
    r.gateway.services().shutdown().await.unwrap();
    assert_eq!(holds(&db), 0);
    assert_eq!(
        db.query_row(
            "SELECT count(*),sum(input),sum(output),sum(provider='a') FROM calls WHERE input>0",
            [],
            |r| Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?
            ))
        )
        .unwrap(),
        (4, 32, 8, 2)
    );
}
#[tokio::test]
async fn locked_writer_denies_caps_and_flushes_unlimited_usage_after_unlock() {
    let (r, url, db) = broken(&[]).await;
    db.execute_batch("DROP TRIGGER fault; BEGIN IMMEDIATE")
        .unwrap();
    assert_eq!(limited(&r, &url).await, 503);
    let denied = r.post(CHAT, request("a/m")).await;
    assert_eq!(denied.status(), 503);
    assert_eq!(
        denied.json::<Value>().await.unwrap()["error"]["message"],
        "route unavailable"
    );
    assert_eq!(r.post(CHAT, request("b/m")).await.status(), 200);
    assert_eq!(r.keys(), ["b1"]);
    db.execute_batch("ROLLBACK").unwrap();
    r.gateway.services().shutdown().await.unwrap();
    assert_eq!(holds(&db), 0);
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    let totals = ledger.totals(&Default::default()).unwrap();
    assert_eq!((totals.input, totals.output), (8, 2));
}
#[tokio::test]
async fn final_attempt_reports_unwritten_count() {
    let (r, url, db) = broken(&[]).await;
    assert_eq!(limited(&r, &url).await, 200);
    let e = r.gateway.services().shutdown().await.unwrap_err();
    assert!(e.to_string().contains("1 uncommitted"), "{e}");
    assert_eq!(holds(&db), 2);
}
#[tokio::test]
async fn direct_shutdown_reports_one_inflight_call() {
    let r = Rig::configured(&[(0, "")], |_| {}, true).await;
    let mut body = request("b/m");
    body["stream"] = true.into();
    let mut response = r.post(CHAT, body).await;
    assert!(String::from_utf8_lossy(&response.chunk().await.unwrap().unwrap()).contains("hello"));
    // Only expire the five-second Direct drain. The outer storage deadline
    // must stay frozen while the real writer closes the database.
    let clock = frozen();
    let (stop, ()) = tokio::join!(biased;
        r.gateway.services().shutdown(),
        tokio::time::advance(Duration::from_millis(5002))
    );
    drop(clock);
    let e = stop.unwrap_err();
    assert!(e.to_string().contains("1 uncommitted"), "{e}");
    drop(response);
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    assert!(ledger.request(1).unwrap().is_none());
    ledger.close().unwrap();
}

#[tokio::test]
async fn direct_shutdown_drains_completion_while_closing() {
    let r = Rig::configured(&[(0, "")], |_| {}, true).await;
    let mut body = request("b/m");
    body["stream"] = true.into();
    let mut response = r.post(CHAT, body).await;
    assert!(String::from_utf8_lossy(&response.chunk().await.unwrap().unwrap()).contains("hello"));
    let (result, ()) = tokio::join!(biased; r.gateway.services().shutdown(), async {
        drop(response);
        tokio::time::timeout(Duration::from_secs(5), async {
            while r.gateway.trace().busy().requests != 0 { tokio::task::yield_now().await; }
        }).await.unwrap();
    });
    result.unwrap();
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    assert_eq!(ledger.request(1).unwrap().unwrap().record.status, 499);
    assert!(ledger.request(2).unwrap().is_none());
    ledger.close().unwrap();
}

#[tokio::test]
async fn cancelled_stream_retries_once_even_after_disconnect() {
    let (r, url, db) = broken(&[(0, "")]).await;
    let mut body = request("a/m");
    body["stream"] = true.into();
    let mut response = r
        .client
        .post(format!("{url}{CHAT}"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&response.chunk().await.unwrap().unwrap()).contains("hello"));
    drop(response);
    super::patience::until(|| r.gateway.trace().busy().requests == 0).await;
    r.idle();
    assert_eq!(limited(&r, &url).await, 503);
    assert_eq!(holds(&db), 2);
    db.execute_batch("DROP TRIGGER fault").unwrap();
    r.gateway.services().shutdown().await.unwrap();
    assert_eq!(holds(&db), 0);
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    let mut rows = [1, 2].map(|i| ledger.request(i).unwrap().unwrap().record);
    // The denied request can reach the writer before the retry succeeds.
    rows.sort_by_key(|row| row.status);
    assert_eq!(rows[0].status, 499);
    assert_eq!(rows[1].status, 503);
    assert!(rows[1].rejected);
    assert_eq!(rows[1].err_type, "gateway_key_limit_off");
    assert!(ledger.request(3).unwrap().is_none());
    ledger.close().unwrap();
}
