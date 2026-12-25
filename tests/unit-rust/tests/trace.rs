use jiff::{SignedDuration, Timestamp};
use moepie_core::{
    access::{Edit, FILE_NAME, KeyStore, NewKey},
    routes::Seat,
};
use moepie_gateway::trace::*;
use moepie_protocol::Protocol;
use moepie_unit_tests::{ManualClock, TestSandbox};
use serde_json::json;
use std::{sync::Arc, time::Duration};
const OWNER: Reader<'static> = Reader {
    origin: Origin::Local,
    who: None,
};
fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::at("2026-12-25T00:00:00Z"))
}
fn lane(p: &str) -> Lane {
    Lane::new(p, "m", &format!("opaque-{p}"))
}
fn ok() -> ResultInfo {
    ResultInfo {
        status: 200,
        served: "actual".into(),
        tier_served: "default".into(),
        ttft: 7,
        ..Default::default()
    }
}
fn routed(t: &Trace) -> Request {
    let mut r = t.begin(Start::default());
    r.routed(Plan::default());
    r
}

#[tokio::test(start_paused = true)]
async fn session_follows_handoff_and_completion() {
    let time = clock();
    let t = Trace::new(time.clone());
    let mut r = t.begin(Start {
        model: "group/g",
        agent: "codex",
        session: "s",
        tier: "fast",
        ..Default::default()
    });
    r.routed(Plan {
        group: "g".into(),
        rule: 2,
        order: vec![lane("a"), lane("b")],
        left: vec![],
    });
    r.skip(lane("c"), Skip::Cooling);
    r.attempt(lane("a"));
    time.advance(SignedDuration::from_millis(40));
    r.end_attempt(ResultInfo {
        status: 429,
        fail: Some(Failure::Http),
        rested: true,
        ..Default::default()
    });
    let mut b = lane("b");
    b.effort = "high".into();
    b.tier = "priority".into();
    r.attempt(b);
    let latest = t.latest(OWNER, "s", 0, Duration::ZERO).await.unwrap();
    let route = latest.route.unwrap();
    assert_eq!(
        (&*route.asked, &*route.model, &*route.effort),
        ("group/g", "b/m", "high")
    );
    assert_eq!(
        (route.rule, route.tries[0].status, route.tries[0].ms),
        (2, 429, 40)
    );
    assert!(!route.tries[1].done && !route.done);
    assert_eq!((t.lane_busy(&lane("a")), t.lane_busy(&lane("b"))), (0, 1));
    let future = t.latest(OWNER, "s", latest.seq, Duration::from_secs(5));
    tokio::pin!(future);
    assert!(futures_util::poll!(&mut future).is_pending());
    time.advance(SignedDuration::from_millis(60));
    r.finish(ok());
    let end = future.await.unwrap().route.unwrap();
    assert_eq!((end.ms, end.tries[1].ms, end.ttft_ms), (100, 60, 7));
    assert_eq!(
        (
            end.status,
            end.done,
            end.served.as_str(),
            end.tier_served.as_str()
        ),
        (200, true, "actual", "default")
    );
    assert!(
        t.latest(OWNER, "other", 0, Duration::ZERO)
            .await
            .unwrap()
            .route
            .is_none()
    );
    let st = t.snapshot(OWNER, latest.seq).unwrap();
    assert_eq!(
        (st.totals.requests, st.totals.rerouted, st.totals.errors),
        (1, 1, 0)
    );
    assert_eq!(st.routes[0].left[0].skip, Some(Skip::Cooling));
    assert_eq!(st.routes[0].order[0].provider, "a");
    assert_eq!(st.routes[0].provider, "b");
    assert_eq!(t.busy().requests, 0);
}
#[tokio::test(start_paused = true)]
async fn last_attempt_and_finish_share_delivery_facts() {
    for (attempt, finish) in [
        (ok(), ResultInfo::default()),
        (ResultInfo::default(), ok()),
        (
            ResultInfo {
                tier_served: String::new(),
                ..ok()
            },
            ResultInfo {
                served: "other".into(),
                ttft: 20,
                ..ok()
            },
        ),
    ] {
        let t = Trace::new(clock());
        let mut r = t.begin(Start {
            session: "s",
            ..Default::default()
        });
        r.attempt(lane("a"));
        r.end_attempt(ResultInfo {
            status: 200,
            ..attempt
        });
        r.finish(ResultInfo {
            status: 502,
            fail: Some(Failure::Cut),
            ..finish
        });
        let route = t
            .latest(OWNER, "s", 0, Duration::ZERO)
            .await
            .unwrap()
            .route
            .unwrap();
        assert_eq!(
            (
                route.served.as_str(),
                route.ttft_ms,
                route.tier_served.as_str()
            ),
            ("actual", 7, "default")
        );
        assert_eq!(route.tries[0].tier_served, "default");
        assert_eq!((route.status, route.error), (502, Some(Failure::Cut)));
        assert_eq!((route.tries[0].status, route.tries[0].fail), (200, None));
        let st = t.snapshot(OWNER, 0).unwrap();
        let r = &st.routes[0];
        for facts in [&r.result, &r.tries[0].result] {
            assert_eq!(
                (
                    facts.served.as_str(),
                    facts.ttft,
                    facts.tier_served.as_str()
                ),
                ("actual", 7, "default")
            );
        }
    }
}

