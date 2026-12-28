use super::*;

#[tokio::test]
async fn first_event_error_is_not_a_success() {
    let miss = (
        200,
        "data: {\"error\":{\"code\":\"model_not_found\",\"message\":\"model not found\"}}\n\n",
    );
    let mut body = request("a/m");
    body["stream"] = true.into();
    let r = Rig::configured(&[miss, OK], |p| p[0].name = "logins".into(), false).await;
    let reply = r.post(CHAT, body.clone()).await.text().await.unwrap();
    assert!(reply.contains("ok"), "{reply}");
    assert_eq!(r.keys(), ["a1", "a2"], "{reply}");
    let busy = (
        200,
        "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
    );
    let r = Rig::configured(&[busy], |p| p[1].options.patience_seconds = -1, false).await;
    body["model"] = "b/m".into();
    let reply = r.post(CHAT, body).await;
    assert_eq!(reply.status(), 529);
    assert!(reply.headers().contains_key("retry-after"));
    let b = r.frame.generation.providers.get("b").unwrap();
    r.gateway.services().with(|t, _| {
        let target = moepie_core::outage::Target {
            key: &format!("b#{}", b.keys[0].id),
            model: "m",
            ..Default::default()
        };
        let rest = t.active(target, r.gateway.services().clock.now()).unwrap();
        assert_eq!(rest.reason, moepie_core::outage::Reason::Overloaded);
    });
}
#[tokio::test]
async fn first_event_error_across_client_protocols() {
    let error = (
        200,
        "data: {\"error\":{\"message\":\"quota exceeded b1 Bearer private\"}}\n\n",
    );
    for (path, body) in [
        (
            "/v1/messages",
            json!({"model":"b/m","stream":true,"max_tokens":25,"messages":[{"role":"user","content":"hi"}]}),
        ),
        (
            "/v1/responses",
            json!({"model":"b/m","stream":true,"input":"hi"}),
        ),
        (
            "/v1beta/models/b/m:streamGenerateContent?alt=sse",
            json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
        ),
    ] {
        let r = Rig::new(&[error]).await;
        let reply = r.post(path, body).await;
        let status = reply.status();
        let v = reply.json::<Value>().await.unwrap();
        assert_eq!(status, 429, "{path} {v}");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("quota exceeded"),
            "{v}"
        );
        assert!(
            !v.to_string().contains("private") && !v.to_string().contains("b1"),
            "{v}"
        );
        if path.contains("messages") {
            assert_eq!(v["type"], "error");
        }
        if path.contains("models") {
            assert_eq!(v["error"]["code"], 429);
        }
        assert_eq!(r.keys(), ["b1"]);
    }
}

#[tokio::test]
async fn first_event_error_filters_nested_details_without_losing_the_reason() {
    let rejected = (
        200,
        "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"context_length_exceeded\",\"param\":\"input\",\"message\":\"context_length_exceeded b1\",\"debug\":\"private\"}}}\n\n",
    );
    let r = Rig::configured(&[rejected], |_| {}, false).await;
    let reply = r.post(CHAT, request("b/m")).await;
    assert_eq!(reply.status(), 400);
    let v = reply.json::<Value>().await.unwrap();
    assert_eq!(v["error"]["param"], "input", "{v}");
    assert_eq!(v["error"]["code"], "context_length_exceeded");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("context_length_exceeded")
    );
    assert!(!v.to_string().contains("private") && !v.to_string().contains("b1"));
}

#[tokio::test]
async fn first_event_error_and_gemini_feedback_take_different_paths() {
    let blocked = (
        200,
        "data: {\"promptFeedback\":{\"blockReason\":\"SAFETY\"}}\n\n",
    );
    let quota = (
        200,
        "data: {\"error\":{\"message\":\"quota exceeded\"}}\n\n",
    );
    for (step, code, message) in [
        (blocked, 200, "an empty reply"),
        (quota, 429, "quota exceeded"),
    ] {
        let r = Rig::configured(
            &[step],
            |p| p[1].endpoints.gemini = p[1].endpoints.chat.take(),
            false,
        )
        .await;
        let mut body = request("b/m");
        body["stream"] = true.into();
        let reply = r.post(CHAT, body).await;
        let status = reply.status();
        let text = reply.text().await.unwrap();
        assert_eq!(status, code, "{text}");
        assert!(text.contains(message), "{text}");
    }
}

