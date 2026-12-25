use super::*;

#[test]
fn repeated_cancel_returns_a_single_claim() {
    let now = Timestamp::UNIX_EPOCH;
    let host = probes(now, true);
    let due = now + SECOND * 60;
    let [(key, until)]: [(String, Timestamp); 1] = host.due(due, 1).try_into().unwrap();
    for _ in 0..3 {
        host.cancel(key.clone(), until);
    }
    assert_eq!(host.due(due, 8), [(key, until)]);
}

#[test]
fn only_the_outstanding_claim_can_be_dispatched_or_lifted() {
    use moepie_core::outage::{By, Reason};
    let now = Timestamp::UNIX_EPOCH;
    let due = now + SECOND * 60;
    for change in [
        "rate",
        "unclaimed",
        "reason",
        "by",
        "rescheduled",
        "deadline",
        "expired",
    ] {
        let host = probes(now, true);
        let mut fresh = host
            .state
            .lock()
            .unwrap()
            .0
            .get("sample#id", now)
            .unwrap()
            .clone();
        let [(key, until)]: [(String, Timestamp); 1] = host.due(due, 1).try_into().unwrap();
        let mut r = host.state.lock().unwrap().0.get(&key, due).unwrap().clone();
        fresh.probe = None;
        match change {
            "rate" => {
                r = fresh;
                r.reason = Reason::Rate;
                r.status = 429;
            }
            "unclaimed" => r = fresh,
            "reason" => r.reason = Reason::Rate,
            "by" => r.by = By::RetryAfter,
            "rescheduled" => r.probe = Some(due + SECOND),
            "deadline" => r.until += SECOND,
            _ => (),
        }
        host.state.lock().unwrap().0.record(r, due);
        let at = if change == "expired" { until } else { due };
        host.cancel(key.clone(), until);
        assert!(host.due(at, 1).is_empty(), "{change}");
        assert!(
            !host.state.lock().unwrap().0.probed(&key, until, true, at),
            "{change}"
        );
    }
}

#[tokio::test(start_paused = true)]
async fn an_overproducing_host_cannot_overbook_the_eight_slots() {
    struct Excess(AtomicUsize, Mutex<Vec<String>>);
    impl ProbeHost for Excess {
        fn due(&self, now: Timestamp, slots: usize) -> Vec<(String, Timestamp)> {
            (0..=slots)
                .map(|i| (i.to_string(), now + SECOND * 60))
                .collect()
        }
        fn cancel(&self, key: String, _: Timestamp) {
            self.1.lock().unwrap().push(key);
        }
        async fn ask(&self, _: String) -> bool {
            self.0.fetch_add(1, Ordering::SeqCst);
            pending().await
        }
        fn probed(&self, _: &str, _: Timestamp, _: bool, _: Timestamp) {
            panic!()
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(Time(Instant::now()));
    let runtime = Arc::new(Runtime::create(dir.path(), Default::default(), clock.clone()).unwrap());
    let (tcp, base) = listener().await;
    let mut workers = Workers::with_metadata(runtime, base);
    let host = Arc::new(Excess(AtomicUsize::new(0), Mutex::default()));
    workers.probes(clock, host.clone());
    yield_now().await;
    step(1).await;
    wait_for("full batch", || host.0.load(Ordering::SeqCst) >= 8).await;
    assert_eq!(*host.1.lock().unwrap(), ["8"]);
    step(1).await;
    workers.shutdown().await.unwrap();
    assert_eq!(host.0.load(Ordering::SeqCst), 8);
    drop(tcp);
}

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