#[test]
fn drop_error_and_panic_release_once() {
    let t = Trace::new(clock());
    let mut a = t.begin(Start {
        agent: "codex",
        ..Default::default()
    });
    a.attempt(lane("a"));
    let mut b = routed(&t);
    b.attempt(lane("a"));
    let active = t.active(OWNER).unwrap();
    assert_eq!((active[0].id, active[1].id), (a.id(), b.id()));
    assert_eq!((t.busy().codex, t.lane_busy(&lane("a"))), (1, 2));
    drop(a);
    assert!(t.busy().codex_last_ms.is_some());
    assert_eq!((t.busy().codex, t.lane_busy(&lane("a"))), (0, 1));
    b.finish(ResultInfo {
        status: 503,
        fail: Some(Failure::Transport),
        ..Default::default()
    });
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut r = routed(&t);
        r.attempt(lane("a"));
        panic!("handler");
    }));
    assert!(panic.is_err());
    assert_eq!((t.busy().requests, t.lane_busy(&lane("a"))), (0, 0));
    let st = t.snapshot(OWNER, 0).unwrap();
    assert_eq!((st.totals.requests, st.totals.errors), (3, 3));
    assert_eq!(st.routes[0].tries[0].result.fail, Some(Failure::Gone));
    assert_eq!(st.routes[1].result.status, 503);
    assert_eq!(st.routes[2].tries[0].result.fail, Some(Failure::Panic));
    assert!(st.routes.iter().all(|r| r.done && r.tries[0].done));
}
fn early_skip_with_plan(shown: bool) {
    let t = Trace::new(clock());
    let mut r = t.begin(Start::default());
    if shown {
        r.show("m");
    }
    r.skip(lane("early"), Skip::Budget);
    if !shown {
        assert_eq!(t.snapshot(OWNER, 0).unwrap().seq, 0);
    }
    let mut planned = lane("plan");
    planned.skip = Some(Skip::Cooling);
    r.routed(Plan {
        left: vec![planned],
        ..Default::default()
    });
    r.skip(lane("late"), Skip::Busy);
    let st = t.snapshot(OWNER, 0).unwrap();
    let skips: Vec<_> = st.routes[0]
        .left
        .iter()
        .map(|l| (l.provider.as_str(), l.skip))
        .collect();
    assert_eq!(
        skips,
        [
            ("early", Some(Skip::Budget)),
            ("plan", Some(Skip::Cooling)),
            ("late", Some(Skip::Busy))
        ]
    );
}

#[test]
fn pending_skip_survives_routing() {
    early_skip_with_plan(false);
}

#[test]
fn shown_skip_survives_routing() {
    early_skip_with_plan(true);
}

