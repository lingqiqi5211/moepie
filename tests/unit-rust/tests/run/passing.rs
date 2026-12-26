//! Real gateways and ephemeral upstreams. Passing retries own the final short
//! delay. Multiple busy peers and overload cooldowns belong to Patience.
use super::*;
use rusqlite::Connection;

const CAP: Step = (
    400,
    r#"{"error":{"message":"max_tokens limit 512"},"usage":{"prompt_tokens":11,"completion_tokens":3}}"#,
);
const SHORT: Step = (503, "temporary failure");
const RATE: Step = (429, "short rate limit");
const STORE: Step = (400, "Unsupported parameter: store");

fn clients(model: &str) -> [(String, Value); 4] {
    let mut chat = request(model);
    chat["max_tokens"] = 4096.into();
    [
        (CHAT.into(), chat.clone()),
        ("/v1/messages".into(), chat),
        (
            "/v1/responses".into(),
            json!({"model":model,"input":"say hi","max_output_tokens":4096}),
        ),
        (
            format!("/v1beta/models/{model}:generateContent"),
            json!({"contents":[{"role":"user","parts":[{"text":"say hi"}]}],"generationConfig":{"maxOutputTokens":4096}}),
        ),
    ]
}

async fn metered(steps: &[Step]) -> Rig {
    Rig::configured(
        steps,
        |p| {
            for provider in p {
                provider.billing.insert(
                    "budgets".into(),
                    serde_json::value::to_raw_value(&json!([{"period":"day","usd":1000}])).unwrap(),
                );
                provider.routing.insert(
                    "maxConcurrency".into(),
                    serde_json::value::to_raw_value(&1).unwrap(),
                );
            }
        },
        true,
    )
    .await
}

async fn check_bill(r: &Rig, statuses: &[i64], paid: usize) {
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
    let db = Connection::open(r.home.path("usage.sqlite3")).unwrap();
    assert_eq!(ledger::holds(&db), 0);
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    let rows = ledger
        .requests(&Default::default(), &Default::default())
        .unwrap()
        .items;
    assert_eq!(rows.len(), paid + 1);
    let last = ledger.request((paid + 1) as i64).unwrap().unwrap().record;
    assert!(!last.handed_on);
    assert_eq!(last.status, *statuses.last().unwrap());
    assert_eq!(last.tries as usize, statuses.len());
    assert_eq!(
        last.attempts
            .iter()
            .map(|a| i64::from(a.status.unwrap()))
            .collect::<Vec<_>>(),
        statuses
    );
    for row in rows.iter().filter(|x| x.record.handed_on) {
        assert_eq!(row.record.route_id, last.route_id);
        assert_eq!(
            (row.record.input, row.record.output, row.record.tries),
            (11, 3, 1)
        );
    }
    ledger.close().unwrap();
}

#[tokio::test]
async fn resend_denied_after_paid_handoff_keeps_both_rows() {
    let r = Rig::configured(
        &[CAP, OK],
        |p| {
            for name in ["maxRPM", "queueWait"] {
                p[1].routing
                    .insert(name.into(), serde_json::value::to_raw_value(&1).unwrap());
            }
            p[1].billing.insert(
                "budgets".into(),
                serde_json::value::to_raw_value(&json!([{"period":"day","usd":1000}])).unwrap(),
            );
        },
        true,
    )
    .await;
    let reply = r.post(CHAT, clients("b/m")[0].1.clone()).await;
    assert_eq!(reply.status(), 429);
    assert_eq!(r.keys(), ["b1"]);
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
    assert_eq!(
        ledger::holds(&Connection::open(r.home.path("usage.sqlite3")).unwrap()),
        0
    );
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let first = db.request(1).unwrap().unwrap().record;
    let last = db.request(2).unwrap().unwrap().record;
    assert_eq!(
        (first.handed_on, first.status, first.input, first.output),
        (true, 400, 11, 3)
    );
    assert_eq!(
        (last.handed_on, last.status, last.input, last.output),
        (false, 429, 0, 0)
    );
    assert_eq!(first.route_id, last.route_id);
    assert!(db.request(3).unwrap().is_none());
    db.close().unwrap();
}

