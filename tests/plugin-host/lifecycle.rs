use moepie_core::plugins::{environment::Environment, *};
use moepie_unit_tests::TestSandbox;
use std::{fs, path::Path, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout};

fn init(specs: &[&str]) -> Init {
    Init {
        plugins: specs
            .iter()
            .map(|spec| Plugin {
                spec: spec.to_string(),
                target: String::new(),
                options: None,
            })
            .collect(),
        directory: String::new(),
        config: Default::default(),
        prefer: Default::default(),
        provider_options: Default::default(),
        serial: false,
        heavy_mb: 512,
        gateway: None,
    }
}
fn host(s: &TestSandbox, mode: &'static str, specs: &[&str]) -> Host {
    logged_host(s, mode, specs, Arc::new(|_| {}))
}
fn logged_host(s: &TestSandbox, mode: &'static str, specs: &[&str], log: Logger) -> Host {
    let env = Environment {
        root: s.home().into(),
        cache: s.path("cache"),
        vars: s.environment(),
    };
    let peer = s.path("peer.py");
    fs::write(&peer, include_bytes!("peer.py")).unwrap();
    let command = Arc::new(move || {
        env.command(
            Path::new(if cfg!(windows) { "python" } else { "python3" }),
            &env.root,
        )
        .arg("-I")
        .arg(&peer)
        .arg(mode)
    });
    let limits = Limits {
        init: Duration::from_secs(60),
        plugin: Duration::from_secs(5),
        options: Duration::from_secs(2),
        probe: Duration::from_secs(2),
        stop: Duration::from_millis(200),
        stable: Duration::from_secs(90),
        renewal: Duration::from_secs(4),
    };
    Host::new(
        Launch {
            credentials: None,
            command,
            log,
            limits,
        },
        init(specs),
    )
}
fn starts(s: &TestSandbox) -> usize {
    fs::read_to_string(s.path("starts"))
        .unwrap()
        .lines()
        .count()
}
#[tokio::test]
async fn serial_confirmation_is_bounded_and_preserves_order() {
    let s = TestSandbox::new();
    let h = host(&s, "normal", &["ok", "fatal", "also"]);
    let snap = h.get().await.unwrap();
    assert_eq!(starts(&s), 3);
    assert_eq!(
        snap.plugins
            .iter()
            .map(|e| (e.spec.as_str(), e.ok))
            .collect::<Vec<_>>(),
        [("ok", true), ("fatal", false), ("also", true)]
    );
    assert!(snap.plugins[1].reason.as_ref().unwrap().contains("exited"));
    assert!(matches!(
        h.reload(init(&["fatal", "fatal"])).await,
        Err(Failure::Exit)
    ));
    assert_eq!(starts(&s), 6);
    h.shutdown().await.unwrap();
}
#[tokio::test]
async fn lazy_restarts_coalesce_and_stop_after_three_crashes() {
    let s = TestSandbox::new();
    let h = host(&s, "crash", &["ok"]);
    for n in 1..=3 {
        let (a, b, c) = tokio::join!(h.get(), h.get(), h.get());
        let pid = a.unwrap().pid;
        assert!(pid.is_some());
        assert_eq!(b.unwrap().pid, pid);
        assert_eq!(c.unwrap().pid, pid);
        assert_eq!(starts(&s), n);
        assert!(matches!(
            h.set_provider_options(Default::default()).await,
            Err(Failure::Exit)
        ));
    }
    assert!(matches!(h.get().await, Err(Failure::Suspended)));
    assert_eq!(starts(&s), 3);
    let result = h.reload(init(&["new"])).await.unwrap();
    assert_eq!(result.plugins[0].spec, "new");
    assert_eq!(starts(&s), 4);
    h.shutdown().await.unwrap();
}
#[tokio::test]
async fn stable_runs_restart_the_crash_count_at_one() {
    let s = TestSandbox::new();
    let h = host(&s, "crash", &["ok"]);
    for n in 1..=5 {
        h.get().await.unwrap();
        assert_eq!(starts(&s), n);
        if n <= 3 {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(90)).await;
            tokio::time::resume();
        }
        assert!(matches!(
            h.set_provider_options(Default::default()).await,
            Err(Failure::Exit)
        ));
    }
    assert!(matches!(h.get().await, Err(Failure::Suspended)));
    assert_eq!(starts(&s), 5);
    h.shutdown().await.unwrap();
}

#[tokio::test]
async fn only_success_in_the_current_generation_breaks_a_crash_streak() {
    let s = TestSandbox::new();
    let h = host(&s, "crash", &["ok"]);
    let first = h.get().await.unwrap();
    for n in 1..=4 {
        let current = h.get().await.unwrap();
        assert_eq!(starts(&s), n);
        if n == 2 {
            current.record_call_success();
        } else {
            first.record_call_success();
        }
        assert!(matches!(
            h.set_provider_options(Default::default()).await,
            Err(Failure::Exit)
        ));
    }
    assert!(matches!(h.get().await, Err(Failure::Suspended)));
    h.shutdown().await.unwrap();
}