#[test]
fn trim_done_before_live_and_bound_growth() {
    let t = Trace::bounded(clock(), 2, 32768);
    let mut a = routed(&t);
    a.attempt(lane("a"));
    routed(&t).finish(ok());
    let b = routed(&t);
    assert_eq!(t.snapshot(OWNER, 0).unwrap().ids, [a.id(), b.id()]);
    let c = routed(&t);
    assert_eq!(t.snapshot(OWNER, 0).unwrap().ids, [b.id(), c.id()]);
    assert_eq!(t.lane_busy(&lane("a")), 1);
    drop(a);
    assert_eq!(t.lane_busy(&lane("a")), 0);
    assert_eq!(t.busy().requests, 2);
    let t = Trace::bounded(clock(), 60, 16384);
    let mut a = routed(&t);
    routed(&t).finish(ok());
    let mut huge = lane("a");
    huge.soon.push(Some("x".repeat(20000)));
    a.skip(huge, Skip::Budget);
    assert!(t.snapshot(OWNER, 0).unwrap().ids.is_empty());
    assert_eq!(t.busy().requests, 1);
    a.finish(ok());
    assert_eq!(t.snapshot(OWNER, 0).unwrap().totals.requests, 2);
}
#[tokio::test(start_paused = true)]
async fn unpublished_drop_does_not_wake_readers() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Wake, Waker};
    struct ReadWake(AtomicBool);
    impl Wake for ReadWake {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let t = Trace::new(clock());
    let count = Arc::new(ReadWake(AtomicBool::new(false)));
    let waker = Waker::from(count.clone());
    let mut cx = Context::from_waker(&waker);
    let mut poll = Box::pin(t.poll(OWNER, 0, Duration::from_secs(25)));
    assert!(poll.as_mut().poll(&mut cx).is_pending());
    drop(t.begin(Start::default()));
    assert!(!count.0.load(Ordering::Relaxed));
    assert_eq!(t.snapshot(OWNER, 0).unwrap().seq, 0);
    let _published = routed(&t);
    assert!(count.0.load(Ordering::Relaxed));
}

#[tokio::test(start_paused = true)]
async fn empty_wakes_do_not_end_or_extend_poll() {
    let t = Trace::new(clock());
    let start = tokio::time::Instant::now();
    let poll = t.poll(OWNER, 0, Duration::from_secs(25));
    tokio::pin!(poll);
    assert!(futures_util::poll!(&mut poll).is_pending());
    tokio::time::advance(Duration::from_secs(1)).await;
    drop(t.begin(Start::default()));
    assert!(futures_util::poll!(&mut poll).is_pending());
    assert_eq!(poll.await.unwrap().seq, 0);
    assert_eq!(start.elapsed(), Duration::from_secs(25));
}

#[tokio::test(start_paused = true)]
async fn withdrawn_placeholder_is_not_a_new_route() {
    let t = Trace::new(clock());
    let poll = t.poll(OWNER, 0, Duration::from_secs(25));
    tokio::pin!(poll);
    assert!(futures_util::poll!(&mut poll).is_pending());
    let mut transient = t.begin(Start::default());
    transient.show("temporary");
    assert!(futures_util::poll!(&mut poll).is_pending());
    drop(transient);
    tokio::time::advance(Duration::from_millis(250)).await;
    assert!(futures_util::poll!(&mut poll).is_pending());
    let next = routed(&t);
    let st = poll.await.unwrap();
    assert_eq!(st.ids, [next.id()]);
    assert_eq!(st.routes[0].id, next.id());
}

#[test]
fn placeholder_yields_to_route() {
    let t = Trace::new(clock());
    drop(t.begin(Start::default()));
    assert_eq!(t.snapshot(OWNER, 0).unwrap().seq, 0);
    let mut r = t.begin(Start {
        agent: "codex",
        ..Default::default()
    });
    r.phase("redact");
    r.show("model");
    let view = t.snapshot(OWNER, 0).unwrap();
    let p = &view.routes[0];
    assert_eq!(
        (&*p.model, &*p.agent, &*p.phase),
        ("model", "codex", "redact")
    );
    assert_eq!(json!(&p)["order"], json!([]));
    r.routed(Plan::default());
    assert_eq!(t.snapshot(OWNER, 0).unwrap().ids, [r.id()]);
    let mut quick = t.begin(Start::default());
    quick.show("pending");
    drop(quick);
    assert_eq!(t.snapshot(OWNER, 0).unwrap().ids, [r.id()]);
    let mut slow = t.begin(Start::default());
    slow.show("slow");
    slow.finish(ResultInfo {
        status: 408,
        fail: Some(Failure::Body),
        ..Default::default()
    });
    assert_eq!(t.snapshot(OWNER, 0).unwrap().routes[1].result.status, 408);
}
#[tokio::test(start_paused = true)]
async fn browser_key_cannot_read_even_its_own_session() {
    let home = TestSandbox::new();
    let store = KeyStore::create(&home.path(FILE_NAME)).unwrap();
    let key = store.add("extension", NewKey::Browser).unwrap();
    let who = store.check(key.secret(), Timestamp::UNIX_EPOCH).unwrap();
    assert!(who.browser);
    let t = Trace::new(clock());
    let mut r = t.begin(Start {
        session: "s",
        key_id: &who.key_id,
        ..Default::default()
    });
    r.routed(Plan::default());
    for origin in [Origin::Local, Origin::Shared] {
        let reader = Reader {
            origin,
            who: Some(&who),
        };
        assert_eq!(
            t.latest(reader, "s", 0, Duration::ZERO).await.unwrap_err(),
            Denied::Forbidden
        );
        assert_eq!(t.snapshot(reader, 0).unwrap_err(), Denied::Forbidden);
        assert_eq!(t.active(reader).unwrap_err(), Denied::Forbidden);
        assert_eq!(
            t.poll(reader, 0, Duration::ZERO).await.unwrap_err(),
            Denied::Forbidden
        );
    }
}