#[tokio::test]
async fn four_entries_pay_each_refusal_and_rewrite_before_switching() {
    for (path, body) in clients("team") {
        let r = metered(&[CAP, OK]).await;
        let reply = r.post(&path, body).await;
        assert_eq!(reply.status(), 200, "{path}");
        assert!(reply.text().await.unwrap().contains("ok"));
        assert_eq!(r.keys(), ["a1", "a1"], "{path}");
        assert_eq!(r.seen.lock().unwrap()[1].1["max_tokens"], 512);
        check_bill(&r, &[400, 200], 1).await;
    }
}

#[tokio::test]
async fn four_entries_exhaust_the_edit_then_switch_or_return_the_last_error() {
    for (model, switch) in [("team", true), ("b/m", false)] {
        for (path, body) in clients(model) {
            let r = metered(&[CAP, DENY, OK]).await;
            let reply = r.post(&path, body).await;
            assert_eq!(
                reply.status(),
                if switch { 200 } else { 403 },
                "{path} {:?}",
                r.keys()
            );
            let data = reply.text().await.unwrap();
            assert!(
                data.contains(if switch { "ok" } else { "forbidden" }),
                "{path} {data}"
            );
            assert_eq!(r.seen.lock().unwrap()[1].1["max_tokens"], 512);
            if switch {
                assert_eq!(r.keys(), ["a1", "a1", "a2"]);
                check_bill(&r, &[400, 403, 200], 1).await;
            } else {
                assert_eq!(r.keys(), ["b1", "b1"]);
                check_bill(&r, &[400, 403], 1).await;
            }
        }
    }
}

#[tokio::test]
async fn tools_trial_is_fresh_on_each_account() {
    let tools = (
        400,
        "tools with reasoning_effort are not supported, set reasoning_effort to 'none'",
    );
    let r = metered(&[tools, DENY, tools, OK]).await;
    let mut body = request("a/m");
    body["tools"] =
        json!([{"type":"function","function":{"name":"ping","parameters":{"type":"object"}}}]);
    body["reasoning_effort"] = "high".into();
    let reply = r.post(CHAT, body).await;
    assert_eq!(reply.status(), 200, "{:?}", r.keys());
    reply.bytes().await.unwrap();
    assert_eq!(r.keys(), ["a1", "a1", "a2", "a2"]);
    assert_eq!(
        r.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, body)| body["reasoning_effort"].clone())
            .collect::<Vec<_>>(),
        ["high", "none", "high", "none"]
    );
    check_bill(&r, &[400, 403, 400, 200], 0).await;
}

#[tokio::test]
async fn rejected_tools_trial_returns_first_error_and_prevents_a_new_trial() {
    let tools = (
        400,
        "tools with reasoning_effort are not supported, set reasoning_effort to 'none'",
    );
    let levels = (400, "reasoning_effort must be one of: low, medium, high");
    let r = Rig::new(&[tools, levels, tools, OK]).await;
    let mut body = request("b/m");
    body["tools"] =
        json!([{"type":"function","function":{"name":"ping","parameters":{"type":"object"}}}]);
    body["reasoning_effort"] = "high".into();
    for _ in 0..2 {
        let reply = r.post(CHAT, body.clone()).await;
        assert_eq!(reply.status(), 400);
        let raw = reply.text().await.unwrap();
        assert!(raw.contains("tools with reasoning_effort"), "{raw}");
        assert!(!raw.contains(levels.1));
    }
    assert_eq!(r.keys(), ["b1"; 3]);
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen[1].1["reasoning_effort"], "none");
    assert_eq!(seen[2].1["reasoning_effort"], "high");
}

