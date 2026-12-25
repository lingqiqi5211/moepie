use super::*;

fn extend(host: &Probes, now: Timestamp) {
    let mut state = host.state.lock().unwrap();
    let mut r = state.0.get("sample#id", now).unwrap().clone();
    r.until = now + SECOND * 1000;
    state.0.record(r, now);
}

fn add(host: &Probes, now: Timestamp, n: usize) {
    let mut state = host.state.lock().unwrap();
    let table = &mut state.0;
    let template = table.get("sample#id", now).unwrap().clone();
    for i in 0..n {
        let mut r = template.clone();
        r.key = format!("sample#{i}");
        r.probe = Some(now + SECOND);
        table.record(r, now);
    }
}

#[tokio::test(start_paused = true)]
async fn free_slots_fill_while_an_earlier_probe_is_still_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(Time(Instant::now()));
    let runtime = Arc::new(Runtime::create(dir.path(), Default::default(), clock.clone()).unwrap());
    let (tcp, base) = listener().await;
    let host = probes(clock.now(), true);
    extend(&host, clock.now());
    let mut workers = Workers::with_metadata(runtime, base);
    workers.probes(clock.clone(), host.clone());
    yield_now().await;
    step(60).await;
    wait_for("first probe", || host.inflight.load(Ordering::SeqCst) == 1).await;
    add(&host, clock.now(), 9);
    step(1).await;
    wait_for("eight probes", || host.inflight.load(Ordering::SeqCst) >= 8).await;
    step(18).await;
    assert_eq!(host.calls.load(Ordering::SeqCst), 8);
    assert_eq!(host.inflight.load(Ordering::SeqCst), 8);
    let probe = || {
        host.state
            .lock()
            .unwrap()
            .0
            .get("sample#id", clock.now())
            .unwrap()
            .probe
    };
    assert_eq!(probe(), None);
    step(1).await;
    wait_for("20 second timeout", || probe().is_some()).await;
    assert_eq!(probe(), Some(clock.now() + SECOND * 120));
    wait_for("vacant slot", || host.calls.load(Ordering::SeqCst) >= 9).await;
    assert_eq!(host.calls.load(Ordering::SeqCst), 9);
    assert_eq!(host.inflight.load(Ordering::SeqCst), 8);
    workers.shutdown().await.unwrap();
    assert_eq!(host.inflight.load(Ordering::SeqCst), 0);
    assert_eq!(host.due(clock.now(), 10).len(), 9);
    drop(tcp);
}

#[test]
fn cancelled_claims_for_changed_or_lifted_rests_are_discarded() {
    let now = Timestamp::UNIX_EPOCH;
    let host = probes(now, true);
    let due = now + SECOND * 60;
    let [(key, until)]: [(String, Timestamp); 1] = host.due(due, 1).try_into().unwrap();
    host.cancel(key.clone(), until);
    extend(&host, due);
    assert!(host.due(due, 1).is_empty());
    host.cancel(key.clone(), due + SECOND * 1000);
    {
        let mut state = host.state.lock().unwrap();
        let mut replacement = state.0.get(&key, due).unwrap().clone();
        replacement.probe = Some(due + SECOND * 10);
        state.0.record(replacement, due);
    }
    assert!(host.due(due, 1).is_empty());
    assert_eq!(
        host.due(due + SECOND * 10, 1),
        [(key.clone(), due + SECOND * 1000)]
    );
    host.cancel(key.clone(), due + SECOND * 1000);
    host.state.lock().unwrap().0.lift(&key, due);
    assert!(host.due(due, 1).is_empty());
}

#[tokio::test(start_paused = true)]
async fn cancellation_returns_the_claim_without_advancing_backoff() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(Time(Instant::now()));
    let runtime = Arc::new(Runtime::create(dir.path(), Default::default(), clock.clone()).unwrap());
    let (tcp, base) = listener().await;
    let host = probes(clock.now(), true);
    extend(&host, clock.now());
    let mut workers = Workers::with_metadata(runtime, base);
    workers.probes(clock.clone(), host.clone());
    yield_now().await;
    step(60).await;
    wait_for("first probe", || host.inflight.load(Ordering::SeqCst) == 1).await;
    workers.shutdown().await.unwrap();
    let now = clock.now();
    let until = host
        .state
        .lock()
        .unwrap()
        .0
        .get("sample#id", now)
        .unwrap()
        .until;
    assert_eq!(host.due(now, 8), [("sample#id".to_owned(), until)]);
    assert!(host.due(now, 8).is_empty());
    host.probed("sample#id", until, false, now);
    assert_eq!(
        host.state
            .lock()
            .unwrap()
            .0
            .get("sample#id", now)
            .unwrap()
            .probe,
        Some(now + SECOND * 120)
    );
    drop(tcp);
}