#[tokio::test]
async fn first_event_error_empty_completion_keeps_the_stream_envelope() {
    let empty = (
        200,
        "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":0,\"output_tokens\":0}}}\n\n",
    );
    let r = Rig::configured(
        &[empty],
        |p| p[1].endpoints.responses = p[1].endpoints.chat.take(),
        false,
    )
    .await;
    let mut body = request("b/m");
    body["stream"] = true.into();
    let reply = r.post(CHAT, body).await;
    let status = reply.status();
    let text = reply.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    assert!(
        text.contains("an empty reply") && !text.contains("[DONE]"),
        "{text}"
    );
}

#[tokio::test]
async fn first_event_error_is_billed_as_failed_even_when_delivered_in_band() {
    let error = (
        200,
        "data: {\"error\":{\"message\":\"rejected b1 Bearer private\"}}\n\n",
    );
    let r = Rig::configured(&[error; 3], |p| p[1].options.patience_seconds = -1, true).await;
    let mut body = request("b/m");
    body["stream"] = true.into();
    let text = super::passing::wait_for(
        &r,
        async {
            let reply = r.post(CHAT, body).await;
            assert_eq!(reply.status(), 200);
            assert_eq!(reply.headers()["content-type"], "text/event-stream");
            reply.text().await.unwrap()
        },
        &[(1, 1), (2, 2)],
    )
    .await;
    assert_eq!(r.keys(), ["b1"; 3]);
    assert!(
        text.contains("rejected [redacted] Bearer [redacted]"),
        "{text}"
    );
    assert!(!text.contains("private") && !text.contains("[DONE]"));
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    assert_eq!(db.request(1).unwrap().unwrap().record.status, 502);
}

async fn scoped(r: &mut Rig, group: &str) {
    use moepie_core::access::Edit;
    r.restricted([Edit::Models(vec![format!("group/{group}")])])
        .await;
}
#[tokio::test]
async fn scoped_classifier_is_charged_to_the_caller() {
    let choice = (
        200,
        r#"{"id":"choice","model":"n","choices":[{"index":0,"message":{"role":"assistant","content":"1"},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":1}}"#,
    );
    let mut r = Rig::configured(&[choice, OK], |_| {}, true).await;
    scoped(&mut r, "class").await;
    let reply = r.post(CHAT, request("class")).await;
    assert_eq!(r.keys(), ["a1", "b1"], "{}", reply.text().await.unwrap());
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let a = db.request(1).unwrap().unwrap().record;
    let b = db.request(2).unwrap().unwrap().record;
    assert!(!a.caller_key_id.is_empty());
    assert_eq!(a.caller_key_id, b.caller_key_id);
    assert_eq!((a.input, b.input), (7, 8));
    db.close().unwrap();
}

#[tokio::test]
async fn scoped_classifier_respects_accounts_and_a_single_reservation() {
    use moepie_core::access::Edit;
    for account in [false, true] {
        let mut r = Rig::configured(&[OK], |p| p[0].name = "logins".into(), true).await;
        if account {
            r.restricted([
                Edit::Models(vec!["group/class".into()]),
                Edit::Accounts(credentials::only("a", "forbidden")),
            ])
            .await;
        } else {
            r.classifier_without_fallback().await;
        }
        let reply = r.post(CHAT, request("class")).await;
        assert_eq!(reply.status(), 200, "{}", reply.text().await.unwrap());
        reply.bytes().await.unwrap();
        assert_eq!(r.keys(), [if account { "b1" } else { "a1" }]);
        assert_eq!(r.seen.lock().unwrap()[0].1["model"], "m");
        r.gateway.services().shutdown().await.unwrap();
        let db = SqliteLedger::open(r.home.home()).unwrap();
        assert_eq!(db.totals(&Default::default()).unwrap().input, 8);
        if !account {
            let mut calls = [1, 2].map(|id| db.request(id).unwrap().unwrap().record);
            calls.sort_by_key(|row| row.status);
            assert_eq!((calls[0].status, calls[0].input), (200, 8));
            assert!(calls[1].rejected);
            assert_eq!(
                (calls[1].status, calls[1].err_type.as_str(), calls[1].input),
                (429, "gateway_key_limit", 0)
            );
            assert!(db.request(3).unwrap().is_none());
        }
        db.close().unwrap();
    }
}
#[tokio::test]
async fn caller_session_and_subagent_are_separate() {
    use moepie_gateway::trace::{Origin, Reader};
    let r = Rig::configured(&[OK], |_| {}, true).await;
    let reply = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .header("user-agent", "api/1.0")
        .header("x-magpie-session", "header-session")
        .header("x-claude-code-agent-id", "worker")
        .json(&request("team"))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let a = db.request(1).unwrap().unwrap().record;
    assert_eq!(
        (&*a.session, &*a.agent, &*a.subagent),
        ("header-session", "api", "worker")
    );
    db.close().unwrap();
    let latest = r
        .gateway
        .trace()
        .latest(
            Reader {
                origin: Origin::Local,
                who: None,
            },
            "header-session",
            0,
            Duration::ZERO,
        )
        .await
        .unwrap();
    assert_eq!(latest.route.unwrap().asked, "team");
}