#[tokio::test]
async fn missed_probe_replaces_only_an_unresponsive_process() {
    for (mode, count) in [("slow", 1), ("hung", 2)] {
        let s = TestSandbox::new();
        let h = host(&s, mode, &["ok"]);
        let pid = h.get().await.unwrap().pid;
        assert!(matches!(
            h.set_provider_options(Default::default()).await,
            Err(Failure::Timeout)
        ));
        let next = h.get().await.unwrap();
        assert_eq!(next.pid == pid, mode == "slow");
        assert_eq!(starts(&s), count);
        h.shutdown().await.unwrap();
    }
}

// A frame on the same pipe as Renewing confirms that each generation has
// consumed the transition. Move the simulated clock only after that point.
async fn release_peers(
    s: &TestSandbox,
    peers: &[Snapshot],
    phase: &'static str,
    elapsed: Duration,
) {
    let loads: Vec<_> = peers.iter().map(|peer| peer.loads.clone()).collect();
    let now = Instant::now();
    tokio::task::spawn_blocking(move || {
        let start = std::time::Instant::now();
        for load in loads {
            while load.read().unwrap().get("test", "", phase, now).is_none() {
                assert!(start.elapsed() < Duration::from_secs(4), "missing {phase}");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    })
    .await
    .unwrap();
    tokio::time::advance(elapsed).await;
    fs::write(s.path(&format!("release-{phase}")), []).unwrap();
}

async fn finish_renewal(h: &Host, s: &TestSandbox, first: Snapshot, heavy: bool) -> Vec<Snapshot> {
    // Freeze before the old host starts retiring, including the time it takes
    // to start its replacement. A real watchdog also inhibits auto-advance.
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let watchdog = tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(10)));
    tokio::time::pause();
    let start = Instant::now();
    let mut peers = vec![first];
    let retire = async {
        h.set_provider_options(Default::default()).await.unwrap();
        if heavy {
            peers.push(h.get().await.unwrap());
            assert_ne!(peers[0].pid, peers[1].pid);
            assert_eq!(starts(s), 2);
        }
        let wall = std::time::Instant::now();
        let save = async {
            // Cross the initial 200 ms limit, then use most of the fresh
            // 200 ms grace granted when the final renewal is persisted.
            release_peers(s, &peers, "saving", Duration::from_millis(250)).await;
            release_peers(s, &peers, "flushing", Duration::from_millis(150)).await;
        };
        let (result, ()) = tokio::join!(h.shutdown(), save);
        result.unwrap();
        assert!(wall.elapsed() < Duration::from_secs(4));
    };
    tokio::select! {
        _ = watchdog => panic!("renewal or shutdown stalled"),
        () = retire => {}
    }
    assert_eq!(start.elapsed(), Duration::from_millis(400));
    tokio::time::resume();
    drop(release);
    peers
}

#[tokio::test]
async fn unsaved_renewals_survive_shutdown_and_replacement() {
    for mode in ["renew", "heavy", "never"] {
        let s = TestSandbox::new();
        let saved = Arc::new(std::sync::Mutex::new(Vec::new()));
        let logs = saved.clone();
        let h = logged_host(
            &s,
            mode,
            &["ok"],
            Arc::new(move |line| logs.lock().unwrap().push(line.to_owned())),
        );
        let first = h.get().await.unwrap();
        if mode == "never" {
            h.set_provider_options(Default::default()).await.unwrap();
            let start = Instant::now();
            timeout(Duration::from_secs(10), h.shutdown())
                .await
                .unwrap()
                .unwrap();
            assert!(start.elapsed() >= Duration::from_secs(4));
            let pid = first.pid.unwrap();
            assert!(!s.path(&format!("saved-{pid}")).exists());
        } else {
            for peer in finish_renewal(&h, &s, first, mode == "heavy").await {
                let pid = peer.pid.unwrap();
                let read = |name| fs::read_to_string(s.path(&format!("{name}-{pid}"))).unwrap();
                assert_eq!(read("saved"), "saved\n");
                assert_eq!(read("exited"), format!("{pid}\n"));
                assert!(saved.lock().unwrap().contains(&format!("saved by {pid}")));
            }
        }
    }
}