#[tokio::test(start_paused = true)]
async fn owner_only_and_scoped_session() {
    let t = Trace::new(clock());
    for origin in [Origin::Remote, Origin::Shared, Origin::Proxied] {
        let reader = Reader { origin, who: None };
        assert_eq!(t.snapshot(reader, 0).unwrap_err(), Denied::Forbidden);
        assert_eq!(t.active(reader).unwrap_err(), Denied::Forbidden);
        assert_eq!(
            t.latest(reader, "s", 0, Duration::ZERO).await.unwrap_err(),
            Denied::Forbidden
        );
    }
    let home = TestSandbox::new();
    let store = KeyStore::create(&home.path(FILE_NAME)).unwrap();
    let k = store.add("sample", NewKey::Generated).unwrap();
    store
        .edit(
            &k.key.id,
            &store.list().unwrap().revision,
            Edit::Models(vec!["p/m".into()]),
            Timestamp::UNIX_EPOCH,
        )
        .unwrap();
    let who = store.check(k.secret(), Timestamp::UNIX_EPOCH).unwrap();
    let reader = Reader {
        origin: Origin::Local,
        who: Some(&who),
    };
    assert_eq!(t.snapshot(reader, 0).unwrap_err(), Denied::Restricted);
    assert_eq!(t.active(reader).unwrap_err(), Denied::Restricted);
    let session = "private-conversation";
    for (key_id, p) in [(who.key_id.as_str(), "mine"), ("foreign", "theirs")] {
        let mut r = t.begin(Start {
            key_id,
            session,
            ..Default::default()
        });
        r.attempt(Lane::new(p, "m", "unpublished-lane-key"));
        r.finish(ok());
    }
    let mine = t
        .latest(reader, session, 0, Duration::ZERO)
        .await
        .unwrap()
        .route
        .unwrap();
    assert_eq!(mine.model, "mine/m");
    let shared = Reader {
        origin: Origin::Shared,
        ..reader
    };
    assert_eq!(
        t.latest(shared, session, 0, Duration::ZERO)
            .await
            .unwrap()
            .route
            .unwrap()
            .model,
        "mine/m"
    );
    assert_eq!(
        t.latest(OWNER, session, 0, Duration::ZERO)
            .await
            .unwrap()
            .route
            .unwrap()
            .model,
        "theirs/m"
    );
    let raw = json!(t.snapshot(OWNER, 0).unwrap()).to_string();
    for text in [
        session,
        "foreign",
        who.key_id.as_str(),
        "unpublished-lane-key",
        k.secret(),
    ] {
        assert!(!raw.contains(text));
    }
    assert!(!raw.contains("\"body\""));
}
#[tokio::test(start_paused = true)]
async fn broadcast_between_check_and_first_poll_is_observed() {
    let changed = tokio::sync::Notify::new();
    let seq = std::sync::Mutex::new(0);
    let notified = changed.notified();
    assert_eq!(*seq.lock().unwrap(), 0);
    *seq.lock().unwrap() += 1;
    changed.notify_waiters();
    tokio::pin!(notified);
    assert!(futures_util::poll!(&mut notified).is_ready());
    assert_eq!(*seq.lock().unwrap(), 1);
}

