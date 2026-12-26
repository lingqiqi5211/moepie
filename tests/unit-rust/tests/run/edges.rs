use super::cases::route;
use super::*;
use moepie_core::{
    access::Edit,
    outage::{Reason, Target},
};

fn setting(p: &mut ProviderSettings, name: &str, value: Value) {
    p.routing.insert(
        name.into(),
        serde_json::value::to_raw_value(&value).unwrap(),
    );
}
fn lane(r: &Rig, provider: &str) -> String {
    let p = r.frame.generation.providers.get(provider).unwrap();
    format!("{}#{}", provider, p.keys[0].id)
}
#[tokio::test]
async fn quota_reset_at_precedes_minutes_and_uses_gateway_clock() {
    use moepie_core::{clock::TimeZone, outage::next_reset};
    for at in ["00:00+08:00", "00:00-04:00", "8:30", "not a clock"] {
        let r = Rig::configured(
            &[(402, "quota exceeded")],
            |p| {
                setting(&mut p[1], "quotaRest", json!(7));
                setting(&mut p[1], "quotaResetAt", json!(at));
            },
            false,
        )
        .await;
        let _clock = frozen();
        let now = r.gateway.services().clock.now();
        assert_eq!(r.post(CHAT, request("b/m")).await.status(), 402);
        let expected =
            next_reset(at, now, &TimeZone::system()).unwrap_or(now + Duration::from_secs(420));
        r.gateway.services().with(|t, _| {
            let rest = t.get(&lane(&r, "b"), now).unwrap();
            assert_eq!(rest.reason, Reason::Quota);
            assert_eq!(rest.until, expected, "{at}");
        });
    }
}

#[tokio::test]
async fn quota_rest_in_minutes_and_negative_rest_cap() {
    let r = Rig::configured(
        &[(402, "quota exceeded")],
        |p| setting(&mut p[1], "quotaRest", json!(7)),
        false,
    )
    .await;
    assert_eq!(r.post(CHAT, request("b/m")).await.status(), 402);
    let now = SystemClock.now();
    r.gateway.services().with(|t, _| {
        let rest = t.get(&lane(&r, "b"), now).unwrap();
        assert_eq!(rest.reason, Reason::Quota);
        assert!((418..=420).contains(&rest.until.duration_since(now).as_secs()));
    });
    let r = Rig::configured(
        &[(500, "internal server error"); 3],
        |p| {
            p[1].options.patience_seconds = -1;
            setting(&mut p[1], "restCap", json!(-1));
        },
        false,
    )
    .await;
    let failed = super::passing::delayed(&r, request("b/m"), &[(1, 1), (2, 2)]).await;
    assert_eq!(failed.status(), 500);
    assert_eq!(r.keys(), ["b1"; 3]);
    assert!(route(&r).tries.iter().all(|t| !t.result.rested));
}
#[tokio::test]
async fn last_lane_is_not_subject_to_first_token_rerouting() {
    let r = Rig::configured(&[(1, "")], |p| p[0].enabled = false, false).await;
    let mut input = request("slow");
    input["stream"] = true.into();
    let response = r.post(CHAT, input).await;
    assert_eq!(response.status(), 200);
    assert!(response.text().await.unwrap().contains("ok"));
    assert_eq!(r.keys(), ["b1"]);
}
#[tokio::test]
async fn overflow_skips_small_windows_but_a_byte_limit_does_not() {
    for (group, bad, status, keys) in [
        ("room", (400, "prompt is too long"), 400, vec!["b1"]),
        ("room", (413, "too large"), 413, vec!["b1"]),
        ("team", (413, "too large"), 200, vec!["a1", "b1"]),
    ] {
        let r = Rig::new(&[bad, OK]).await;
        let mut body = request(group);
        body["messages"][0]["content"] = "q".repeat(12288).into();
        let reply = r.post(CHAT, body).await;
        assert_eq!(reply.status(), status, "{bad:?} {:?}", r.keys());
        assert_eq!(r.keys(), keys);
        assert!(!route(&r).tries[0].result.rested);
        r.idle();
    }
}