fn long_request() -> Value {
    let mut body = request("room");
    body["messages"][0]["content"] = "x".repeat(12288).into();
    body
}

#[tokio::test]
async fn resort_waits_for_wide_lanes_first() {
    let down = (503, "upstream down");
    let r = Rig::configured(
        &[down, down, OK],
        |p| {
            p[1].add_key("b2", None).unwrap();
        },
        false,
    )
    .await;
    let _clock = frozen();
    let post = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .json(&long_request());
    let task = tokio::spawn(async move { post.send().await.unwrap() });
    super::patience::waiting(&r, 2).await;
    tokio::time::advance(Duration::from_millis(2002)).await;
    let reply = task.await.unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(r.keys(), ["b1", "b2", "b1"]);
}

#[tokio::test]
async fn resort_rechecks_cooldowns_after_planning() {
    let r = Rig::new(&[(7, ""), OK]).await;
    let _clock = frozen();
    let post = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .json(&long_request());
    let task = tokio::spawn(async move { post.send().await.unwrap() });
    super::patience::until(|| !r.keys().is_empty()).await;
    // An ordinary 503 rest is not skipped by the normal retry queue.
    // Install it after the plan so only a live check at fallback can see it.
    let now = r.gateway.services().clock.now();
    r.gateway.services().with(|table, _| {
        use moepie_core::outage::{Reply, Target, classify};
        for k in &r.frame.generation.providers.get("a").unwrap().keys {
            let key = format!("a#{}", k.id);
            let mut rest = classify(
                Target {
                    key: &key,
                    model: "n",
                    ..Default::default()
                },
                Reply {
                    status: 503,
                    headers: &Default::default(),
                    body: b"down",
                    now,
                },
                &Default::default(),
                table,
            )
            .unwrap()
            .rest
            .unwrap();
            rest.until = now + Duration::from_secs(60);
            table.record(rest, now);
        }
    });
    tokio::time::advance(Duration::from_millis(1002)).await;
    let reply = task.await.unwrap();
    assert_eq!(r.keys(), ["b1"]);
    assert_eq!(reply.status(), 429);
}

#[tokio::test]
async fn resort_accepts_overload_and_empty_gateway_failures() {
    for first in [
        BUSY,
        (529, "overloaded"),
        (502, "empty gateway failure"),
        (504, "empty gateway failure"),
    ] {
        let mut body = long_request();
        body["model"] = "no-wait".into();
        let short = first.1 == "empty gateway failure";
        let mut steps = vec![first; if short { 3 } else { 1 }];
        steps.push(OK);
        let r = Rig::new(&steps).await;
        let reply = if short {
            super::passing::delayed(&r, body, &[(1, 1), (2, 2)]).await
        } else {
            r.post(CHAT, body).await
        };
        assert_eq!(
            r.keys(),
            if short {
                vec!["b1", "b1", "b1", "a1"]
            } else {
                vec!["b1", "a1"]
            },
            "{first:?}"
        );
        assert_eq!(reply.status(), 200);
    }
}