#[tokio::test]
async fn no_renewal_has_no_extended_shutdown() {
    let s = TestSandbox::new();
    let h = host(&s, "no-stop", &["ok"]);
    h.get().await.unwrap();
    let start = Instant::now();
    h.shutdown().await.unwrap();
    assert!(start.elapsed() >= Duration::from_millis(200));
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn failed_wait_never_blocks_on_a_live_writer() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let wait = async {
        Err::<std::process::ExitStatus, _>(std::io::Error::from(std::io::ErrorKind::TimedOut))
    };
    let result = timeout(Duration::from_secs(1), receive_frame(&mut rx, wait)).await;
    assert!(matches!(result, Ok(Err(Failure::Sweep))));
    assert!(!tx.is_closed());
}

#[tokio::test]
async fn retirement_cannot_publish_to_the_new_session() {
    let s = TestSandbox::new();
    let h = host(&s, "retire", &["previous"]);
    let old = h.get().await.unwrap();
    let fresh = h.reload(init(&["current"])).await.unwrap();
    assert_ne!(old.pid, fresh.pid);
    let result = h.set_provider_options(Default::default()).await.unwrap();
    assert_eq!(result.pid, fresh.pid);
    assert_eq!(result.plugins[0].spec, "current");
    h.shutdown().await.unwrap();
    assert_eq!(fresh.loads.read().unwrap().fresh(Instant::now()).count(), 0);
    assert_eq!(starts(&s), 2);
}

#[tokio::test]
async fn a_late_answer_after_pong_cannot_kill_the_host() {
    let s = TestSandbox::new();
    let h = host(&s, "late", &["ok"]);
    let snap = h.get().await.unwrap();
    assert!(matches!(
        h.set_provider_options(Default::default()).await,
        Err(Failure::Timeout)
    ));
    timeout(Duration::from_secs(6), async {
        while snap
            .loads
            .read()
            .unwrap()
            .get("late", "", "seen", Instant::now())
            .is_none()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(h.get().await.unwrap().pid, snap.pid);
    h.shutdown().await.unwrap();
}

#[tokio::test]
async fn shutdown_during_init_stops_the_pending_launch() {
    let s = TestSandbox::new();
    let h = host(&s, "silent", &["ok"]);
    let caller = h.clone();
    let pending = tokio::spawn(async move { caller.get().await });
    timeout(Duration::from_secs(10), async {
        while !s.path("starts").is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    timeout(Duration::from_secs(2), h.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(pending.await.unwrap(), Err(Failure::Stopped)));
    assert_eq!(starts(&s), 1);
}

#[tokio::test]
async fn empty_list_never_starts_bun() {
    let s = TestSandbox::new();
    let h = host(&s, "normal", &[]);
    assert_eq!(h.get().await.unwrap().pid, None);
    assert!(!s.path("starts").exists());
    h.shutdown().await.unwrap();
}
#[tokio::test]
async fn diagnostic_stream_drains_long_lines_and_keeps_the_unterminated_tail() {
    let s = TestSandbox::new();
    let saved = Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = saved.clone();
    let h = logged_host(
        &s,
        "diagnostics",
        &["ok"],
        Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
    );
    assert!(h.get().await.unwrap().plugins[0].ok);
    timeout(Duration::from_secs(10), h.shutdown())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(starts(&s), 1);
    let logs = saved.lock().unwrap();
    assert_eq!(logs.len(), 3);
    assert_eq!(logs[0].len(), 2046);
    assert_eq!(logs[0], "界".repeat(682));
    assert_eq!(logs[1], "next line [redacted]");
    assert_eq!(logs[2], "last line");
}

#[test]
fn lifetime_and_log_limits_are_the_contract() {
    let l = Limits::default();
    assert_eq!(
        [
            l.init,
            l.plugin,
            l.options,
            l.probe,
            l.stop,
            l.renewal,
            RETIRE_TIMEOUT
        ]
        .map(|d| d.as_secs()),
        [120, 20, 2, 5, 2, 15, 600]
    );
    assert_eq!(l.stable, Duration::from_secs(600));
    assert_eq!(MAX_LOG_LINE, 4 << 20);
    assert_eq!(MAX_LINE_BYTES, 32 << 20);
    let line = diagnostic(
        "Bad\u{0007} module /home/alice/plug.ts C:\\Users\\alice\\file token=fixture Bearer secret-value",
    );
    assert!(line.contains("Bad") && line.contains("module"));
    for bad in ["alice", "fixture", "secret-value", "\u{0007}"] {
        assert!(!line.contains(bad), "{line}");
    }
    assert_eq!(diagnostic(&"你".repeat(4096)).len(), 2046);
    for private in [
        "body=hidden",
        "account: hidden",
        "account_id=hidden",
        "requestBody: hidden",
        "user-id=hidden",
        "{\"messages\":[\"hidden\"]}",
        "p#hidden",
        "hidden@example.test",
    ] {
        assert!(!diagnostic(private).contains("hidden"), "{private}");
    }
}