#[tokio::test(start_paused = true)]
async fn coalesces_updates_without_missing_wake() {
    let t = Trace::new(clock());
    let future = t.poll(OWNER, 0, Duration::from_secs(30));
    tokio::pin!(future);
    assert!(futures_util::poll!(&mut future).is_pending());
    let mut a = routed(&t);
    assert!(futures_util::poll!(&mut future).is_pending());
    a.attempt(lane("a"));
    a.finish(ok());
    tokio::time::advance(Duration::from_millis(249)).await;
    assert!(futures_util::poll!(&mut future).is_pending());
    tokio::time::advance(Duration::from_millis(1)).await;
    let st = future.await.unwrap();
    assert_eq!(st.routes.len(), 1);
    assert!(st.routes[0].done);
    assert!(t.snapshot(OWNER, st.seq).unwrap().routes.is_empty());
    assert_eq!(t.snapshot(OWNER, u64::MAX).unwrap().ids, st.ids);
}
#[tokio::test(start_paused = true)]
async fn empty_poll_respects_request_and_server_deadlines() {
    let t = Trace::new(clock());
    for seconds in [1, 30] {
        let start = tokio::time::Instant::now();
        let snapshot = t
            .poll(OWNER, 0, Duration::from_secs(seconds))
            .await
            .unwrap();
        assert!(snapshot.routes.is_empty());
        assert_eq!(start.elapsed(), Duration::from_secs(seconds.min(25)));
    }
}

#[test]
fn live_history_accepts_the_exact_byte_limit() {
    // Measure one empty row via public eviction behavior so this also works
    // with different pointer widths and timestamp representations.
    let (mut lo, mut hi) = (0, 8192);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        let t = Trace::bounded(clock(), 1, mid);
        let _row = routed(&t);
        if t.snapshot(OWNER, 0).unwrap().ids.is_empty() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    for extra in [0, 1] {
        let t = Trace::new(clock());
        let live = (0..60).map(|_| routed(&t)).collect::<Vec<_>>();
        let mut last = t.begin(Start::default());
        last.routed(Plan {
            group: String::with_capacity((8 << 20) - 61 * hi + extra),
            ..Default::default()
        });
        let ids = t.snapshot(OWNER, 0).unwrap().ids;
        assert_eq!(ids.len(), 61 - extra);
        assert_eq!(ids[0], live[extra].id());
        assert_eq!(ids.last(), Some(&last.id()));
    }
}

#[test]
fn default_history_keeps_live_rows_up_to_hard_limit() {
    let t = Trace::new(clock());
    let mut live: Vec<_> = (0..120).map(|_| routed(&t)).collect();
    let ids = |rows: &[Request]| rows.iter().map(Request::id).collect::<Vec<_>>();
    assert_eq!(t.snapshot(OWNER, 0).unwrap().ids, ids(&live));
    live.push(routed(&t));
    assert_eq!(t.snapshot(OWNER, 0).unwrap().ids, ids(&live[1..]));
    assert_eq!(t.active(OWNER).unwrap().len(), 121);
    for r in live.drain(61..) {
        r.finish(ok());
    }
    assert_eq!(t.snapshot(OWNER, 0).unwrap().ids, ids(&live[1..]));
    live.pop().unwrap().finish(ok());
    assert_eq!(t.snapshot(OWNER, 0).unwrap().ids.len(), 60);
}

#[test]
fn folder_is_scoped_and_follows_moves() {
    let t = Trace::new(clock());
    for (agent, key_id, session, folder, expected) in [
        ("cli", "a", "s", "/old/src/one", "src/one"),
        ("other", "a", "s", "", ""),
        ("cli", "b", "s", "", ""),
        ("cli", "a", "", "", ""),
        ("cli", "a", "s", "", "src/one"),
        ("cli", "a", "s", r"C:\new\src\two", "src/two"),
        ("cli", "a", "s", "", "src/two"),
    ] {
        t.begin(Start {
            agent,
            key_id,
            session,
            folder,
            ..Default::default()
        })
        .finish(ok());
        assert_eq!(
            t.snapshot(OWNER, 0).unwrap().routes.last().unwrap().folder,
            expected
        );
    }
}