#[tokio::test]
async fn commit_optional_fields_only_on_complete_delivery() {
    for second in [OK, DENY] {
        let r = Rig::new(&[STORE, second, OK]).await;
        let mut body = request("b/m");
        body["store"] = true.into();
        for code in [second.0, 200] {
            let reply = r.post(CHAT, body.clone()).await;
            assert_eq!(reply.status(), code);
            reply.bytes().await.unwrap();
        }
        let seen = r.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen[1].1.get("store").is_none());
        assert_eq!(seen[2].1.get("store").is_none(), second == OK);
    }
}

pub(super) async fn delayed(r: &Rig, body: Value, waits: &[(usize, u64)]) -> reqwest::Response {
    wait_for(r, r.post(CHAT, body), waits).await
}

pub(super) async fn wait_for<T>(
    r: &Rig,
    send: impl Future<Output = T>,
    waits: &[(usize, u64)],
) -> T {
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let watchdog = tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(20)));
    tokio::time::pause();
    let driver = async {
        for &(count, seconds) in waits {
            while r.keys().len() < count
                || r.gateway.admission().lanes().values().any(|l| l.busy > 0)
            {
                tokio::task::yield_now().await;
            }
            tokio::time::advance(Duration::from_millis(seconds * 1000 - 1)).await;
            assert_eq!(r.keys().len(), count);
            tokio::time::advance(Duration::from_millis(3)).await;
        }
    };
    let response = tokio::select! {
        _=watchdog=>panic!("delay stalled at {:?}",r.keys()),
        result=async {tokio::join!(send,driver)}=>result.0,
    };
    tokio::time::resume();
    drop(release);
    response
}

#[tokio::test]
async fn room_survives_a_delay_only_for_its_owner() {
    let room = (
        400,
        "maximum context length is 32768 tokens and your prompt contains at least 769 input tokens",
    );
    let r = Rig::new(&[room, SHORT, OK]).await;
    let mut body = request("b/m");
    body["max_tokens"] = 64000.into();
    assert_eq!(delayed(&r, body.clone(), &[(2, 1)]).await.status(), 200);
    assert_eq!(r.keys(), ["b1"; 3]);
    assert_eq!(r.seen.lock().unwrap()[2].1["max_tokens"], 31999);
    let r = Rig::new(&[room, DENY, OK]).await;
    body["model"] = "a/m".into();
    assert_eq!(r.post(CHAT, body).await.status(), 200);
    assert_eq!(r.keys(), ["a1", "a1", "a2"]);
    assert_eq!(r.seen.lock().unwrap()[2].1["max_tokens"], 64000);
}

#[tokio::test]
async fn translated_choice_replays_the_accepted_cap() {
    let r = Rig::new(&[
        CAP,
        (400, "tool_choice type tool and any are not supported"),
        OK,
        OK,
    ])
    .await;
    let mut body = request("b/m");
    body["max_tokens"] = 4096.into();
    body["tools"] = json!([{"name":"ping","input_schema":{"type":"object"}}]);
    body["tool_choice"] = json!({"type":"any"});
    for _ in 0..2 {
        let reply = r.post("/v1/messages", body.clone()).await;
        assert_eq!(reply.status(), 200, "{:?}", r.keys());
        reply.bytes().await.unwrap();
    }
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen.len(), 4);
    assert_eq!(seen[1].1["tool_choice"], "required");
    for (_, s) in &seen[2..] {
        assert_ne!(s["tool_choice"], "required");
        assert_eq!(s["max_tokens"], 512);
    }
}

