use super::*;

#[tokio::test(start_paused = true)]
async fn retired_lanes_expire_on_unrelated_activity() {
    let a = Admission::new(Instant::now);
    let limited = Limits {
        rpm: 1,
        ..Default::default()
    };
    for key in ["removed", "back", "held"] {
        a.configure(key, limited);
        a.meter(key).await.unwrap();
        a.configure(key, Limits::default());
    }
    let hold = a.acquire("p", "held").await.unwrap();
    tokio::time::advance(WINDOW - Duration::from_secs(1)).await;
    a.configure("back", limited);
    assert!(!a.ready("back"));
    tokio::time::advance(Duration::from_secs(1)).await;
    a.meter("unrelated").await.unwrap();
    assert!(!a.lock().states.contains_key("removed"));
    assert_eq!(a.lock().states["back"].limits, limited);
    assert_eq!(a.lanes()["held"].busy, 1);
    drop(hold);
    assert_eq!(a.lock().states.len(), 1);
    assert!(a.lock().retired.is_empty());
}