#[tokio::test(start_paused = true)]
async fn budget_limits_local_and_shared_reads() {
    let t = Trace::new(clock());
    let home = TestSandbox::new();
    let store = KeyStore::create(&home.path(FILE_NAME)).unwrap();
    let k = store.add("sample", NewKey::Generated).unwrap();
    let now = Timestamp::UNIX_EPOCH;
    let full = store.check(k.secret(), now).unwrap();
    store
        .edit(
            &k.key.id,
            &store.list().unwrap().revision,
            Edit::Limit(
                None,
                moepie_core::budget::Limit {
                    tokens: 10,
                    ..Default::default()
                },
            ),
            now,
        )
        .unwrap();
    let limited = store.check(k.secret(), now).unwrap();
    assert!(limited.limited() && !limited.restricted());
    let local = Reader {
        origin: Origin::Local,
        who: Some(&limited),
    };
    assert_eq!(t.snapshot(local, 0).unwrap_err(), Denied::Restricted);
    assert_eq!(t.active(local).unwrap_err(), Denied::Restricted);
    for (key_id, model) in [(limited.key_id.as_str(), "mine"), ("foreign", "theirs")] {
        t.begin(Start {
            key_id,
            session: "s",
            model,
            ..Default::default()
        })
        .finish(ok());
    }
    for (who, expected) in [(&full, "theirs"), (&limited, "mine")] {
        let reader = Reader {
            origin: Origin::Shared,
            who: Some(who),
        };
        assert_eq!(t.snapshot(reader, 0).unwrap_err(), Denied::Forbidden);
        assert_eq!(t.active(reader).unwrap_err(), Denied::Forbidden);
        assert_eq!(
            t.latest(reader, "s", 0, Duration::ZERO)
                .await
                .unwrap()
                .route
                .unwrap()
                .asked,
            expected
        );
        assert_eq!(
            t.latest(reader, "  ", 0, Duration::ZERO).await.unwrap_err(),
            Denied::MissingSession
        );
    }
}

#[test]
fn folder_and_order_metadata() {
    assert_eq!(short_folder("go/src"), "go/src");
    assert_eq!(short_folder("repo:/src"), "repo:/src");
    assert_eq!(short_folder(r"D:\"), "");
    assert_eq!(short_folder(r"C:\private\src\tool"), "src/tool");
    let t = Trace::new(clock());
    for (session, folder) in [("s", "/private/repo/中文/"), ("s", ""), ("other", "")] {
        let mut r = t.begin(Start {
            session,
            folder,
            ..Default::default()
        });
        r.routed(Plan::default());
        r.finish(ok());
    }
    let st = t.snapshot(OWNER, 0).unwrap();
    assert_eq!(st.routes[1].folder, "repo/中文");
    assert_eq!(st.routes[2].folder, "");
    assert!(!json!(st).to_string().contains("private"));
    let seat = Seat {
        known: true,
        used: 71.,
        soon: vec![Some(Timestamp::UNIX_EPOCH), None],
        lapse: Some(Timestamp::UNIX_EPOCH),
        ..Default::default()
    };
    let l = lane("a").weighed(&seat, (355., 500., "credits"));
    assert_eq!(l.soon, [l.lapse.clone(), None]);
    assert_eq!(l.lapse, Some(Timestamp::UNIX_EPOCH.to_string()));
    assert_eq!(json!(l)["amount"], 355.);
    assert_eq!(json!(l)["unit"], "credits");
    assert!(json!(lane("a")).get("limit").is_none());
}
#[test]
fn tiers_are_wire_facts() {
    for v in [
        json!({"service_tier":"priority"}),
        json!({"response":{"service_tier":"priority"}}),
        json!({"usage":{"service_tier":"priority"}}),
        json!({"message":{"usage":{"service_tier":"priority"}}}),
    ] {
        assert_eq!(served_tier(&v, false), "priority");
    }
    let full = "x".repeat(32);
    assert_eq!(served_tier(&json!({"service_tier":full}), false), full);
    let auto = json!({"response":{"service_tier":"auto"}});
    assert_eq!(served_tier(&auto, true), "");
    assert_eq!(served_tier(&auto, false), "auto");
    assert_eq!(served_tier(&json!({"service_tier":"default"}), true), "");
    assert_eq!(
        served_tier(&json!({"service_tier":"default"}), false),
        "default"
    );
    assert_eq!(
        served_tier(&json!({"service_tier":"x".repeat(33)}), false),
        ""
    );
    let v = json!({"speed":"fast","service_tier":" custom "});
    assert_eq!(body_tier(Protocol::Messages, &v), "fast");
    assert_eq!(body_tier(Protocol::Chat, &v), "custom");
    assert_eq!(body_tier(Protocol::Gemini, &v), "");
    assert_eq!(body_tier(Protocol::Responses, &json!({"input":[v]})), "");
}