#[tokio::test]
async fn slow_starts_are_counted_separately_from_backoff() {
    let r = Rig::new(&[(1, ""), OK, (1, ""), OK]).await;
    for i in 0..2 {
        let mut input = request("slow");
        input["stream"] = true.into();
        input["messages"][0]["content"] = format!("turn {i}").into();
        let body = r.post(CHAT, input).await.text().await.unwrap();
        assert!(body.contains("ok"), "{body}");
        assert_eq!(r.resting(0), i == 1);
    }
    assert_eq!(r.keys(), ["a1", "a2", "a1", "a2"]);
    r.gateway.services().with(|t, _| {
        let k = lane(&r, "a");
        let x = t
            .active(
                Target {
                    key: &k,
                    model: "m",
                    ..Default::default()
                },
                SystemClock.now(),
            )
            .unwrap();
        assert_eq!((x.reason, x.failures), (Reason::Slow, 2));
    });
}

#[tokio::test]
async fn exhausted_overload_is_not_sent_twice() {
    let r = Rig::configured(&[BUSY], |p| p[1].options.patience_seconds = -1, false).await;
    assert_eq!(r.post(CHAT, request("b/m")).await.status(), 503);
    let second = r.post(CHAT, request("b/m")).await;
    assert_eq!(second.status(), 503);
    let wait = second.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse::<u64>()
        .unwrap();
    assert!((28..=30).contains(&wait));
    assert_eq!(r.keys(), ["b1"]);
    assert!(!second.text().await.unwrap().contains("b#"));
}
#[tokio::test]
async fn region_is_retried_once_then_bypasses_the_member() {
    let r = Rig::new(&[REGION, REGION, OK]).await;
    assert_eq!(r.post(CHAT, request("team")).await.status(), 200);
    assert_eq!(r.keys(), ["a1", "a2", "b1"]);
    assert!(!r.resting(0));
    let t = route(&r);
    assert_eq!(
        t.tries.iter().map(|a| a.result.status).collect::<Vec<_>>(),
        [403, 403, 200]
    );
    assert_eq!(t.group, "team");
}
#[tokio::test]
async fn queued_lane_uses_free_mate_and_returns_slot_after_disconnect() {
    let r = Rig::configured(
        &[(0, ""), OK],
        |p| {
            setting(&mut p[0], "maxConcurrency", json!(1));
            setting(&mut p[0], "maxRPM", json!(10));
        },
        false,
    )
    .await;
    let mut input = request("a/m");
    input["stream"] = true.into();
    let mut first = r.post(CHAT, input).await;
    first.chunk().await.unwrap().unwrap();
    let key = lane(&r, "a");
    let admission = r.gateway.admission();
    assert_eq!(admission.lanes()[&key].busy, 1);
    assert_eq!(admission.lanes()[&key].limit, 1);
    assert_eq!(r.post(CHAT, request("a/m")).await.status(), 200);
    assert_eq!(r.keys(), ["a1", "a2"]);
    assert_eq!(admission.rpm_used(&key), 1);
    drop(first);
    tokio::time::timeout(Duration::from_secs(4), async {
        while r.gateway.trace().busy().requests > 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    r.idle();
}
#[tokio::test]
async fn only_a_group_can_skip_a_busy_provider_for_an_idle_one() {
    let r = Rig::configured(
        &[(0, ""), OK, OK],
        |p| {
            p[0].keys.truncate(1);
            setting(&mut p[0], "maxConcurrency", json!(1));
            setting(&mut p[0], "fallback", json!(["b/m"]));
        },
        false,
    )
    .await;
    let mut input = request("a/m");
    input["stream"] = true.into();
    let mut first = r.post(CHAT, input).await;
    first.chunk().await.unwrap().unwrap();
    let key = lane(&r, "a");
    let waiting = || r.gateway.admission().lanes()[&key].waiting;

    // b/m is a fallback for a/m but a regular member of keep.
    let mut direct = std::pin::pin!(r.post(CHAT, request("a/m")));
    tokio::select! {
        reply = &mut direct => panic!("direct call bypassed the queue: {reply:?}"),
        () = patience::until(|| waiting() == 1) => (),
    }
    assert_eq!(r.keys(), ["a1"]);
    let group = tokio::select! {
        reply = r.post(CHAT, request("keep")) => reply,
        () = patience::until(|| waiting() == 2) => panic!("group queued despite idle b/m"),
    };
    assert_eq!(group.status(), 200);
    assert_eq!(group.headers()["x-magpie-provider"], "b");
    assert_eq!(r.keys(), ["a1", "b1"]);
    assert_eq!(waiting(), 1);

    drop(first);
    let reply = direct.await;
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["x-magpie-provider"], "a");
    assert_eq!(r.keys(), ["a1", "b1", "a1"]);
}

#[tokio::test]
async fn cancelled_and_stale_probes_do_not_clear_a_newer_rest() {
    use moepie_core::outage::{Reply, classify};
    let r = Rig::new(&[]).await;
    let key = lane(&r, "b");
    let now = SystemClock.now();
    let target = Target {
        key: &key,
        model: "m",
        list_probe: true,
        ..Default::default()
    };
    let later = now + Duration::from_secs(60);
    let until = r.gateway.services().with(|t, _| {
        let mut at = now - Duration::from_secs(60);
        for _ in 0..2 {
            let reply = Reply {
                status: 503,
                headers: &Default::default(),
                body: b"down",
                now: at,
            };
            let rest = classify(target, reply, &Default::default(), t)
                .unwrap()
                .rest
                .unwrap();
            let end = rest.until;
            t.record(rest, at);
            at = end;
        }
        assert!(t.claim_probes(later, 0).is_empty());
        assert_eq!(t.claim_probes(later, 1), [(key.clone(), at)]);
        t.cancel_probe(key.clone(), at);
        assert_eq!(t.claim_probes(later, 1), [(key.clone(), at)]);
        at
    });
    r.gateway
        .probed(&key, until + Duration::from_secs(1), true, later);
    assert!(
        r.gateway
            .services()
            .with(|t, _| t.get(&key, later).is_some())
    );
    r.gateway.probed(&key, until, true, later);
    assert!(
        r.gateway
            .services()
            .with(|t, _| t.get(&key, later).is_none())
    );
}
#[tokio::test]
async fn settlement_of_live_provider_lease_blocks_a_second_call_and_releases_on_drop() {
    let r = Rig::configured(
        &[(0, ""), OK],
        |p| {
            p[1].enabled = false;
            p[0].keys.truncate(1);
            p[0].billing.insert(
                "budgets".into(),
                serde_json::value::to_raw_value(&json!([{"period":"day","usd":0.0001}])).unwrap(),
            );
        },
        true,
    )
    .await;
    let mut first = request("a/m");
    first["stream"] = true.into();
    let mut stream = r.post(CHAT, first).await;
    assert!(String::from_utf8_lossy(&stream.chunk().await.unwrap().unwrap()).contains("hello"));
    let next = r.post(CHAT, request("a/m")).await;
    assert_eq!(next.status(), 429, "{:?}", r.keys());
    assert!(next.headers().contains_key("retry-after"));
    let rejected = route(&r);
    assert_eq!(
        rejected.result.fail,
        Some(moepie_gateway::trace::Failure::NoRoute)
    );
    assert!(rejected.tries.is_empty());
    assert_eq!(r.keys(), ["a1"]);
    let db = rusqlite::Connection::open(r.home.path("usage.sqlite3")).unwrap();
    assert_eq!(super::ledger::holds(&db), 1);
    drop(stream);
    // Both the dropped stream and the independent 429 must be committed
    // before making a new reservation against this provider.
    drop(db);
    super::ledger::settled(&r, 2).await;
    let next = r.post(CHAT, request("a/m")).await;
    assert_eq!(next.status(), 200, "{}", next.text().await.unwrap());
    assert_eq!(r.keys(), ["a1", "a1"]);
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn settlement_of_paid_refusal_keeps_key_budget_and_closes_both_tickets() {
    let paid = (
        400,
        r#"{"error":{"code":"content_filter","message":"filtered"},"usage":{"prompt_tokens":11,"completion_tokens":3}}"#,
    );
    let mut r = Rig::configured(&[paid, OK], |_| {}, true).await;
    let who = r.restricted([credentials::tokens(20)]).await;
    let first = r.post(CHAT, request("team")).await;
    assert_eq!(first.status(), 200);
    assert_eq!(
        first.json::<Value>().await.unwrap()["usage"]["prompt_tokens"],
        8
    );
    let denied = r.post(CHAT, request("team")).await;
    assert_eq!(denied.status(), 429, "{}", denied.text().await.unwrap());
    assert!(denied.headers().contains_key("retry-after"));
    assert_eq!(denied.headers()["x-should-retry"], "false");
    assert!(denied.headers().contains_key("x-magpie-limit-reset"));
    let msg = denied.text().await.unwrap();
    assert!(msg.contains("gateway key limit reached"), "{msg}");
    assert!(!msg.contains(&who.key_id) && !msg.contains("a#"));
    assert_eq!(r.keys(), ["a1", "a2"]);
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let totals = db.totals(&Default::default()).unwrap();
    assert_eq!((totals.input, totals.output), (19, 5));
    let last = db.request(2).unwrap().unwrap().record;
    assert_eq!(
        last.attempts.iter().map(|a| a.status).collect::<Vec<_>>(),
        [Some(400), Some(200)]
    );
    assert_eq!(last.attempts[0].provider_id, "a");
    assert_eq!(last.attempts[1].model, "m");
    assert_eq!(
        (&*last.requested, &*last.model, &*last.upstream),
        ("team", "m", "m")
    );
    assert_eq!(last.caller_key_id, who.key_id);
    db.close().unwrap();
}

#[tokio::test]
async fn stream_timing_reaches_the_trace_and_the_final_accounting_row() {
    let stream = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
        "data: {\"choices\":[{\"finish_reason\":\"stop\",\"delta\":{}}],\"usage\":{\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n",
    );
    let r = Rig::configured(&[(200, stream)], |_| {}, true).await;
    let mut body = request("team");
    body["stream"] = true.into();
    let reply = r.post(CHAT, body).await.text().await.unwrap();
    assert!(reply.contains("[DONE]"), "{reply}");
    r.idle();
    let t = route(&r);
    r.gateway.services().shutdown().await.unwrap();
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    let row = ledger.request(1).unwrap().unwrap().record;
    assert_eq!(row.output, 5);
    assert!(row.ttft_ms > 0 && row.first_text_ms == row.ttft_ms);
    assert_eq!(t.result.ttft, row.ttft_ms as u64);
    ledger.close().unwrap();
}

#[tokio::test]
async fn repeated_tool_results_stop_before_routing() {
    let r = Rig::new(&[]).await;
    for stream in [true, false] {
        let mut body = request("team");
        body["stream"] = stream.into();
        for i in 0..8 {
            let id = format!("c{i}");
            body["messages"].as_array_mut().unwrap().extend([
                json!({"role":"assistant","tool_calls":[{"id":id,"type":"function","function":{"name":"read","arguments":"{}"}}]}),
                json!({"role":"tool","tool_call_id":id,"content":"same output"})]);
        }
        let text = r.post(CHAT, body).await.text().await.unwrap();
        assert!(text.contains("8 times in a row"), "{text}");
        assert_eq!(text.contains("data: [DONE]"), stream);
        assert!(r.keys().is_empty());
        assert_eq!(
            route(&r).result.fail,
            Some(moepie_gateway::trace::Failure::Looped)
        );
    }
}

#[tokio::test]
async fn same_server_error_only_undoes_rest_after_a_recent_success() {
    let fail = (500, "upstream processing failed");
    for warm in [true, false] {
        let mut steps = vec![fail, fail, OK];
        if warm {
            steps.insert(0, OK);
        }
        let r = Rig::new(&steps).await;
        if warm {
            assert_eq!(r.post(CHAT, request("a/m")).await.status(), 200);
        }
        assert_eq!(r.post(CHAT, request("team")).await.status(), 200);
        assert_eq!(r.resting(0), !warm);
        assert_eq!(r.resting(1), !warm);
    }
}

#[tokio::test]
async fn naming_header_and_key_scope_do_not_leak_members_or_cooldowns() {
    let mut r = Rig::new(&[OK, OK, OK, (503, "hidden provider a/m refused a1")]).await;
    for (style, expected) in [("member", "a/m"), (" vendor ", "m")] {
        let v = r
            .client
            .post(format!("{}{CHAT}", r.url))
            .header("x-magpie-response-model", style)
            .json(&request("team"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(v["model"], expected);
    }
    r.restricted([Edit::Models(vec!["group/team".into()])])
        .await;
    let scoped = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .header("x-magpie-response-model", "member")
        .json(&request("team"))
        .send()
        .await
        .unwrap();
    assert!(!scoped.headers().contains_key("x-magpie-provider"));
    assert!(!scoped.headers().contains_key("x-magpie-model"));
    let scoped = scoped.json::<Value>().await.unwrap();
    assert_eq!(scoped["model"], "team", "{scoped}");
    let denied = r.post(CHAT, request("a/m")).await;
    assert_eq!(denied.status(), 403);
    let msg = denied.text().await.unwrap();
    assert!(!msg.contains("a/m") && !msg.contains("b/m") && !msg.contains("a#"));
    let problem = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .header("x-magpie-account", lane(&r, "b"))
        .json(&request("team"))
        .send()
        .await
        .unwrap();
    assert_eq!(problem.status(), 503);
    let msg = problem.text().await.unwrap();
    assert!(
        !msg.contains("a/m") && !msg.contains("a1") && !msg.contains("hidden provider"),
        "{msg}"
    );
    assert_eq!(&r.keys()[3..], ["b1"]);
    r.idle();
}

#[tokio::test]
async fn native_chat_releases_a_large_prefix_and_accounts_for_late_usage() {
    let r = Rig::configured(&[(2, ""), (4, "")], |_| {}, true).await;
    let answer = r
        .post(CHAT, request("b/m"))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        answer["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .len(),
        7 << 20
    );
    assert_eq!(answer["model"], "b/m");
    let mut body = request("b/m");
    body["tools"] = json!([{"type":"function","function":{"name":"run"}}]);
    tokio::time::timeout(Duration::from_secs(4), async {
        let mut stream = r.post(CHAT, body).await;
        let mut prefix = Vec::new();
        while prefix.len() < 70_000 {
            prefix.extend_from_slice(&stream.chunk().await.unwrap().unwrap());
        }
        assert!(prefix.starts_with(br#"{"choices":[{"message":{"content":"xxx"#));
        drop(stream);
        while r.gateway.trace().busy().requests != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(r.keys(), ["b1", "b1"]);
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let first = db.request(1).unwrap().unwrap().record;
    assert_eq!((first.status, first.input, first.output), (200, 8, 2));
    assert_eq!(db.request(2).unwrap().unwrap().record.status, 499);
    db.close().unwrap();
}

// Replay baseline/policy.rs through a provider snapshot. The explicit CLI
// fixture format does not accept provider fallback settings.
#[tokio::test]
async fn provider_fallback_matches_the_ten_reference_statuses() {
    for step in [
        (400, "messages: field required"),
        (401, "invalid api key"),
        (402, "Insufficient Balance"),
        (403, "您的套餐额度已用完"),
        (404, "Model not found"),
        (429, "slow down"),
        (500, "Internal server error"),
        (502, "bad gateway"),
        (503, "overloaded"),
        (529, "overloaded"),
    ] {
        let r = Rig::configured(
            &[step, OK, OK],
            |p| {
                p[0].keys.truncate(1);
                setting(&mut p[0], "fallback", json!(["b/n"]));
            },
            false,
        )
        .await;
        let reply = r.post(CHAT, request("a/m")).await;
        if step.0 == 400 {
            assert_eq!(reply.status(), 400);
            assert!(reply.text().await.unwrap().contains(step.1));
            assert_eq!(r.keys(), ["a1"]);
        } else {
            assert_eq!(reply.status(), 200, "{step:?} {:?}", r.keys());
            assert_eq!(reply.json::<Value>().await.unwrap()["model"], "a/m");
            assert_eq!(r.keys(), ["a1", "b1"], "{step:?}");
            let seen = r.seen.lock().unwrap();
            assert_eq!(seen[0].1["model"], "m");
            assert_eq!(seen[1].1["model"], "n");
        }
        if step.0 == 429 {
            let next = r.post(CHAT, request("a/m")).await;
            assert_eq!(next.json::<Value>().await.unwrap()["model"], "a/m");
            assert_eq!(r.keys(), ["a1", "b1", "b1"]);
        }
        r.idle();
    }
}

#[tokio::test]
async fn native_chat_preserves_an_oversized_rejection_before_quota() {
    let r = Rig::new(&[(3, ""), QUOTA]).await;
    let reply = r.post(CHAT, request("a/m")).await;
    assert_eq!(reply.status(), 502);
    let body = reply.json::<Value>().await.unwrap();
    assert_eq!(
        body["error"]["message"],
        "a: provider response exceeds the size limit"
    );
    assert_eq!(r.keys(), ["a1", "a2"]);
    r.idle();
}

async fn sole_listed(step: Step, stream: bool) -> (Rig, reqwest::Response) {
    let r = Rig::configured(
        &[step],
        |p| {
            p[0].name = "logins".into();
            p[0].options.first_token_seconds = 1;
        },
        false,
    )
    .await;
    let mut body = request("a/m");
    body["stream"] = stream.into();
    let reply = r.post(CHAT, body).await;
    assert_eq!(r.keys(), ["a1"]);
    (r, reply)
}

#[tokio::test]
async fn sole_listed_has_no_first_token_deadline() {
    let (_r, response) = sole_listed((1, ""), true).await;
    assert_eq!(response.status(), 200);
    assert!(response.text().await.unwrap().contains("ok"));
}

#[tokio::test]
async fn sole_listed_delivers_native_safety_stop() {
    let stop = (
        200,
        r#"{"choices":[{"index":0,"message":{"role":"assistant","content":""},"finish_reason":"content_filter"}],"usage":{"prompt_tokens":5}}"#,
    );
    let (_r, response) = sole_listed(stop, false).await;
    let v = response.json::<Value>().await.unwrap();
    assert_eq!(v["choices"][0]["finish_reason"], "content_filter", "{v}");
    assert_eq!(v["usage"]["prompt_tokens"], 5);
}

#[tokio::test]
async fn sole_listed_releases_thought_and_json_prefix_before_eof() {
    for (step, streaming, prefix) in [((6, ""), true, "thinking now"), ((4, ""), false, "choices")]
    {
        let _clock = frozen();
        let start = tokio::time::Instant::now();
        let (_r, mut response) = sole_listed(step, streaming).await;
        let first = response.chunk().await.unwrap().unwrap();
        assert!(String::from_utf8_lossy(&first).contains(prefix), "{prefix}");
        assert_eq!(start.elapsed(), Duration::ZERO);
    }
}

#[tokio::test]
async fn native_chat_only_keeps_a_safety_stop_without_an_alternative() {
    let stop = (
        200,
        r#"{"choices":[{"index":0,"message":{"role":"assistant","content":""},"finish_reason":"content_filter"}],"usage":{"prompt_tokens":5,"completion_tokens":1}}"#,
    );
    let r = Rig::new(&[stop, OK, stop]).await;
    let answer = r
        .post(CHAT, request("a/m"))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(answer["choices"][0]["finish_reason"], "stop", "{answer}");
    let filtered = r
        .post(CHAT, request("b/m"))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        filtered["choices"][0]["finish_reason"], "content_filter",
        "{filtered}"
    );
    assert_eq!(filtered["usage"]["prompt_tokens"], 5);
    assert_eq!(r.keys(), ["a1", "a2", "b1"]);
    assert!(!r.resting(0));
    r.idle();
}

#[tokio::test]
async fn restart_preserves_served_and_rest_without_replaying_a_request() {
    let credit = (402, "out of credit");
    let r = Rig::configured(&[OK, credit, credit], |_| {}, true).await;
    assert_eq!(r.post(CHAT, request("b/m")).await.status(), 200);
    assert_eq!(r.post(CHAT, request("a/m")).await.status(), 402);
    r.gateway.services().shutdown().await.unwrap();
    let s = Services::open(r.home.home(), r.frame.clone(), Arc::new(SystemClock))
        .await
        .unwrap();
    let now = SystemClock.now();
    s.with(|t, served| {
        assert!(served.latest("b", now).is_some());
        let key = lane(&r, "a");
        let rest = t
            .active(
                Target {
                    key: &key,
                    model: "m",
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        assert_eq!(rest.status, 402);
        assert_eq!(rest.reason, Reason::Credit);
    });
    s.shutdown().await.unwrap();
}
