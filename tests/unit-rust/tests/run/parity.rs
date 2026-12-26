use super::*;

#[tokio::test]
async fn fit_fixed_and_requested_levels_to_the_model() {
    for (model, asked) in [("fit", "low"), ("b/m", "medium"), ("b/m:xhigh", "low")] {
        let r = Rig::new(&[OK]).await;
        let mut input = request(model);
        input["reasoning_effort"] = asked.into();
        let reply = r.post(CHAT, input).await;
        assert_eq!(reply.status(), 200, "{}", reply.text().await.unwrap());
        assert_eq!(
            r.seen.lock().unwrap()[0].1["reasoning_effort"],
            "high",
            "{model}"
        );
    }
}
#[tokio::test]
async fn explicit_none_does_not_enable_reasoning() {
    let r = Rig::new(&[OK, OK]).await;
    for effort in ["none", "low"] {
        let mut input = request("b/n");
        input["reasoning_effort"] = effort.into();
        assert_eq!(r.post(CHAT, input).await.status(), 200);
    }
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen[0].1["reasoning_effort"], "none");
    assert_eq!(seen[1].1["reasoning_effort"], "medium");
}

#[tokio::test]
async fn fixed_messages_override_disabled_and_leave_room_for_the_answer() {
    let r = Rig::configured(
        &[],
        |p| {
            p[1].models.push("off".into());
            p[1].endpoints.anthropic = p[1].endpoints.chat.take();
        },
        false,
    )
    .await;
    for (model, max, from, expected) in [
        (
            "fixed",
            8192,
            "disabled",
            json!({"type":"enabled","budget_tokens":4096}),
        ),
        (
            "ruled",
            30000,
            "disabled",
            json!({"type":"enabled","budget_tokens":24000}),
        ),
        (
            "b/m:high",
            1025,
            "disabled",
            json!({"type":"enabled","budget_tokens":1024}),
        ),
        ("b/m:high", 1024, "disabled", json!({"type":"disabled"})),
        ("b/off:none", 8192, "enabled", json!({"type":"disabled"})),
        ("b/m", 8192, "disabled", json!({"type":"disabled"})),
    ] {
        let mut body = request(model);
        body["max_tokens"] = max.into();
        body["thinking"] = json!({"type":from});
        if from == "enabled" {
            body["thinking"]["budget_tokens"] = 2048.into();
        }
        let _ = r.post("/v1/messages", body).await;
        let (_, sent) = r.seen.lock().unwrap().pop().unwrap();
        assert_eq!(sent["thinking"], expected, "{model} {max} {sent}");
        assert!(sent["output_config"]["effort"].is_null(), "{sent}");
    }
}