#[tokio::test]
async fn reencoding_keeps_recalled_reasoning_and_gemini_signatures() {
    const CALL: Step = (
        200,
        r#"{"id":"answer","model":"m","choices":[{"index":0,"message":{"role":"assistant","reasoning_content":"saved plan","tool_calls":[{"id":"call_ping","type":"function","function":{"name":"ping","arguments":"{}"}}]},"finish_reason":"tool_calls"}]}"#,
    );
    for model in ["deepseek-test", "gemini-test"] {
        let r = Rig::configured(
            &[
                CALL,
                (400, "tool_choice type tool and any are not supported"),
                OK,
            ],
            |p| p[1].models.push(model.into()),
            false,
        )
        .await;
        let mut body = request(&format!("b/{model}"));
        body["tools"] = json!([{"name":"ping","input_schema":{"type":"object"}}]);
        body["max_tokens"] = 4096.into();
        let first = r.post("/v1/messages", body.clone()).await;
        assert_eq!(first.status(), 200);
        first.bytes().await.unwrap();
        body["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","content":[{"type":"tool_use","id":"call_ping","name":"ping","input":{}}]}),
            json!({"role":"user","content":[{"type":"tool_result","tool_use_id":"call_ping","content":"done"}]}),
        ]);
        body["tool_choice"] = json!({"type":"any"});
        let reply = r.post("/v1/messages", body).await;
        assert_eq!(reply.status(), 200);
        reply.bytes().await.unwrap();
        let seen = r.seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        for (_, value) in &seen[1..] {
            let assistant = &value["messages"][1];
            if model == "deepseek-test" {
                assert_eq!(assistant["reasoning_content"], "saved plan", "{assistant}");
            } else {
                assert_eq!(
                    assistant["tool_calls"][0]["extra_content"]["google"]["thought_signature"],
                    "skip_thought_signature_validator",
                    "{assistant}"
                );
            }
        }
    }
}

#[tokio::test]
async fn refused_channel_uses_the_other_api_without_switching_account() {
    for refusal in [
        (400, "not a chat model, use /v1/responses"),
        (503, "no available channel"),
    ] {
        let response = (
            200,
            r#"{"id":"resp_test","object":"response","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"ok"}]}]}"#,
        );
        let r = Rig::configured(
            &[refusal, response, response],
            |p| p[0].endpoints.responses = p[0].endpoints.chat.clone(),
            false,
        )
        .await;
        for _ in 0..2 {
            let reply = r.post(CHAT, request("a/m")).await;
            assert_eq!(reply.status(), 200, "{refusal:?} {:?}", r.keys());
            assert!(reply.text().await.unwrap().contains("ok"));
        }
        assert_eq!(r.keys(), ["a1"; 3]);
        let seen = r.seen.lock().unwrap();
        assert!(seen[0].1.get("messages").is_some());
        assert!(seen[1..].iter().all(|(_, v)| v.get("input").is_some()));
    }
}

#[tokio::test]
async fn edits_do_not_leak_to_the_next_account_or_delayed_visit() {
    let mut body = request("a/m");
    body["store"] = true.into();
    let r = Rig::new(&[STORE, DENY, OK]).await;
    assert_eq!(r.post(CHAT, body.clone()).await.status(), 200);
    assert_eq!(r.keys(), ["a1", "a1", "a2"]);
    assert_eq!(r.seen.lock().unwrap()[2].1["store"], true);
    body["model"] = "b/m".into();
    let r = Rig::new(&[STORE, SHORT, OK]).await;
    assert_eq!(delayed(&r, body, &[(2, 1)]).await.status(), 200);
    assert_eq!(r.keys(), ["b1"; 3]);
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen[2].1["store"], true);
    assert!(seen[1].1.get("store").is_none());
}

#[tokio::test]
async fn region_is_retried_once_and_clears_waiting_peers() {
    let single = Rig::new(&[REGION, OK]).await;
    let reply = delayed(&single, request("b/m"), &[(1, 1)]).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(single.keys(), ["b1", "b1"]);

    // a1 has joined the busy round. After both a2 and a3 report the same
    // region, neither the untried a4 nor the waiting a1 may be used.
    let r = Rig::configured(
        &[SHORT, REGION, REGION, QUOTA, OK],
        |p| {
            p[0].add_key("a3", None).unwrap();
            p[0].add_key("a4", None).unwrap();
        },
        false,
    )
    .await;
    let reply = r.post(CHAT, request("keep")).await;
    assert_eq!(r.keys(), ["a1", "a2", "a3", "b1"]);
    assert_eq!(reply.status(), 403);
    r.idle();
}

