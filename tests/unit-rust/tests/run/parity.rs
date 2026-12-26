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
