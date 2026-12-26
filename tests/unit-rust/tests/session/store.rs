use super::*;
use moepie_core::routes::groups::{Group, RuleRequest};
use moepie_gateway::affinity::{Affinity, RuleInput};
use moepie_protocol::ir::Usage;
use serde_json::{Value, json};
use std::{fs, time::Duration};

const MONTH: i64 = 30 * 24 * 3600 * 1000;

#[tokio::test(start_paused = true)]
async fn coalesced_and_shutdown() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions");
    let t = Affinity::open(path.clone(), 0).await;
    let h = headers(&[
        ("session_id", "private-session"),
        ("x-claude-code-agent-id", "private-agent"),
    ]);
    let body = br#"{"input":"private-words"}"#;
    let req = parse(Protocol::Responses, body).unwrap();
    let k = Session::identify(&h, body, &req).key("private-caller", "g");
    let c = route("a");
    for i in 0..20 {
        t.remember(k, &c, completion(i, &Usage::default(), true, i as i64));
    }
    tokio::time::advance(Duration::from_millis(1999)).await;
    assert!(!path.exists());
    tokio::time::advance(Duration::from_millis(1)).await;
    // Wait on the actual atomic rename, without forcing a manual flush.
    let watch = path.clone();
    tokio::task::spawn_blocking(move || {
        let start = std::time::Instant::now();
        while !watch.exists() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::yield_now();
        }
    })
    .await
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let file = fs::read_to_string(&path).unwrap();
    assert!(!file.contains("private-"));
    let json: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(json["answers"][0][1]["turn"], 19);
    let again = Affinity::open(path.clone(), 0).await;
    let last = again.get(k, 0).unwrap();
    assert!(last.stood_in);
    assert_eq!(last.at, 0);
    again.forget(k, &c);
    again.flush().await.unwrap();
    assert!(Affinity::open(path, 0).await.get(k, 0).is_none());
}

/// Standing in and what an hour's cache holds belong to one login and model.
#[tokio::test]
async fn another_login_starts_its_own_answer() {
    let tmp = tempfile::tempdir().unwrap();
    let t = Affinity::open(tmp.path().join("sessions"), 0).await;
    let k = session("s").key("", "m");
    let written = Usage {
        cache_write_1h: Some(5),
        ..Default::default()
    };
    let read = Usage {
        cache_read: Some(5),
        ..Default::default()
    };
    t.remember(k, &route("a"), completion(1, &written, true, 0));
    t.remember(k, &route("a"), completion(2, &read, false, 1));
    let same = t.get(k, 1).unwrap();
    assert!(same.stood_in);
    t.remember(k, &route("b"), completion(3, &read, false, 2));
    let other = t.get(k, 2).unwrap();
    assert_eq!(other.key, "b");
    assert!(!other.stood_in);
    let hour = |answer| serde_json::to_value(answer).unwrap()["hour"]["tokens"].clone();
    assert_eq!((hour(same), hour(other)), (json!(5), json!(0)));
}

#[tokio::test]
async fn ruled_scope_survives_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions");
    let table = Affinity::open(path.clone(), 0).await;
    let s = session("thread");
    let key = s.routing_key("caller", "group/team", true);
    table.remember(key, &route("b"), completion(1, &Usage::default(), false, 0));
    table.flush().await.unwrap();
    let restored = Affinity::open(path, 0).await;
    assert_eq!(restored.get(key, 0).unwrap().key, "b");
    assert!(restored.get(s.key("caller", "group/team"), 0).is_none());
}

#[tokio::test]
async fn corrupt_and_inaccessible_state() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions");
    let k = session("s").key("", "m");
    let c = route("a");
    for (i, bytes) in [
        b"{broken".as_slice(),
        br#"{"version":42,"answers":[],"rules":[]}"#,
    ]
    .into_iter()
    .enumerate()
    {
        fs::write(&path, bytes).unwrap();
        let t = Affinity::open(path.clone(), 42).await;
        assert!(t.get(k, 42).is_none());
        t.remember(k, &c, completion(1, &Usage::default(), false, 42));
        t.flush().await.unwrap();
        assert_eq!(
            fs::read(tmp.path().join(format!("sessions.bad-42-{i}"))).unwrap(),
            bytes
        );
        assert!(Affinity::open(path.clone(), 43).await.get(k, 43).is_some());
    }
    let t = Affinity::open(tmp.path().into(), 0).await;
    t.remember(k, &c, completion(1, &Usage::default(), false, 0));
    assert!(t.get(k, 0).is_some());
    assert!(t.flush().await.is_err());
}