#[tokio::test]
async fn region_before_first_round_repeats_with_a_waiting_peer() {
    let r = Rig::new(&[SHORT, REGION, OK]).await;
    let reply = delayed(&r, request("a/m"), &[(2, 1)]).await;
    assert_eq!(r.keys(), ["a1", "a2", "a2"]);
    assert_eq!(reply.status(), 200);
}

#[tokio::test]
async fn regional_repeat_preserves_busy_peers_and_stops_after_round_start() {
    let r = Rig::configured(
        &[SHORT, REGION, SHORT, OK],
        |p| p[0].keys.truncate(1),
        false,
    )
    .await;
    let reply = delayed(&r, request("keep"), &[(2, 1), (3, 2)]).await;
    assert_eq!(reply.status(), 200);
    assert_eq!(r.keys(), ["a1", "b1", "b1", "a1"]);

    let r = Rig::new(&[SHORT, SHORT, DENY, REGION, OK]).await;
    let reply = delayed(&r, request("a/m"), &[(2, 2)]).await;
    assert_eq!(reply.status(), 403);
    assert_eq!(r.keys(), ["a1", "a2", "a1", "a2"]);
}

#[tokio::test]
async fn failed_alternate_still_classifies_original_channel_error() {
    let r = Rig::configured(
        &[(503, "no available channel"), OK],
        |p| {
            p[1].endpoints.responses = p[1].endpoints.chat.clone();
        },
        false,
    )
    .await;
    let body = json!({"model":"b/m", "input":"more", "previous_response_id":"resp_prior"});
    let _clock = frozen();
    let request = r.client.post(format!("{}/v1/responses", r.url)).json(&body);
    let send = tokio::spawn(async move { request.send().await.unwrap() });
    patience::waiting(&r, 1).await;
    tokio::time::advance(Duration::from_millis(1002)).await;
    patience::until(|| send.is_finished()).await;
    let reply = send.await.unwrap();
    // The remembered channel leaves only Chat on the delayed visit. It
    // cannot encode this history, so preserve the original upstream error.
    assert_eq!(reply.status(), 503);
    assert!(reply.text().await.unwrap().contains("no available channel"));
    assert_eq!(r.keys(), ["b1"]);
}

#[tokio::test]
async fn simultaneous_channel_marks_fall_back_to_preference_or_first_api() {
    for model in ["b/m", "b/n"] {
        let r = Rig::configured(
            &[(11, ""), (11, "")],
            |p| {
                p[1].endpoints.responses = p[1].endpoints.chat.clone();
            },
            false,
        )
        .await;
        let (a, b) = tokio::join!(
            r.post(CHAT, request(model)),
            r.post("/v1/responses", json!({"model":model,"input":"hello"}))
        );
        drop((a, b));
        let before = r.keys().len();
        let reply = r.post(CHAT, request(model)).await;
        assert_eq!(r.keys().len(), before + 1, "{model} {}", reply.status());
        let seen = r.seen.lock().unwrap();
        assert_ne!(
            seen[0].1.get("input").is_some(),
            seen[1].1.get("input").is_some()
        );
        assert_eq!(seen[before].1.get("input").is_some(), model == "b/n");
    }
}

const PLAN: Step = (
    403,
    "reasoning_effort not supported on your plan. Supported values are 'low', 'medium'. privateXYZ",
);
fn high() -> Value {
    let mut body = request("a/m");
    body["reasoning_effort"] = "high".into();
    body
}