#[tokio::test]
async fn last_resort_requires_an_outage_and_keeps_its_cause() {
    for (first, next, status, keys) in [
        (PROMPT, OK, 400, vec!["b1"]),
        ((401, "bad key"), OK, 401, vec!["b1"]),
        (QUOTA, (401, "bad key"), 429, vec!["b1", "a1", "a2"]),
        (QUOTA, (400, "prompt is too long"), 400, vec!["b1", "a1"]),
        (
            (503, "upstream down"),
            (400, "prompt is too long"),
            400,
            vec!["b1", "b1", "b1", "a1"],
        ),
        (
            (503, "upstream down"),
            OK,
            200,
            vec!["b1", "b1", "b1", "a1"],
        ),
    ] {
        let mut steps = vec![first; if first.0 == 503 { 3 } else { 1 }];
        steps.extend([next, next]);
        let r = Rig::configured(&steps, |p| p[0].options.patience_seconds = -1, false).await;
        let mut body = request("room");
        body["messages"][0]["content"] = "x".repeat(8192).into();
        let reply = if first.0 == 503 {
            body["model"] = "no-wait".into();
            super::passing::delayed(&r, body, &[(1, 1), (2, 2)]).await
        } else {
            r.post(CHAT, body).await
        };
        assert_eq!(r.keys(), keys, "{first:?}");
        assert_eq!(reply.status(), status, "{}", reply.text().await.unwrap());
        if status == 429 {
            assert!(reply.text().await.unwrap().contains("quota exceeded"));
        }
    }
}

#[tokio::test]
async fn compact_rule_leaves_the_owner_alone() {
    let r = Rig::new(&[OK; 5]).await;
    for (mark, text) in [
        ("off", "hi"),
        ("1", "hi"),
        ("no", "You are performing a CONTEXT CHECKPOINT COMPACTION."),
        (
            "0",
            "Your task is to create a detailed summary of the conversation so far",
        ),
        ("false", "hi"),
    ] {
        let mut body = request("summary");
        body["messages"][0]["content"] = text.into();
        let reply = r
            .client
            .post(format!("{}{CHAT}", r.url))
            .header("x-claude-code-session-id", "lead")
            .header("x-deepseek-harness-compact", mark)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 200);
    }
    assert_eq!(r.keys(), ["a1", "b1", "b1", "b1", "a1"]);
    r.idle();
}

#[tokio::test]
async fn strict_owner_is_filtered_before_affinity() {
    let r = Rig::configured(&[OK; 3], |p| p[0].name = "cap-after-first".into(), false).await;
    for excluded in [false, true, false] {
        let mut body = request("strict");
        if excluded {
            body["fixture_evidence"] = "checkpoint".into();
        }
        let v = r
            .client
            .post(format!("{}{CHAT}", r.url))
            .header("x-claude-code-session-id", "lead")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(v.status(), 200, "{}", v.text().await.unwrap());
    }
    assert_eq!(r.keys(), ["a1", "b1", "b1"]);
    r.idle();
}

fn reject_lane(p: &mut ProviderSettings) {
    p.routing.insert(
        "queueLimit".into(),
        serde_json::value::to_raw_value(&-1).unwrap(),
    );
}
#[tokio::test]
async fn no_handoff_without_another_send() {
    let paid = (
        400,
        r#"{"error":{"code":"content_filter","message":"filtered"},"usage":{"prompt_tokens":11,"completion_tokens":3}}"#,
    );
    let r = Rig::configured(
        &[paid],
        |p| {
            p[0].keys.truncate(1);
            reject_lane(&mut p[1]);
        },
        true,
    )
    .await;
    assert_eq!(r.post(CHAT, request("keep")).await.status(), 400);
    assert_eq!(r.keys(), ["a1"]);
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let rows = db
        .requests(&Default::default(), &Default::default())
        .unwrap()
        .items;
    assert_eq!(rows.len(), 1);
    let a = &rows[0].record;
    assert_eq!(
        (a.input, a.output, a.tries, a.status, a.handed_on),
        (11, 3, 1, 400, false)
    );
    db.close().unwrap();
}

