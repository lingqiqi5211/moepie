use super::*;
use moepie_core::{
    gateway_settings::GatewayFile,
    usage::{Ledger, Record, SqliteLedger},
};

fn recorded(h: &TestSandbox) -> Vec<Record> {
    let db = SqliteLedger::open(&h.path("v2")).unwrap();
    let page = db
        .requests(&Default::default(), &Default::default())
        .unwrap();
    db.close().unwrap();
    page.items.into_iter().map(|r| r.record).collect()
}

async fn variant(pattern: &str, low: &str, high: &str) {
    // Also offer an unrelated model with the local name. Resolving the
    // alias incorrectly now sends a distinguishable request instead of
    // failing discovery and entering the gateway's backoff loop.
    let mut config: Value = serde_json::from_str(CONFIG).unwrap();
    config["availableExperiences"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "name":"local-flash", "model":{"modelId":"other-quota","displayName":"Other model"}
        }));
    let routes = Router::new().route(
        "/v1alpha:fetchConfig",
        axum::routing::get(move || async move { Json(config) }),
    );
    let (h, rt, seen, source, vendor) = runtime_with(json!([agy_row()]), routes).await;
    let file = GatewayFile::open(h.home()).unwrap();
    let document = file.snapshot();
    let mut settings = document.settings.clone();
    let prefs = &mut settings.preferences;
    let alias = "antigravity/local-flash";
    prefs
        .model_ids
        .insert(alias.into(), "gemini-3.7-flash".into());
    prefs
        .model_efforts
        .insert(alias.into(), vec!["low".into(), "high".into()]);
    prefs
        .model_wires
        .insert("antigravity/*".into(), "pool-*".into());
    if !pattern.is_empty() {
        prefs.model_wires.insert(alias.into(), pattern.into());
    }
    file.replace(&document.revision(), settings).unwrap();
    rt.reload().unwrap();
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{source}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let client = client();
    let mut outcomes = Vec::new();
    for effort in ["low", "high"] {
        let reply = ask(&client, address, alias, effort).await;
        outcomes.push((reply.status(), reply.text().await.unwrap()));
    }
    gateway.abort();
    let _ = gateway.await;
    running.shutdown().await.unwrap();
    vendor.abort();
    let _ = vendor.await;
    let body = seen.generated();
    assert_eq!(
        body.len(),
        2,
        "AI Code requests missing for {pattern:?}: {outcomes:?}"
    );
    let rows = recorded(&h);
    for (i, (level, expected)) in [("low", low), ("high", high)].into_iter().enumerate() {
        assert_eq!(outcomes[i].0, StatusCode::OK, "{outcomes:?}");
        assert_eq!(body[i]["aicode"]["experience"], expected);
        assert_eq!(
            body[i]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            level
        );
        assert!(rows.iter().any(|r| r.model == "local-flash"
            && r.upstream == expected
            && r.served == "fixture-model"));
    }
}

#[tokio::test]
async fn provider_pattern_uses_the_selected_experience_after_local_rename() {
    variant(
        "",
        "pool-gemini-3.7-flash-low",
        "pool-gemini-3.7-flash-high",
    )
    .await;
}

#[tokio::test]
async fn explicit_wire_changes_the_name_without_changing_thinking_level() {
    variant("external-*", "external-local-flash", "external-local-flash").await;
}

#[tokio::test]
async fn ledger_keeps_the_sent_model_when_the_reply_omits_its_version() {
    let (h, rt, seen, source, vendor) = runtime(json!([gemini_row(), agy_row()])).await;
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{source}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let client = client();
    for model in ["gemini/gemini-3.5-flash", "antigravity/gemini-3.7-flash"] {
        let reply = ask_prompt(&client, address, model, "high", "unversioned-fixture").await;
        let status = reply.status();
        let body = reply.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    gateway.abort();
    let _ = gateway.await;
    running.shutdown().await.unwrap();
    vendor.abort();
    let _ = vendor.await;
    let sent = seen.generated();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0]["model"], "gemini-3-flash");
    assert_eq!(sent[1]["aicode"]["experience"], "gemini-3.7-flash-high");
    let rows = recorded(&h);
    for (asked, actual) in [
        ("gemini-3.5-flash", &sent[0]["model"]),
        ("gemini-3.7-flash", &sent[1]["aicode"]["experience"]),
    ] {
        let row = rows
            .iter()
            .find(|r| r.model == asked)
            .expect("missing usage row");
        assert_eq!(
            row.upstream,
            actual.as_str().unwrap(),
            "actual request ID for {asked}"
        );
        assert_eq!((row.input, row.output), (7, 3));
    }
}