#[tokio::test]
async fn eviction_restart_and_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions");
    let t = Affinity::open(path.clone(), 0).await;
    let s = session("s");
    let key = |i: usize| s.key("one", &i.to_string());
    let c = route("a");
    for i in 0..4097 {
        t.remember(key(i), &c, completion(i, &Usage::default(), false, 10));
    }
    assert!(t.get(key(0), 10).is_none());
    assert!(t.get(key(1), 10).is_some());
    t.remember(
        key(4097),
        &c,
        completion(4097, &Usage::default(), false, -10),
    );
    assert!(t.get(key(4097), -10).is_some());
    t.flush().await.unwrap();
    let stored: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(stored["answers"].as_array().unwrap().len(), 4096);
    let t = Affinity::open(path.clone(), 100).await;
    assert!(t.get(key(1), 100).is_none());
    assert_eq!(t.get(key(4096), MONTH + 10).unwrap().turn, 4096);
    assert!(t.get(key(4096), MONTH + 11).is_none());
    assert!(
        Affinity::open(path, MONTH + 11)
            .await
            .get(key(4096), 0)
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_remember_forget_and_flush() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions");
    let t = Affinity::open(path.clone(), 0).await;
    let mut jobs = tokio::task::JoinSet::new();
    for i in 0..8 {
        let t = t.clone();
        let c = route("a");
        jobs.spawn(async move {
            let key = session("same").key(&i.to_string(), "g");
            for n in 1..=100 {
                t.remember(key, &c, completion(n, &Usage::default(), false, n as i64));
                assert_eq!(t.get(key, 101).unwrap().turn, n);
                if n % 3 == 0 {
                    t.forget(key, &c);
                }
                if n == 50 {
                    t.flush().await.unwrap();
                }
            }
            if i % 2 == 0 {
                t.forget(key, &c);
            }
        });
    }
    jobs.join_all().await;
    t.flush().await.unwrap();
    let again = Affinity::open(path, 102).await;
    for i in 0..8 {
        assert_eq!(
            again
                .get(session("same").key(&i.to_string(), "g"), 102)
                .map(|a| a.turn),
            (i % 2 == 1).then_some(100)
        );
    }
}

#[tokio::test]
async fn rules_hold_grow_and_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("sessions");
    let t = Affinity::open(path.clone(), 0).await;
    let k = session("s").rule_key("one", "g");
    let start = Turn {
        number: 1,
        within: false,
    };
    let continuing = |number| Turn {
        number,
        within: true,
    };
    let group: Group = serde_json::from_value(json!({"rules":[
        {"use":"compact","compact":true},
        {"use":"large","tokens":80,"intent":"code"},
        {"use":"small","tokens":1}
    ]}))
    .unwrap();
    let ctx = [("small".into(), 100), ("large".into(), 2000)].into();
    let decide = |t: &Affinity, g: &Group, turn: Turn, tokens, compact| {
        let q = RuleRequest {
            tokens,
            compact,
            thinking: true,
            intent: if turn.within { "other" } else { "code" }.into(),
            ..Default::default()
        };
        t.rule(
            k,
            turn,
            RuleInput {
                now: Timestamp::UNIX_EPOCH,
                group: g,
                query: &q,
                contexts: &ctx,
                pick: "high",
            },
        )
    };
    assert!(decide(&t, &group, continuing(1), 5, false).hit.waits);
    assert_eq!(decide(&t, &group, start, 5, false).hit.targets, ["small"]);
    assert_eq!(
        decide(&t, &group, continuing(1), 90, true).hit.targets,
        ["compact"]
    );
    let held = decide(&t, &group, continuing(1), 90, false);
    assert!(held.hit.held);
    assert_eq!(held.hit.targets, ["small"]);
    assert!(decide(&t, &group, continuing(2), 5, false).hit.waits);
    let mut changed = group.clone();
    changed.rules[2].target = "other".into();
    assert!(decide(&t, &changed, continuing(1), 5, false).hit.waits);
    t.rule_answered(
        k,
        &route("a"),
        &Usage {
            input: Some(95),
            cache_read: Some(90),
            ..Default::default()
        },
        0,
    );
    t.flush().await.unwrap();
    let t = Affinity::open(path, 1).await;
    assert_eq!(
        t.previous_rule(k, 1),
        Some(("code".into(), "high".into(), 95))
    );
    let grown = decide(&t, &group, continuing(1), 5, false);
    assert!(grown.hit.grown);
    assert_eq!(grown.hit.targets, ["large"]);
    assert_eq!(
        decide(&t, &group, continuing(1), 5, false).hit.targets,
        ["large"]
    );
    assert!(t.previous_rule(k, MONTH + 1).is_none());
}

#[test]
fn auto_effort_respects_warmth_and_compaction() {
    let k = session("s").rule_key("", "g");
    let g: Group = serde_json::from_value(json!({"effort":"auto"})).unwrap();
    for (agent, at, size, want) in [
        ("other", 300001, 100, "low"),
        ("codex", 300001, 100, "high"),
        ("codex", 1, 49, "low"),
        ("codex", 3600001, 100, "low"),
    ] {
        let t = Affinity::default();
        let ask = |n, ms, tokens, pick| {
            let q = RuleRequest {
                tokens,
                thinking: true,
                ..Default::default()
            };
            t.rule(
                k,
                Turn {
                    number: n,
                    within: false,
                },
                RuleInput {
                    now: Timestamp::from_millisecond(ms).unwrap(),
                    group: &g,
                    query: &q,
                    contexts: &Default::default(),
                    pick,
                },
            )
        };
        assert_eq!(ask(1, 0, 100, "high").effort, "high");
        let mut c = route("a");
        c.credential = account(agent);
        t.rule_answered(
            k,
            &c,
            &Usage {
                input: Some(100),
                ..Default::default()
            },
            0,
        );
        let d = ask(2, at, size, "low");
        assert_eq!(d.effort, want);
        assert_eq!(d.wanted, if want == "high" { "low" } else { "" });
        assert_eq!(ask(3, at + 1, 100, "max").effort, "max");
    }
}