async fn next_lane(bad: Step, key: &str) {
    let r = Rig::new(&[bad, OK]).await;
    let reply = r.post(CHAT, request("team")).await;
    assert_eq!(r.keys(), ["a1", key], "{}", reply.text().await.unwrap());
    assert_eq!(reply.status(), 200);
    assert!(!r.resting(0));
    r.idle();
}
#[tokio::test]
async fn zdr_drops_mates() {
    next_lane(
        (
            400,
            r#"{"error":{"code":"cmd_zdr_no_providers","message":"no routes"}}"#,
        ),
        "b1",
    )
    .await;
}
#[tokio::test]
async fn custom_tool_shape_changes_lane() {
    next_lane((422, "Unsupported custom tool: 'exec'"), "a2").await;
}
#[tokio::test]
async fn upstream_cannot_request_plugin_shape_fallback() {
    for status in [400, 422] {
        for marker in ["shape marker", "plugin marker"] {
            let r = Rig::new(&[(status, marker), OK]).await;
            let reply = r.post(CHAT, request("team")).await;
            assert_eq!(reply.status().as_u16(), status, "{marker}");
            assert!(reply.text().await.unwrap().contains(marker));
            assert_eq!(r.keys(), ["a1"]);
            assert!(!r.resting(0));
            r.idle();
        }
    }
}
#[tokio::test]
async fn empty_reply_demotes_mates() {
    next_lane(
        (
            200,
            r#"{"choices":[{"message":{"role":"assistant","content":""},"finish_reason":"stop"}]}"#,
        ),
        "b1",
    )
    .await;
}

#[tokio::test]
async fn late_overload_rests_only_the_failed_lane() {
    let late = (
        200,
        "data: {\"choices\":[{\"delta\":{\"content\":\"start\"}}]}\n\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
    );
    let r = Rig::new(&[late, OK]).await;
    let mut body = request("team");
    body["stream"] = true.into();
    let wire = r.post(CHAT, body).await.text().await.unwrap();
    assert!(wire.contains("start") && wire.contains("error"), "{wire}");
    assert!(r.resting(0));
    assert!(!r.resting(1));
    assert_eq!(r.post(CHAT, request("team")).await.status(), 200);
    assert_eq!(r.keys(), ["a1", "a2"]);
    r.idle();
}

#[tokio::test]
async fn upstream_beats_local_rejection() {
    let r = Rig::configured(&[QUOTA], |p| reject_lane(&mut p[0]), false).await;
    let reply = r.post(CHAT, request("keep")).await;
    assert_eq!(r.keys(), ["b1"]);
    assert_eq!(reply.status(), 429);
    assert!(reply.text().await.unwrap().contains("quota exceeded"));
}
#[tokio::test]
async fn preparation_cannot_replace_upstream_error() {
    let r = Rig::configured(
        &[(401, "bad key")],
        |p| {
            p[0].keys.truncate(1);
            p[0].endpoints.responses = p[0].endpoints.chat.clone();
        },
        false,
    )
    .await;
    let reply = r
        .post(
            "/v1/responses",
            json!({"model":"keep","input":"hello","previous_response_id":"resp_missing"}),
        )
        .await;
    assert_eq!(r.keys(), ["a1"]);
    assert_eq!(reply.status(), 401, "{}", reply.text().await.unwrap());
}
#[tokio::test]
async fn rate_is_not_quota() {
    let r = Rig::new(&[(401, "bad key"), (429, "rate limit per minute")]).await;
    let reply = r.post(CHAT, request("a/m")).await;
    assert_eq!(reply.status(), 429);
    assert!(reply.text().await.unwrap().contains("rate limit"));
}
pub(super) fn seed_rests(r: &Rig, held: bool) {
    use moepie_core::outage::{Reason, Reply, Target, classify};
    let now = r.gateway.services().clock.now();
    for (i, k) in r
        .frame
        .generation
        .providers
        .get("a")
        .unwrap()
        .keys
        .iter()
        .enumerate()
    {
        let key = format!("a#{}", k.id);
        r.gateway.services().with(|t, _| {
            let target = Target {
                key: &key,
                model: "m",
                ..Default::default()
            };
            let mut rest = classify(
                target,
                Reply {
                    status: 429,
                    headers: &Default::default(),
                    body: b"quota exceeded",
                    now,
                },
                &Default::default(),
                t,
            )
            .unwrap()
            .rest
            .unwrap();
            rest.first = false;
            rest.until = now + Duration::from_secs([900, 300, 600][i]);
            rest.ask_at = (i == 0).then_some(now + Duration::from_secs(60));
            if held {
                rest.reason = Reason::Restricted;
                rest.status = 403;
                rest.message = "appeal required".into();
            }
            t.record(rest, now);
        });
    }
}
#[tokio::test]
async fn milliseconds_outlive_the_internal_cooldown_cap() {
    for (message, seconds, cap) in [
        ("quota for two hours", 7200, 0),
        ("quota in milliseconds", 420, 3),
    ] {
        let r = Rig::configured(
            &[(429, message)],
            |p| {
                if cap > 0 {
                    p[1].routing.insert(
                        "restCap".into(),
                        serde_json::value::to_raw_value(&cap).unwrap(),
                    );
                }
            },
            false,
        )
        .await;
        let reply = r
            .post("/v1/responses", json!({"model":"b/m","input":"hi"}))
            .await;
        assert_eq!(reply.status(), 429);
        assert!(
            !reply.headers().contains_key("retry-after"),
            "{:?}",
            reply.headers()
        );
        assert_eq!(
            reply.headers()["retry-after-ms"],
            (seconds * 1000).to_string()
        );
        assert_eq!(
            reply.json::<Value>().await.unwrap()["error"]["resets_in_seconds"],
            seconds
        );
        assert_eq!(r.keys(), ["b1"]);
    }
}