#[tokio::test]
async fn effort_refusal_still_asks_the_only_account_and_explains_levels() {
    let r = Rig::configured(&[PLAN, PLAN, OK], |p| p[0].name = "logins".into(), false).await;
    for _ in 0..2 {
        let reply = r.post(CHAT, high()).await;
        let status = reply.status();
        let text = reply.text().await.unwrap();
        assert_eq!(status, 400, "{text}");
        assert!(
            text.contains("high") && text.contains("low, medium"),
            "{text}"
        );
        assert!(!r.gateway.services().with(|t, _| {
            t.active(
                moepie_core::outage::Target {
                    key: "a@listed",
                    model: "m",
                    ..Default::default()
                },
                r.gateway.services().clock.now(),
            )
            .is_some()
        }));
    }
    let mut low = high();
    low["reasoning_effort"] = "low".into();
    assert_eq!(r.post(CHAT, low).await.status(), 200);
    assert_eq!(r.keys(), ["a1"; 3]);
}

#[tokio::test]
async fn effort_refusal_is_safe_for_restricted_keys() {
    use moepie_core::access::{FILE_NAME, KeyStore, NewKey};
    let mut r = Rig::configured(&[PLAN], |p| p[0].name = "logins".into(), false).await;
    let keys = KeyStore::create(&r.home.path(FILE_NAME)).unwrap();
    let key = keys.add("limited", NewKey::Generated).unwrap();
    let mut who = keys.check(key.secret(), SystemClock.now()).unwrap();
    who.models = vec!["a/m".into()];
    let (url, task) = listen(moepie_gateway::routes(
        r.gateway.authenticated(Arc::new(who)),
    ))
    .await;
    r.tasks.push(task);
    let reply = r
        .client
        .post(format!("{url}{CHAT}"))
        .json(&high())
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 400);
    let text = reply.text().await.unwrap();
    assert!(text.contains("low, medium"), "{text}");
    for hidden in ["listed", "logins", "privateXYZ", "your plan", "a/m"] {
        assert!(!text.contains(hidden), "{text}");
    }
}

#[tokio::test]
async fn effort_refusal_promotes_a_reserve_before_other_providers() {
    for (bad, next) in [(PLAN, "a2"), (DENY, "b1")] {
        let r = Rig::configured(
            &[bad, OK],
            |p| {
                p[0].name = "logins".into();
                p[0].add_key("a3", None).unwrap();
                p[0].routing.insert(
                    "maxAccounts".into(),
                    serde_json::value::to_raw_value(&1).unwrap(),
                );
            },
            false,
        )
        .await;
        let mut body = high();
        body["model"] = "keep".into();
        assert_eq!(r.post(CHAT, body).await.status(), 200);
        assert_eq!(r.keys(), ["a1", next], "{bad:?}");
    }
}

#[tokio::test]
async fn effort_refusal_keeps_deferred_account_as_last_resort() {
    let r = Rig::configured(
        &[(400, PLAN.1), OK, (400, PLAN.1), OK],
        |p| {
            p[0].name = "logins".into();
            p[0].add_key("a3", None).unwrap();
        },
        false,
    )
    .await;
    for _ in 0..2 {
        let reply = r.post(CHAT, high()).await;
        assert_eq!(reply.status(), 200, "{:?}", r.keys());
        reply.bytes().await.unwrap();
    }
    assert_eq!(r.keys(), ["a1", "a2", "a2", "a1"]);
}

#[tokio::test]
async fn last_lane_delays_are_bounded_even_when_patience_is_off() {
    for (step, tries) in [(SHORT, 3), (RATE, 4), (REGION, 2)] {
        let r = Rig::configured(&[step; 5], |p| p[1].options.patience_seconds = -1, false).await;
        let waits: &[(usize, u64)] = if step == RATE {
            &[(1, 2), (2, 2), (3, 2)]
        } else if step == SHORT {
            &[(1, 1), (2, 2)]
        } else {
            &[(1, 1)]
        };
        let reply = delayed(&r, request("b/m"), waits).await;
        assert_eq!(reply.status(), step.0);
        assert_eq!(r.keys(), vec!["b1"; tries]);
        r.idle();
    }
}
