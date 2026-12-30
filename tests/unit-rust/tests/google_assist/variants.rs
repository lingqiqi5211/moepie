use super::*;
use axum::routing::{get, post};

const FAMILY: &str = "gemini-3.7-flash";

fn legacy() -> Value {
    json!({"id":"legacy-variants","user":"old@example.invalid","agent":"antigravity","on":true,
        "auth":{"access_token":"variant-fixture","refresh_token":legacy::REFRESH_TOKEN,
            "expiry_date":Fixed.now().as_millisecond()+3_600_000,"project":"project-fixture"}})
}

async fn listed_models(rt: &Runtime, running: &Running, seat: &str) -> Vec<String> {
    use moepie_gateway::live::{Frame, Subscriptions};

    let active = rt.pin();
    let mut frame = Frame::new(
        active.generation.clone(),
        Some(active.connections.clients.clone()),
    );
    frame.subscriptions = Some(Arc::new(Subscriptions::new(
        active.accounts.clone().unwrap(),
    )));
    let host = running.gateway.services().accounts.as_ref().unwrap();
    let readings = host.frame_readings(&frame, Fixed.now()).await.unwrap();
    readings.accounts["antigravity"]
        .iter()
        .find(|row| row.id == seat)
        .and_then(|row| row.listed.clone())
        .unwrap_or_default()
}