#[tokio::test]
async fn skipped_cooling_lane_counts_toward_retry_after() {
    let r = Rig::configured(
        &[(429, "quota with no reset")],
        |p| {
            p[1].routing.insert(
                "quotaRest".into(),
                serde_json::value::to_raw_value(&7).unwrap(),
            );
        },
        false,
    )
    .await;
    let _clock = frozen();
    seed_rests(&r, false);
    let reply = r.post(CHAT, request("team")).await;
    assert_eq!(r.keys(), ["b1"]);
    assert_eq!(reply.status(), 429);
    assert_eq!(reply.headers()["retry-after"], "60");
}
#[tokio::test]
async fn earliest_ask_beats_shortest_rest() {
    // probe_one keeps the 300s lane. Compare two skipped lanes as well as
    // the probe to make the earlier ask on the 900s rest observable.
    let r = Rig::configured(
        &[],
        |p| {
            p[0].add_key("a3", None).unwrap();
        },
        false,
    )
    .await;
    seed_rests(&r, false);
    let reply = r.post(CHAT, request("a/m")).await;
    assert_eq!(reply.status(), 429);
    assert_eq!(reply.headers()["retry-after"], "60");
    assert!(r.keys().is_empty());
}
#[tokio::test]
async fn held_explanation_has_no_retry() {
    let r = Rig::new(&[]).await;
    seed_rests(&r, true);
    let reply = r.post(CHAT, request("a/m")).await;
    assert_eq!(reply.status(), 403);
    assert!(!reply.headers().contains_key("retry-after"));
    assert!(reply.text().await.unwrap().contains("appeal required"));
    assert!(r.keys().is_empty());
}

#[tokio::test]
async fn unlisted_precedes_the_next_member_after_mixed_failures() {
    for pair in [[QUOTA, MISS], [MISS, QUOTA]] {
        let r = Rig::configured(
            &[pair[0], pair[1], OK],
            |p| {
                p[0].name = "logins".into();
                p[0].add_key("a3", None).unwrap();
            },
            false,
        )
        .await;
        let reply = r.post(CHAT, request("keep")).await;
        assert_eq!(reply.status(), 200);
        assert_eq!(r.keys(), ["a1", "a2", "a3"]);
    }
}
#[tokio::test]
async fn checkpoint_does_not_expand_unlisted() {
    let r = Rig::configured(
        &[MISS, OK],
        |p| {
            p[0].name = "logins".into();
            p[0].endpoints.responses = p[0].endpoints.chat.clone();
        },
        false,
    )
    .await;
    let reply = r
        .post(
            "/v1/responses",
            json!({"model":"a/m","input":[{"type":"compaction","encrypted_content":"known-seal"}]}),
        )
        .await;
    assert_eq!(r.keys(), ["a1"]);
    assert!(reply.status().is_client_error());
}

#[tokio::test]
async fn budgets_are_isolated_and_subscription_limits_are_ignored() {
    for (value, login, key) in [
        (json!(null), false, "a1"),
        (json!({}), true, "a1"),
        (json!({}), false, "b1"),
    ] {
        let r = Rig::configured(
            &[OK],
            |p| {
                if login {
                    p[0].name = "logins".into();
                }
                p[0].billing.insert(
                    "budgets".into(),
                    serde_json::value::to_raw_value(&value).unwrap(),
                );
            },
            true,
        )
        .await;
        let reply = r.post(CHAT, request("keep")).await;
        assert_eq!(reply.status(), 200);
        assert_eq!(r.keys(), [key], "{value} {login}");
        if key == "b1" {
            let denied = r.post(CHAT, request("a/m")).await;
            assert_eq!(denied.status(), 503);
            assert_eq!(r.keys(), [key]);
        }
        r.gateway.services().shutdown().await.unwrap();
    }
}

