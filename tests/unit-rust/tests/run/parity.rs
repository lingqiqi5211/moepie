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