async fn generate(row: Value, routes: Router, model: &str, effort: &str) -> Value {
    let (home, rt, seen, upstream, vendor) = runtime_with(json!([row]), routes).await;
    if model != FAMILY {
        let store = ProviderFile::open(&home.path("v2/providers.json")).unwrap();
        let rev = store.snapshot().get("antigravity").unwrap().revision();
        store
            .update("antigravity", &rev, |p| {
                p.models.push(model.into());
                Ok(())
            })
            .unwrap();
        rt.reload().unwrap();
    }
    let running = Running::with_host(rt.clone(), Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{upstream}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let seat = row["id"].as_str().unwrap();
    let reading = google_usage(&rt, &key("antigravity", seat)).await.unwrap();
    // A lone unlisted seat can still serve the request as a fallback.
    let listed = listed_models(&rt, &running, seat).await;
    let path = format!("antigravity/{model}");
    let reply = ask(&client(), address, &path, effort).await;
    let status = reply.status();
    let body = reply.text().await.unwrap();
    gateway.abort();
    let _ = gateway.await;
    running.shutdown().await.unwrap();
    vendor.abort();
    let _ = vendor.await;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    assert!(!reading.plan.is_empty());
    assert!(
        listed.iter().any(|id| id == model),
        "{seat} did not list {model} after the quota read: {listed:?}"
    );
    let sent = seen.generated();
    assert_eq!(sent.len(), 1);
    sent.into_iter().next().unwrap()
}

fn legacy_routes(models: Value) -> Router {
    Router::new().route(
        "/v1internal:fetchAvailableModels",
        post(move || async move { Json(json!({"models":models})) }),
    )
}

fn unified_routes() -> Router {
    unified_experiences(json!([
        {"name":"gemini-3.7-flash-minimal","model":{}},
        {"name":"gemini-3.7-flash-high","model":{}}
    ]))
}

fn unified_experiences(rows: Value) -> Router {
    Router::new()
        .route(
            "/v1alpha:fetchConfig",
            get(move || async move { Json(json!({"availableExperiences":rows})) }),
        )
        .route(
            "/v1alpha:fetchQuotaStatus",
            get(|| async { Json(json!({"buckets":[],"quotaSummary":{"groups":[]}})) }),
        )
}

#[tokio::test]
async fn legacy_subscription_tier_is_never_a_thinking_level() {
    let routes = legacy_routes(json!({(FAMILY):{}})).route(
        "/v1internal:loadCodeAssist",
        post(|| async {
            Json(json!({"paidTier":{"id":"g1-pro-tier","name":"Pro"},
                "currentTier":{"id":"standard-tier"},"cloudaicompanionProject":"project-fixture"}))
        }),
    );
    let data = generate(legacy(), routes, FAMILY, "low").await;
    assert_eq!(data["model"], FAMILY);
    assert_eq!(
        data["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "low"
    );
}

#[tokio::test]
async fn legacy_family_is_sent_as_the_selected_variant() {
    let routes = legacy_routes(json!({"gemini-3.7-flash-low":{},"gemini-3.7-flash-high":{}}));
    let data = generate(legacy(), routes, FAMILY, "low").await;
    assert_eq!(data["model"], "gemini-3.7-flash-low");
    assert_eq!(
        data["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "low"
    );
}

#[tokio::test]
async fn unified_minimal_flash_uses_the_effort_of_the_selected_experience() {
    let data = generate(agy_row(), unified_routes(), FAMILY, "minimal").await;
    assert_eq!(data["aicode"]["experience"], "gemini-3.7-flash-minimal");
    assert_eq!(
        data["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "minimal"
    );
}

#[tokio::test]
async fn standalone_display_name_does_not_force_the_thinking_level() {
    let id = "gemini-pro-agent";
    let routes = unified_experiences(json!([
        {"name":id,"model":{"displayName":"Gemini 3.1 Pro (High)"}}
    ]));
    let data = generate(agy_row(), routes, id, "low").await;
    assert_eq!(data["aicode"]["experience"], id);
    assert_eq!(
        data["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "low"
    );
}

#[tokio::test]
async fn lone_suffixed_model_does_not_force_the_thinking_level() {
    let id = "gemini-3.1-pro-low";
    let data = generate(legacy(), legacy_routes(json!({(id):{}})), id, "high").await;
    assert_eq!(data["model"], id);
    assert_eq!(
        data["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "high"
    );
}

#[tokio::test]
async fn named_base_can_be_selected_without_overriding_the_client_effort() {
    let routes = legacy_routes(json!({
        (FAMILY):{"displayName":"Gemini 3.7 Flash (Medium)"},
        "gemini-3.7-flash-high":{"displayName":"Gemini 3.7 Flash (High)"}
    }));
    let data = generate(legacy(), routes, FAMILY, "low").await;
    assert_eq!(data["model"], FAMILY);
    assert_eq!(
        data["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "low"
    );
}

#[tokio::test]
async fn explicit_effort_overrides_a_saved_variant_id() {
    let routes = legacy_routes(json!({"gemini-3.7-flash-low":{},"gemini-3.7-flash-high":{}}));
    let data = generate(legacy(), routes, "gemini-3.7-flash-high", "low").await;
    assert_eq!(data["model"], "gemini-3.7-flash-low");
    assert_eq!(
        data["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "low"
    );
}

#[tokio::test]
async fn explicit_variant_is_routable_after_the_quota_read() {
    let id = "gemini-3.7-flash-high";
    let data = generate(agy_row(), unified_routes(), id, "low").await;
    // The nearest available level to low is minimal, even for an old saved ID.
    assert_eq!(data["aicode"]["experience"], "gemini-3.7-flash-minimal");
    assert_eq!(
        data["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "minimal"
    );
}

#[test]
fn explicit_effort_does_not_make_an_unknown_variant_routable() {
    let rows = models::decode(CONFIG.as_bytes()).unwrap();
    assert!(models::pick(&rows, "gemini-3.7-flash-xhigh", "high").is_none());
}

#[tokio::test]
async fn saved_variant_without_effort_keeps_its_id_and_omits_thinking() {
    let id = "gemini-3.7-flash-minimal";
    let data = generate(agy_row(), unified_routes(), id, "").await;
    assert_eq!(data["aicode"]["experience"], id);
    assert!(data["generationConfig"]["thinkingConfig"].is_null());
}

#[tokio::test(start_paused = true)]
async fn mixed_logins_publish_one_family_and_both_exclusive_models() {
    use moepie_core::catalog::LiveCache;
    let routes = legacy_routes(json!({
        "gemini-3.7-flash-low": {}, "gemini-3.7-flash-high": {}, "legacy-only": {}
    }));
    let (home, rt, _, upstream, vendor) = runtime_with(json!([legacy(), agy_row()]), routes).await;
    let store = ProviderFile::open(&home.path("v2/providers.json")).unwrap();
    let revision = store.snapshot().get("antigravity").unwrap().revision();
    store
        .update("antigravity", &revision, |provider| {
            provider.models.clear();
            Ok(())
        })
        .unwrap();
    rt.reload().unwrap();
    let cache = LiveCache::new(&home.path("v2"), "antigravity");
    let workers = Workers::with_metadata(rt.clone(), format!("http://{upstream}/metadata"));
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(15)).await;
    catalog::drive_until("mixed account catalog", || cache.load().unwrap().is_some()).await;
    workers.shutdown().await.unwrap();
    vendor.abort();
    let _ = vendor.await;
    let saved = cache.load().unwrap().unwrap();
    let mut ids: Vec<_> = saved.value.models.iter().map(|m| m.id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["claude-sonnet-4-6", FAMILY, "legacy-only"]);
}

#[tokio::test]
async fn route_readings_skip_google_usage_for_unselected_providers() {
    use moepie_core::access::{AccountRef, Accounts, Issue, KeyStore, MIN_TTL};
    use moepie_gateway::live::{Frame, ReadingScope, Subscriptions};
    use std::collections::HashSet;

    let mut row = gemini_row();
    row["auth"]["expiry_date"] = json!(4_102_444_800_000_i64);
    row["project"] = json!("old-project");
    let (home, rt, _, upstream, vendor) = runtime(json!([row])).await;
    let running = Running::with_host(rt.clone(), Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{upstream}/metadata"))
    })
    .await
    .unwrap();
    let pin_frame = || {
        let active = rt.pin();
        let mut frame = Frame::new(
            active.generation.clone(),
            Some(active.connections.clients.clone()),
        );
        frame.subscriptions = Some(Arc::new(Subscriptions::new(
            active.accounts.clone().unwrap(),
        )));
        frame
    };
    let accounts = running.gateway.services().accounts.as_ref().unwrap();
    let google_ids = HashSet::from(["gemini".to_owned()]);
    let other_ids = HashSet::from(["copilot".to_owned()]);
    let google = ReadingScope::for_route(&google_ids, None);
    let other = ReadingScope::for_route(&other_ids, None);
    let seat = key("gemini", "gemini-fixture");
    let route = "gemini@gemini-fixture";
    let now = Fixed.now();

    google_usage(&rt, &seat).await.unwrap();
    let frame = pin_frame();
    let store = KeyStore::create(&home.path("test-keys.json")).unwrap();
    let allowed = Accounts::resolve(
        &["gemini/other".into()],
        &[AccountRef {
            provider: "gemini",
            id: "other",
            label: "other",
        }],
    )
    .unwrap();
    let token = store
        .issue(
            None,
            Issue {
                ttl: MIN_TTL,
                accounts: allowed,
                ..Default::default()
            },
            now,
        )
        .unwrap();
    let who = store.check(token.secret(), now).unwrap();
    let restricted = ReadingScope::for_route(&google_ids, Some(&who));
    assert!(restricted.wants("gemini"));
    assert!(!restricted.allows_account("gemini", &seat.id));
    let selected = accounts.route_readings(&frame, now, google).await.unwrap();
    let allowance = &selected.allowances[route];
    let old_window = allowance.window_scope.as_ref().unwrap();
    let old_window_was_live = old_window.upgrade().is_some();
    let cached = accounts.route_readings(&frame, now, other).await.unwrap();
    let denied = accounts
        .route_readings(&frame, now, restricted)
        .await
        .unwrap();

    google_project::Edit::open(home.home(), Arc::new(Fixed), "gemini", USER)
        .unwrap()
        .set("new-project")
        .unwrap();
    rt.reload().unwrap();
    let frame = pin_frame();
    let uncached = accounts.route_readings(&frame, now, other).await.unwrap();
    let denied_new = accounts
        .route_readings(&frame, now, restricted)
        .await
        .unwrap();
    // Entering Google's observation path replaces the old project's window
    // synchronously, before any new quota task can run.
    let old_window_survived = old_window.upgrade().is_some();

    let fresh = google_usage(&rt, &seat).await.unwrap();
    let updated = accounts.route_readings(&frame, now, google).await.unwrap();
    running.shutdown().await.unwrap();
    vendor.abort();
    let _ = vendor.await;

    assert!(old_window_was_live);
    let [limit] = allowance.limits.as_slice() else {
        panic!("the selected Google route did not project the fixture quota window");
    };
    assert_eq!(limit.used, 100.);
    assert_eq!(limit.resets, Some(RESET.parse().unwrap()));
    assert!(
        old_window_survived,
        "an unrelated or unauthorized route observed the Google project change"
    );
    for readings in [cached, uncached, denied, denied_new] {
        let row = &readings.accounts["gemini"][0];
        assert_eq!(row.id, seat.id);
        assert!(!row.disabled);
        assert!(
            !readings.allowances.contains_key(route),
            "an unrelated or unauthorized route projected Google quota"
        );
    }
    assert!(fresh.windows.is_empty());
    assert!(updated.allowances[route].limits.is_empty());
    assert!(old_window.upgrade().is_none());
}

#[test]
fn single_variant_retains_its_public_id_and_display_name() {
    let config = br#"{"availableExperiences":[{"name":"gpt-oss-120b-medium","model":{"displayName":"GPT OSS 120B (Medium)"}}]}"#;
    let rows = models::catalog(&models::decode(config).unwrap());
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "gpt-oss-120b-medium");
    assert_eq!(rows[0].name, "GPT OSS 120B (Medium)");
}