#[tokio::test]
async fn fixed_and_rule_levels_override_off_before_translation() {
    let r = Rig::configured(
        &[],
        |p| {
            p[1].models.push("off".into());
            p[1].endpoints.anthropic = p[1].endpoints.chat.take();
        },
        false,
    )
    .await;
    for (model, from, expected) in [
        (
            "fixed",
            "none",
            json!({"type":"enabled","budget_tokens":4096}),
        ),
        (
            "ruled",
            "none",
            json!({"type":"enabled","budget_tokens":24000}),
        ),
        ("b/off:none", "high", json!({"type":"disabled"})),
        ("b/m", "none", json!({"type":"disabled"})),
    ] {
        let mut body = request(model);
        body["max_tokens"] = 32000.into();
        body["reasoning_effort"] = from.into();
        let _ = r.post(CHAT, body).await;
        let (_, sent) = r.seen.lock().unwrap().pop().unwrap();
        assert_eq!(sent["thinking"], expected, "{model} {sent}");
    }
    let r = Rig::configured(
        &[],
        |p| {
            p[1].models.push("gemini-2.5-flash".into());
            p[1].endpoints.gemini = p[1].endpoints.chat.take();
        },
        false,
    )
    .await;
    let mut input = request("b/gemini-2.5-flash:high");
    input["reasoning_effort"] = "none".into();
    let _ = r.post(CHAT, input).await;
    let seen = r.seen.lock().unwrap();
    assert_eq!(
        seen[0].1["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        24000
    );
}

#[tokio::test]
async fn fixed_responses_folds_thread_picks_for_other_vendors() {
    let r = Rig::configured(
        &[],
        |p| p[1].endpoints.responses = p[1].endpoints.chat.take(),
        false,
    )
    .await;
    let body = json!({"model":"fixed","reasoning":{"effort":"none","context":"all_turns"},"input":[
        {"type":"configuration_update","reasoning":{"effort":"high"}},
        {"type":"configuration_update","reasoning":{"effort":"none"}},
        {"role":"user","content":"hi"}]});
    let _ = r.post("/v1/responses", body).await;
    let seen = r.seen.lock().unwrap();
    assert_eq!(
        seen[0].1["reasoning"],
        json!({"effort":"low","context":"all_turns"})
    );
    assert_eq!(seen[0].1["input"], json!([{"role":"user","content":"hi"}]));
}

#[tokio::test]
async fn off_tracks_the_native_or_translated_model_level() {
    for (model, level) in [("b/off", "none"), ("b/m", "low"), ("b/n", "medium")] {
        for path in ["/v1/responses", CHAT] {
            let r = Rig::configured(&[OK], |p| p[1].models.push("off".into()), false).await;
            let (input, expected) = if path == CHAT {
                let mut input = request(model);
                input["reasoning_effort"] = "none".into();
                (input, "none")
            } else {
                (
                    json!({"model":model,"input":"hi","reasoning":{"effort":"none"}}),
                    level,
                )
            };
            assert_eq!(r.post(path, input).await.status(), 200);
            assert_eq!(
                r.seen.lock().unwrap()[0].1["reasoning_effort"],
                expected,
                "{model} {path}"
            );
            assert_eq!(
                super::cases::route(&r).tries[0].lane.effort,
                expected,
                "{model} {path}"
            );
        }
    }
}

#[tokio::test]
async fn off_on_responses_and_small_message_budgets_follow_the_wire() {
    let r = Rig::configured(
        &[],
        |p| {
            p[1].models.push("off".into());
            p[1].endpoints.responses = p[1].endpoints.chat.take();
        },
        false,
    )
    .await;
    for (model, expected) in [("b/off", "none"), ("b/m", "low"), ("b/n", "medium")] {
        let mut input = request(model);
        input["reasoning_effort"] = "none".into();
        let _ = r.post(CHAT, input).await;
        let (_, sent) = r.seen.lock().unwrap().pop().unwrap();
        assert_eq!(sent["reasoning"]["effort"], expected, "{model} {sent}");
    }
    let r = Rig::new(&[OK]).await;
    let mut input = request("b/m:high");
    input["thinking"] = json!({"type":"disabled"});
    input["max_tokens"] = 1024.into();
    let _ = r.post("/v1/messages", input).await;
    let (_, sent) = r.seen.lock().unwrap().pop().unwrap();
    assert!(sent.get("reasoning_effort").is_none(), "{sent}");
    assert_eq!(super::cases::route(&r).tries[0].lane.effort, "");
}

#[tokio::test]
async fn gemini_wire_level_and_trace_agree() {
    for (name, pick, expected) in [
        ("gemini-3-flash", "none", "low"),
        ("gemini-3-flash", "minimal", "low"),
        ("gemini-3-flash-image", "none", "high"),
        ("gemini-3-pro", "medium", "high"),
    ] {
        let r = Rig::configured(
            &[],
            |p| {
                p[1].models.push(name.into());
                p[1].endpoints.gemini = p[1].endpoints.chat.take();
            },
            false,
        )
        .await;
        let _ = r.post(CHAT, request(&format!("b/{name}:{pick}"))).await;
        let sent = &r.seen.lock().unwrap()[0].1;
        assert_eq!(
            sent["generationConfig"]["thinkingConfig"]["thinkingLevel"], expected,
            "{name} {pick}: {sent}"
        );
        assert_eq!(cases::route(&r).tries[0].lane.effort, expected);
    }
}

#[tokio::test]
async fn gemini_chat_uses_catalog_off_level() {
    for (name, expected) in [("gemini-3-pro", "low"), ("gemini-3-flash", "minimal")] {
        let r = Rig::configured(&[OK], |p| p[1].models.push(name.into()), false).await;
        let mut input = request(&format!("b/{name}"));
        input["thinking"] = json!({"type":"disabled"});
        input["max_tokens"] = 8192.into();
        let _ = r.post("/v1/messages", input).await;
        let sent = &r.seen.lock().unwrap()[0].1;
        assert_eq!(sent["reasoning_effort"], expected, "{name}: {sent}");
        assert_eq!(cases::route(&r).tries[0].lane.effort, expected);
    }
}

#[tokio::test]
async fn message_budget_caps_determine_the_recorded_effort() {
    for (max, expected) in [(1024, ""), (1025, "low"), (9000, "medium"), (30000, "high")] {
        let r = Rig::configured(
            &[],
            |p| p[1].endpoints.anthropic = p[1].endpoints.chat.take(),
            false,
        )
        .await;
        let mut input = request("b/m:high");
        input["max_tokens"] = max.into();
        let _ = r.post("/v1/messages", input).await;
        let sent = &r.seen.lock().unwrap()[0].1;
        assert_eq!(
            sent["thinking"]["budget_tokens"].as_i64(),
            (max > 1024).then_some((max - 1).min(24000)),
            "{sent}"
        );
        assert_eq!(cases::route(&r).tries[0].lane.effort, expected, "{sent}");
    }
}

#[tokio::test]
async fn message_budget_caps_and_removed_thinking_are_reflected_on_resend() {
    let r = Rig::configured(
        &[(400, "Invalid input at thinking"), OK],
        |p| p[1].endpoints.anthropic = p[1].endpoints.chat.take(),
        false,
    )
    .await;
    let mut input = request("b/m:high");
    input["max_tokens"] = 4096.into();
    let _ = r.post("/v1/messages", input).await;
    let sent = r.seen.lock().unwrap();
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(sent[0].1["thinking"]["budget_tokens"], 4095);
    assert!(sent[1].1.get("thinking").is_none(), "{sent:?}");
    let route = cases::route(&r);
    assert_eq!(route.tries[0].lane.effort, "low");
    assert_eq!(route.tries[1].lane.effort, "");
}

#[tokio::test]
async fn capped_message_budget_is_recorded_after_translation() {
    for (max, expected) in [(1000, ""), (4096, "low")] {
        let r = Rig::new(&[OK]).await;
        let mut input = request("b/m:high");
        input["max_tokens"] = max.into();
        let _ = r.post("/v1/messages", input).await;
        let sent = &r.seen.lock().unwrap()[0].1;
        assert_eq!(
            sent["reasoning_effort"].as_str().unwrap_or_default(),
            expected,
            "{sent}"
        );
        assert_eq!(cases::route(&r).tries[0].lane.effort, expected, "{sent}");
    }
}

#[tokio::test]
async fn legacy_claude_max_uses_only_the_budget() {
    let name = "claude-sonnet-4-5";
    let r = Rig::configured(
        &[],
        |p| {
            p[1].models.push(name.into());
            p[1].endpoints.anthropic = p[1].endpoints.chat.take();
        },
        false,
    )
    .await;
    let mut input = request(&format!("b/{name}:max"));
    input["max_tokens"] = 36000.into();
    let _ = r.post("/v1/messages", input).await;
    let sent = &r.seen.lock().unwrap()[0].1;
    assert_eq!(sent["thinking"]["budget_tokens"], 32000, "{sent}");
    assert!(sent.get("output_config").is_none(), "{sent}");
    assert_eq!(cases::route(&r).tries[0].lane.effort, "xhigh");
}

#[tokio::test]
async fn native_gemini_overrides_the_level_and_keeps_thoughts() {
    let r = Rig::configured(
        &[OK],
        |p| p[1].endpoints.gemini = p[1].endpoints.chat.clone(),
        false,
    )
    .await;
    let body = json!({"contents":[{"role":"user","parts":[{"text":"say hi"}]}],"generationConfig":{"temperature":0.25,"thinkingConfig":{"thinkingBudget":2000,"includeThoughts":false}}});
    let _ = r
        .post("/v1beta/models/fixed:streamGenerateContent?alt=sse", body)
        .await;
    assert_eq!(
        r.seen.lock().unwrap()[0].1["generationConfig"],
        json!({"temperature":0.25,"thinkingConfig":{"thinkingLevel":"low","includeThoughts":false}})
    );
}
fn limit(p: &mut ProviderSettings, name: &str, value: u32) {
    p.routing.insert(
        name.into(),
        serde_json::value::to_raw_value(&value).unwrap(),
    );
}
#[tokio::test]
async fn full_queue_does_not_open_reserve_accounts() {
    let r = Rig::configured(
        &[(0, ""), OK],
        |p| {
            for name in ["maxAccounts", "maxConcurrency", "queueLimit"] {
                limit(&mut p[0], name, 1)
            }
        },
        false,
    )
    .await;
    let mut input = request("a/m");
    input["stream"] = true.into();
    let mut first = r.post(CHAT, input).await;
    first.chunk().await.unwrap().unwrap();
    let admission = r.gateway.admission();
    let key = admission.lanes().into_keys().next().unwrap();
    let mut queued = std::pin::pin!(admission.acquire("a", &key));
    assert!(futures_util::poll!(&mut queued).is_pending());
    assert_eq!(admission.lanes()[&key].waiting, 1);
    let result = r.post(CHAT, request("a/m")).await;
    assert_eq!(result.status(), 429);
    assert_eq!(r.keys(), ["a1"]);
}
const COUNT: &str = "/v1/messages/count_tokens";
#[tokio::test]
async fn count_honors_provider_options() {
    let r = Rig::configured(
        &[(200, r#"{"input_tokens":15}"#)],
        |p| {
            p[0].endpoints.anthropic = p[0].endpoints.chat.clone();
            p[0].headers
                .insert("x-count-proof".into(), "arrived".into());
            p[0].extra_body.insert(
                "fixture_extra".into(),
                serde_json::value::to_raw_value(&true).unwrap(),
            );
        },
        false,
    )
    .await;
    let reply = r.post(COUNT, request("a/m")).await;
    assert_eq!(reply.status(), 200);
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen[0].1["fixture_header"], "arrived");
    assert_eq!(seen[0].1["fixture_extra"], true);
}
#[tokio::test]
async fn count_switches_only_on_transport_and_rate() {
    for (step, status, n) in [
        ((400, "invalid image"), 400, 1),
        ((502, "backend down"), 502, 1),
        (QUOTA, 200, 2),
    ] {
        let r = Rig::configured(
            &[step, (200, r#"{"input_tokens":15}"#)],
            |p| p[0].endpoints.anthropic = p[0].endpoints.chat.clone(),
            false,
        )
        .await;
        let reply = r.post(COUNT, request("a/m")).await;
        assert_eq!(reply.status(), status);
        assert_eq!(r.keys().len(), n);
    }
}
#[tokio::test]
async fn local_count_does_not_spend_rpm() {
    let r = Rig::configured(&[], |p| limit(&mut p[0], "maxRPM", 1), false).await;
    assert_eq!(r.post(COUNT, request("a/m")).await.status(), 200);
    let key = format!(
        "a#{}",
        r.frame.generation.providers.get("a").unwrap().keys[0].id
    );
    assert_eq!(r.gateway.admission().rpm_used(&key), 0);
    assert!(r.keys().is_empty());
}