/// The key was used for a call when the provider's sign-in was added. Its spend
/// must not hold back the subscription.
#[tokio::test]
async fn a_spent_budget_does_not_stop_a_later_sign_in() {
    let r = Rig::configured(
        &[(0, ""), OK],
        |p| {
            p[1].enabled = false;
            p[0].name = "login-after-first".into();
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
    let mut open = r.post(CHAT, first).await;
    assert!(String::from_utf8_lossy(&open.chunk().await.unwrap().unwrap()).contains("hello"));
    let db = rusqlite::Connection::open(r.home.path("usage.sqlite3")).unwrap();
    assert_eq!(super::ledger::holds(&db), 1);
    drop(db);
    let next = r.post(CHAT, request("a/m")).await;
    assert_eq!(next.status(), 200, "{}", next.text().await.unwrap());
    drop(open);
    r.gateway.services().shutdown().await.unwrap();
}

/// The reason names the vendor, which a restricted key must not learn.
#[tokio::test]
async fn only_an_unrestricted_key_is_told_of_the_free_tier() {
    use moepie_core::access::Edit;
    for restricted in [false, true] {
        let spent = (429, "OpenCode free tier used up");
        let mut r = Rig::configured(&[spent], |_| {}, false).await;
        if restricted {
            r.restricted([Edit::Models(vec!["b/m".into()])]).await;
        }
        r.post(CHAT, request("b/m")).await.bytes().await.unwrap();
        let resting = r.post(CHAT, request("b/m")).await;
        assert_eq!(resting.status(), 429);
        let text = resting.text().await.unwrap();
        assert_eq!(r.keys(), ["b1"]);
        assert_eq!(text.contains("OpenCode"), !restricted, "{text}");
    }
}

#[tokio::test]
async fn restricted_pins_are_indistinguishable() {
    let mut r = Rig::configured(&[QUOTA], |p| p[0].name = "logins".into(), false).await;
    scoped(&mut r, "keep").await;
    let post = |pin: &str| {
        r.client
            .post(format!("{}{CHAT}", r.url))
            .header("x-magpie-account", pin)
            .json(&request("keep"))
    };
    assert_eq!(post("a@listed").send().await.unwrap().status(), 429);
    // The held key may use both logins. Its own cap and plan refusals
    // keep their status without naming any credential (pin_scope.go).
    for (pin, status) in [("a@extra", 400), ("a@listed", 429), ("no-such-user", 404)] {
        let reply = post(pin).send().await.unwrap();
        assert_eq!(reply.status(), status, "{}", reply.text().await.unwrap());
        let body = reply.text().await.unwrap();
        assert!(
            !body.contains("a@") && !body.contains("its accounts are"),
            "{body}"
        );
    }
    assert_eq!(r.keys(), ["a1"]);
}

#[tokio::test]
async fn native_handles_preserve_route_evidence() {
    for (extra, parts) in [
        (
            json!({}),
            json!([{"type":"input_image","file_id":"file-1"}]),
        ),
        (
            json!({"previous_response_id":"resp_missing"}),
            json!([{"type":"input_image","image_url":"data:image/png;base64,YQ=="}]),
        ),
    ] {
        let r = Rig::configured(
            &[(
                200,
                r#"{"id":"resp_new","object":"response","status":"completed","output":[]}"#,
            )],
            |p| {
                for x in p {
                    x.endpoints.responses = x.endpoints.chat.clone();
                }
            },
            false,
        )
        .await;
        let mut body = extra;
        body["model"] = "room".into();
        body["reasoning"] = json!({"effort":"low"});
        body["input"] = json!([{"role":"user","content":parts}]);
        let reply = r.post("/v1/responses", body.clone()).await;
        assert_eq!(r.keys(), ["b1"], "{}", reply.text().await.unwrap());
        assert_eq!(super::cases::route(&r).effort, "low");
        let sent = &r.seen.lock().unwrap()[0].1;
        assert_eq!(sent["input"], body["input"]);
        assert_eq!(sent["previous_response_id"], body["previous_response_id"]);
    }
}
