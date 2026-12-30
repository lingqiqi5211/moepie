use super::*;
use futures_util::poll;
use std::path::Path;

fn peer(s: &TestSandbox) -> Host {
    let env = Environment {
        root: s.home().into(),
        cache: s.path("cache"),
        vars: s.environment(),
    };
    let file = s.path("peer.py");
    fs::write(&file, include_bytes!("rpc_peer.py")).unwrap();
    let command = Arc::new(move || {
        env.command(
            Path::new(if cfg!(windows) { "python" } else { "python3" }),
            &env.root,
        )
        .arg("-I")
        .arg(&file)
    });
    Host::new(
        Launch {
            credentials: None,
            command,
            log: Arc::new(|_| {}),
            limits: Limits::default(),
        },
        init(s),
    )
}
async fn reading(snapshot: &Snapshot, key: &str, expected: f64) {
    timeout(Duration::from_secs(5), async {
        loop {
            let n = snapshot
                .loads
                .read()
                .unwrap()
                .get("local", "", key, Instant::now())
                .map_or(0., |reading| reading.0);
            assert!(n <= expected, "extra {key}: {n}");
            if n == expected {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn admission_is_shared_with_retired_streams_and_waiting_never_spends_an_rpc() {
    assert_eq!(rpc::MAX_STREAMS * rpc::WINDOW, 64 << 20);
    let sandbox = TestSandbox::new();
    let host = peer(&sandbox);
    let room = Room::for_memory(0);
    let old = Arc::new(host.get().await.unwrap());
    let mut responses = vec![];
    for _ in 0..128 {
        responses.push(
            old.fetch(request("/stall"), &[], charge(&room), deadline())
                .await
                .unwrap(),
        );
    }
    let new = Arc::new(host.reload(init(&sandbox)).await.unwrap());
    assert_eq!(host.active_calls(), (128, 128));
    let waiting = new.fetch(
        request("/stall"),
        &[],
        charge(&room),
        Instant::now() + Duration::from_secs(180),
    );
    tokio::pin!(waiting);
    assert!(poll!(&mut waiting).is_pending());
    assert_eq!(host.active_calls(), (128, 128));
    // Hold the completed RPC futures after their first poll. Even queued
    // answers count towards admission until each caller takes its result.
    let mut calls = vec![];
    for _ in 0..64 {
        let mut call = Box::pin(new.providers(deadline()));
        assert!(poll!(&mut call).is_pending());
        calls.push(call);
    }
    assert_eq!(host.active_calls(), (192, 128));
    assert!(matches!(
        new.providers(deadline()).await,
        Err(rpc::Error::Host(Failure::Busy))
    ));
    assert_eq!(
        host.set_provider_options(Default::default())
            .await
            .unwrap()
            .pid,
        new.pid
    );
    for call in calls {
        assert!(call.await.unwrap().is_empty());
    }
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    assert!(matches!(
        waiting.await,
        Err(rpc::Error::Host(Failure::Timeout))
    ));
    tokio::time::resume();
    drop(responses);
    assert_eq!(host.active_calls(), (0, 0));
    host.shutdown().await.unwrap();
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test]
async fn ordinary_calls_use_idle_slots_and_streams_retain_their_upload_reservation() {
    let sandbox = TestSandbox::new();
    let host = peer(&sandbox);
    let snapshot = Arc::new(host.get().await.unwrap());
    let room = Room::for_memory(0);
    let mut ordinary = Vec::new();
    for _ in 0..rpc::MAX_CALLS {
        let mut call = Box::pin(snapshot.providers(deadline()));
        assert!(poll!(&mut call).is_pending());
        ordinary.push(call);
    }
    assert_eq!(host.active_calls(), (rpc::MAX_CALLS, 0));
    assert!(matches!(
        snapshot
            .fetch(request("/stall"), &[], charge(&room), deadline())
            .await,
        Err(rpc::Error::Host(Failure::Busy))
    ));
    drop(ordinary.pop().unwrap());
    let payload = b"synthetic request body";
    let response = snapshot
        .fetch(request("/stall"), payload, charge(&room), deadline())
        .await
        .unwrap();
    assert_eq!(host.active_calls(), (rpc::MAX_CALLS, 1));
    let used_after_head = room.usage().1;
    assert!(used_after_head > payload.len());
    for call in ordinary {
        assert!(call.await.unwrap().is_empty());
    }
    assert_eq!(room.usage().1, used_after_head);
    drop(response);
    timeout(Duration::from_secs(5), async {
        while room.usage().1 != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(host.active_calls(), (0, 0));
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn retirement_deadline_cancels_live_calls_but_keeps_the_replacement_usable() {
    let sandbox = TestSandbox::new();
    let host = peer(&sandbox);
    let room = Room::for_memory(0);
    let old = Arc::new(host.get().await.unwrap());
    let mut r = old
        .fetch(request("/stall"), &[], charge(&room), deadline())
        .await
        .unwrap();
    let new = host.reload(init(&sandbox)).await.unwrap();
    tokio::time::pause();
    tokio::time::advance(RETIRE_TIMEOUT + Duration::from_secs(1)).await;
    tokio::time::resume();
    assert_eq!(
        timeout(Duration::from_secs(5), r.body.read(&mut [0]))
            .await
            .unwrap(),
        Err(rpc::Error::Host(Failure::Stopped))
    );
    assert!(new.providers(deadline()).await.unwrap().is_empty());
    assert_eq!(host.active_calls(), (0, 0));
    host.shutdown().await.unwrap();
    assert_eq!(room.usage(), (0, 0, 0));
}

#[tokio::test]
async fn a_late_ack_after_upload_timeout_cannot_restart_the_body_or_poison_the_next_call() {
    let sandbox = TestSandbox::new();
    let host = peer(&sandbox);
    let snapshot = Arc::new(host.get().await.unwrap());
    let room = Room::for_memory(0);
    let payload = vec![b'a'; 24 << 20];
    let pending = snapshot.fetch(request("/ack"), &payload, charge(&room), deadline());
    tokio::pin!(pending);
    tokio::select! {
        _ = wait_for(&snapshot, "block") => (),
        _ = &mut pending => panic!("expected an outstanding upload"),
    }
    assert!(room.usage().1 >= payload.len());
    assert!(snapshot.providers(deadline()).await.unwrap().is_empty());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(16)).await;
    assert!(matches!(
        pending.await,
        Err(rpc::Error::Host(Failure::Timeout))
    ));
    tokio::time::resume();
    reading(&snapshot, "aborts", 1.).await;
    assert!(snapshot.providers(deadline()).await.unwrap().is_empty());
    assert_eq!(room.usage(), (0, 0, 0));
    assert_eq!(host.active_calls(), (0, 0));
    host.shutdown().await.unwrap();
}

fn mode(value: &str) -> rpc::Proxies {
    [("local".into(), [(String::new(), value.into())].into())].into()
}

#[tokio::test]
async fn list_retries_twice_and_never_retries_a_deadline_or_invalidated_call() {
    let s = TestSandbox::new();
    let host = peer(&s);
    let snapshot = host.get().await.unwrap();
    let mut book = listed::Listed::new(s.home(), &init(&s));
    let start = Instant::now();
    assert!(book.start(&host, mode("twice"), Some(deadline())));
    assert!(book.finish().await.unwrap().answered());
    assert!(start.elapsed() >= Duration::from_millis(750));
    reading(&snapshot, "listing", 3.).await;
    let old = book.current();
    assert!(book.start(&host, mode("reject"), Some(deadline())));
    assert!(matches!(
        book.finish().await,
        Err(listed::Error::Ask(rpc::Error::Operation(
            ErrorCode::Interrupted
        )))
    ));
    reading(&snapshot, "listing", 6.).await;
    assert!(Arc::ptr_eq(&old, &book.current()));
    for attempt in [7., 8.] {
        assert!(book.start(&host, mode("stall"), None));
        tokio::select! {
            _ = book.finish() => panic!("expected a pending list"),
            _ = reading(&snapshot, "listing", attempt) => (),
        }
        if attempt == 7. {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(31)).await;
            assert!(matches!(
                book.finish().await,
                Err(listed::Error::Ask(rpc::Error::Host(Failure::Timeout)))
            ));
            tokio::time::resume();
        } else {
            book.invalidate(&init(&s));
            assert!(!book.current().answered());
        }
        reading(&snapshot, "aborts", attempt - 6.).await;
        assert_eq!(host.active_calls(), (0, 0));
    }
    assert!(book.start(&host, mode("ok"), Some(deadline())));
    assert!(book.finish().await.unwrap().answered());
    reading(&snapshot, "listing", 9.).await;
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn return_payload_per_read_and_overhead_only_on_the_final_byte() {
    let sandbox = TestSandbox::new();
    let host = peer(&sandbox);
    let snapshot = Arc::new(host.get().await.unwrap());
    let room = Room::for_memory(0);
    let mut r = snapshot
        .fetch(request("/credit"), &[], charge(&room), deadline())
        .await
        .unwrap();
    assert_eq!(r.body.read(&mut []).await.unwrap(), 0);
    assert_eq!(r.body.read(&mut [0; 2]).await.unwrap(), 2);
    reading(&snapshot, "credits", 2.).await;
    assert_eq!(r.body.read(&mut [0; 2]).await.unwrap(), 1);
    reading(&snapshot, "credits", 2051.).await;
    drop(r);
    reading(&snapshot, "aborts", 1.).await;
    host.shutdown().await.unwrap();
}

#[tokio::test]
async fn invalid_sequences_fail_only_the_affected_stream() {
    let sandbox = TestSandbox::new();
    let host = peer(&sandbox);
    let snapshot = Arc::new(host.get().await.unwrap());
    let room = Room::for_memory(0);
    assert!(matches!(
        snapshot
            .fetch(request("/before"), &[], charge(&room), deadline())
            .await,
        Err(rpc::Error::Host(Failure::Protocol))
    ));
    for path in ["/bad", "/duplicate", "/over"] {
        let mut r = snapshot
            .fetch(request(path), &[], charge(&room), deadline())
            .await
            .unwrap();
        if path == "/over" {
            wait_for(&snapshot, "sent").await;
            for _ in 0..7 {
                assert_eq!(r.body.read(&mut [0; 65536]).await.unwrap(), 65536);
            }
        }
        assert_eq!(
            r.body.read(&mut [0]).await,
            Err(rpc::Error::Host(Failure::Protocol))
        );
    }
    reading(&snapshot, "aborts", 4.).await;
    assert!(snapshot.providers(deadline()).await.unwrap().is_empty());
    assert_eq!(host.active_calls(), (0, 0));
    host.shutdown().await.unwrap();
}
