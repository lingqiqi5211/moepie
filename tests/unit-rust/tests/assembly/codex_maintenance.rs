//! The normal listener owns the maintenance worker. Its only vendor is loopback.
use super::*;

const MINUTE: Duration = Duration::from_secs(60);

pub(super) fn reset_routes(calls: &Arc<Calls>) -> Router {
    let (cards, resets) = (calls.clone(), calls.clone());
    Router::new()
        .route("/backend-api/wham/rate-limit-reset-credits", get(move |headers: axum::http::HeaderMap| async move {
            let seat = headers["chatgpt-account-id"].to_str().unwrap().to_owned();
            cards.reset_cards.lock().unwrap().push(seat);
            let remaining = cards.reset_card_remaining.lock().unwrap().unwrap_or(15 * MINUTE);
            let expiry = SystemClock.now().checked_add(remaining).unwrap();
            let card = cards.reset_card_id.lock().unwrap().unwrap_or("fixture-card");
            Json(json!({"credits":[{"id":card,"status":"available","expires_at":expiry.to_string()}]}))
        }))
        .route("/backend-api/wham/rate-limit-reset-credits/consume", post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
            let seat = headers["chatgpt-account-id"].to_str().unwrap().to_owned();
            resets.reset_attempts.lock().unwrap().push((seat, body));
            RequestPause::wait(&resets.pause_reset).await;
            Json(json!({"code":"reset","windows_reset":2}))
        }))
}

fn settings(rig: &Rig, value: Value) {
    fs::write(rig.home.path("settings.json"), value.to_string()).unwrap();
}

fn usage(vendor: &Vendor, short: u8, week: u8, cards: u8) {
    *vendor.calls.first_usage.lock().unwrap() = Some(json!({
        "plan_type":"team",
        "credits":{"has_credits":true,"balance":"10"},
        "rate_limit_reset_credits":{"available_count":cards},
        "rate_limit":{
            "primary_window":{"used_percent":short,"limit_window_seconds":18000,"reset_after_seconds":3600},
            "secondary_window":{"used_percent":week,"limit_window_seconds":604800,"reset_after_seconds":86400}
        }
    }));
}

fn idle_week(vendor: &Vendor) {
    *vendor.calls.first_usage.lock().unwrap() = Some(json!({"rate_limit":{
        "secondary_window":{"used_percent":0,"limit_window_seconds":604800}
    }}));
}

#[track_caller]
fn until(mut predicate: impl FnMut() -> bool) -> impl Future<Output = ()> {
    let caller = std::panic::Location::caller();
    async move {
        let limit = std::time::Instant::now() + Duration::from_secs(12);
        while !predicate() {
            assert!(
                std::time::Instant::now() < limit,
                "Codex maintenance fixture did not advance at {caller}"
            );
            tokio::task::yield_now().await;
        }
    }
}

async fn step(delta: Duration) {
    tokio::task::yield_now().await;
    tokio::time::advance(delta).await;
}

#[tokio::test(start_paused = true)]
async fn maintenance_rechecks_settings_and_recovers_from_unknown_and_full_windows() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    settings(&rig, json!({"codexWarmup":"week"}));
    *vendor.calls.first_usage.lock().unwrap() = Some(json!({"rate_limit":{}}));
    let (mut entered, release) = RequestPause::arm(&vendor.calls.pause_usage);
    step(2 * MINUTE).await;
    until(|| entered.try_recv().is_ok()).await;
    release.send(()).unwrap();
    until(|| {
        vendor
            .calls
            .usage
            .lock()
            .unwrap()
            .iter()
            .any(|(seat, _)| seat == "ws-two")
    })
    .await;
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    let read = || {
        fs::read(rig.home.path("codex-warmup.json"))
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
    };
    assert!(read().is_none_or(|seen| seen[MAIL].is_null()));

    usage(&vendor, 0, 100, 0);
    step(5 * MINUTE).await;
    until(|| read().is_some_and(|seen| seen[MAIL]["7 days"]["used"].as_f64() == Some(100.))).await;
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    until(|| vendor.calls.usage.lock().unwrap().len() >= 4).await;

    usage(&vendor, 0, 0, 0);
    let (mut entered, release) = RequestPause::arm(&vendor.calls.pause_usage);
    step(5 * MINUTE).await;
    until(|| entered.try_recv().is_ok()).await;
    settings(
        &rig,
        json!({"codexWarmup":"", "codexWarmAtOf":{(SECOND_USER):"09:00"}}),
    );
    release.send(()).unwrap();
    // The second seat stays opted in. Its request confirms that the first
    // seat's settings were checked before this pass moved on.
    until(|| {
        vendor
            .calls
            .usage
            .lock()
            .unwrap()
            .iter()
            .filter(|(seat, _)| seat == "ws-two")
            .count()
            >= 3
    })
    .await;
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    settings(&rig, json!({"codexWarmup":"week"}));
    step(5 * MINUTE).await;
    until(|| {
        vendor
            .calls
            .usage
            .lock()
            .unwrap()
            .iter()
            .filter(|(seat, _)| seat == "ws-one")
            .count()
            >= 4
    })
    .await;
    until(|| !vendor.calls.posts.lock().unwrap().is_empty()).await;
    {
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        let (headers, body) = &posts[0];
        assert_eq!(headers["chatgpt-account-id"], "ws-one");
        assert_eq!(headers["authorization"], "Bearer stale-one");
        assert_eq!(headers["content-encoding"], "zstd");
        assert!(body.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]));
    }
    tokio::time::resume();
    let rows = rig.ledger().await;
    assert!(
        rows.is_empty(),
        "background warm-up has no caller ledger row"
    );
}

#[tokio::test(start_paused = true)]
async fn disabling_warmup_while_loading_the_model_cancels_the_unsent_turn() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    settings(&rig, json!({"codexWarmup":"week"}));
    idle_week(&vendor);
    let (mut entered, release) = RequestPause::arm(&vendor.calls.pause_models);
    step(2 * MINUTE).await;
    until(|| entered.try_recv().is_ok()).await;
    settings(
        &rig,
        json!({"codexWarmup":"", "codexWarmAtOf":{(SECOND_USER):"09:00"}}),
    );
    release.send(()).unwrap();
    until(|| {
        vendor
            .calls
            .usage
            .lock()
            .unwrap()
            .iter()
            .any(|(seat, _)| seat == "ws-two")
    })
    .await;
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    let state: Value =
        serde_json::from_slice(&fs::read(rig.home.path("codex-warmup.json")).unwrap()).unwrap();
    assert_eq!(state[MAIL], json!({}));
    tokio::time::resume();
    assert!(rig.ledger().await.is_empty());
}

#[tokio::test(start_paused = true)]
async fn shutdown_cancels_in_flight_warmup_and_preserves_its_reservation() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    settings(&rig, json!({"codexWarmup":"week"}));
    idle_week(&vendor);
    vendor.calls.hold_turn.store(true, Ordering::Relaxed);
    step(2 * MINUTE).await;
    until(|| !vendor.calls.posts.lock().unwrap().is_empty()).await;
    tokio::time::resume();
    let home = rig.shutdown().await;
    let state: Value =
        serde_json::from_slice(&fs::read(home.path("codex-warmup.json")).unwrap()).unwrap();
    let window = &state[MAIL]["7 days"];
    assert!(window["warmed"].is_string());
    assert!(window["retry"].is_string());
    assert_eq!(vendor.calls.posts.lock().unwrap().len(), 1);
    assert!(Rig::read_ledger(&home).is_empty());
}

#[tokio::test]
async fn malformed_credits_policy_cannot_reopen_a_held_account() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    let key = rig.key(Some("one"));
    settings(&rig, json!({"codexNoCredits":[MAIL]}));
    usage(&vendor, 100, 100, 0);
    let held = rig.turn_before_quota_deadline(&key).await;
    assert_eq!(held.status(), StatusCode::TOO_MANY_REQUESTS);
    fs::write(rig.home.path("settings.json"), b"{").unwrap();
    let unknown = rig.turn(&key, None, false).await;
    assert_eq!(unknown.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    let home = rig.shutdown().await;
    let rig = Rig::open(&vendor, home).await;
    let cold = rig.turn(&key, None, false).await;
    assert_eq!(cold.status(), StatusCode::NOT_FOUND);
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    settings(&rig, json!({"codexNoCredits":[MAIL]}));
    until(|| {
        rig.runtime
            .pin()
            .generation
            .groups
            .lookup(&format!("codex/{MODEL}"))
            .is_some()
    })
    .await;
    assert_eq!(rig.turn_before_quota_deadline(&key).await.status(), 429);
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    settings(&rig, json!({}));
    assert_eq!(rig.turn_before_quota_deadline(&key).await.status(), 200);
    assert_eq!(vendor.calls.posts.lock().unwrap().len(), 1);
    rig.shutdown().await;
}

#[tokio::test]
async fn malformed_credits_field_suspends_an_otherwise_healthy_codex_route() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    let key = rig.key(Some("one"));
    settings(&rig, json!({"codexNoCredits":[MAIL]}));
    usage(&vendor, 100, 100, 0);
    assert_eq!(rig.turn_before_quota_deadline(&key).await.status(), 429);
    settings(&rig, json!({"codexNoCredits":false}));
    assert_eq!(rig.turn(&key, None, false).await.status(), 503);
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    settings(&rig, json!({}));
    assert_eq!(rig.turn_before_quota_deadline(&key).await.status(), 200);
    assert_eq!(vendor.calls.posts.lock().unwrap().len(), 1);
    rig.shutdown().await;
}

#[tokio::test]
async fn an_unread_quota_does_not_route_a_seat_with_paid_credits_disabled() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    let key = rig.key(Some("one"));
    settings(&rig, json!({"codexNoCredits":[MAIL]}));
    *vendor.calls.usage_rejection.lock().unwrap() = Some((StatusCode::BAD_GATEWAY, "fixture"));
    assert_eq!(rig.turn_before_quota_deadline(&key).await.status(), 429);
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    assert!(vendor.calls.reset_attempts.lock().unwrap().is_empty());
    rig.shutdown().await;
}

fn strict_key(rig: &Rig) -> access::Credential {
    let providers = ProviderFile::open(&rig.home.path("v2/providers.json")).unwrap();
    let revision = providers.snapshot().get("codex").unwrap().revision();
    providers
        .update("codex", &revision, |provider| {
            provider
                .routing
                .insert("affinity".into(), to_raw_value("strict").unwrap());
            Ok(())
        })
        .unwrap();
    rig.runtime.reload().unwrap();
    settings(
        rig,
        json!({"codexNoCredits":[MAIL],"codexAutoReset":[MAIL],"codexAutoResetOnly":{(MAIL):"week"}}),
    );
    rig.control
        .keys()
        .issue(
            None,
            Issue {
                name: "strict-affinity-test".into(),
                ttl: MIN_TTL,
                ..Default::default()
            },
            SystemClock.now(),
        )
        .unwrap()
}

async fn age_quota_reading() {
    tokio::time::pause();
    step(Duration::from_secs(61)).await;
    tokio::time::resume();
}

#[tokio::test]
async fn strict_codex_owner_with_credits_off_stays_held_after_quota_expires() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    let key = strict_key(&rig);
    usage(&vendor, 10, 10, 1);
    let turn =
        |session| Rig::before_quota_deadline(rig.turn_in_session(&key, None, false, Some(session)));
    let opening = turn("strict-credits-off").await;
    assert_eq!(opening.status(), 200);
    assert!(opening.text().await.unwrap().contains("ok"));
    assert_eq!(
        vendor.calls.posts.lock().unwrap()[0].0["chatgpt-account-id"],
        "ws-one"
    );

    age_quota_reading().await;
    *vendor.calls.usage_rejection.lock().unwrap() = Some((StatusCode::BAD_GATEWAY, "fixture"));
    let held = turn("strict-credits-off").await;
    assert_eq!(
        held.status(),
        429,
        "{} upstream turns",
        vendor.calls.posts.lock().unwrap().len()
    );
    let detail = held.text().await.unwrap();
    assert!(
        detail.contains("subscription usage is unavailable"),
        "{detail}"
    );
    assert!(detail.contains("set not to spend its credits"), "{detail}");
    assert!(detail.contains("Stays: Strict"), "{detail}");
    assert_eq!(
        vendor
            .calls
            .usage
            .lock()
            .unwrap()
            .iter()
            .filter(|(seat, _)| seat == "ws-one")
            .count(),
        2
    );
    assert_eq!(vendor.calls.posts.lock().unwrap().len(), 1);
    let pinned = Rig::before_quota_deadline(rig.turn(&key, Some("one"), false)).await;
    assert_eq!(pinned.status(), 429);
    assert_eq!(vendor.calls.posts.lock().unwrap().len(), 1);
    assert!(vendor.calls.reset_attempts.lock().unwrap().is_empty());

    let unrelated = turn("independent-session").await;
    assert_eq!(unrelated.status(), 200);
    rig.shutdown().await;
    let posts = vendor.calls.posts.lock().unwrap();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[1].0["chatgpt-account-id"], "ws-two");
}

#[tokio::test]
async fn strict_codex_owner_can_pass_an_ordinary_cap_but_not_an_exhausted_credits_hold() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::with_caps(&vendor, [85, 0]).await;
    let key = strict_key(&rig);
    let turn =
        || Rig::before_quota_deadline(rig.turn_in_session(&key, None, false, Some("strict-mixed")));
    for used in [10, 95] {
        usage(&vendor, used, used, 1);
        let reply = turn().await;
        assert_eq!(reply.status(), 200, "usage {used}%");
        assert!(reply.text().await.unwrap().contains("ok"));
        age_quota_reading().await;
    }
    usage(&vendor, 95, 100, 1);
    let held = turn().await;
    assert_eq!(held.status(), 429);
    let detail = held.text().await.unwrap();
    assert!(detail.contains("85% cap"), "{detail}");
    assert!(detail.contains("set not to spend its credits"), "{detail}");
    assert!(detail.contains("Stays: Strict"), "{detail}");
    rig.shutdown().await;
    let posts = vendor.calls.posts.lock().unwrap();
    assert_eq!(posts.len(), 2);
    assert!(
        posts
            .iter()
            .all(|(headers, _)| headers["chatgpt-account-id"] == "ws-one")
    );
    assert!(vendor.calls.reset_cards.lock().unwrap().is_empty());
    assert!(vendor.calls.reset_attempts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn credits_last_keeps_the_first_seats_subscription_until_full() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    let key = rig.key(None);
    settings(&rig, json!({"codexCreditsLast":[MAIL]}));
    usage(&vendor, 10, 5, 0);
    assert_eq!(rig.turn_before_quota_deadline(&key).await.status(), 200);
    assert_eq!(
        vendor.calls.posts.lock().unwrap()[0].0["chatgpt-account-id"],
        "ws-one"
    );
    let home = rig.shutdown().await;
    usage(&vendor, 100, 5, 0);
    let rig = Rig::open(&vendor, home).await;
    assert_eq!(rig.turn_before_quota_deadline(&key).await.status(), 200);
    assert_eq!(
        vendor.calls.posts.lock().unwrap()[1].0["chatgpt-account-id"],
        "ws-two"
    );
    rig.shutdown().await;
}

#[tokio::test]
async fn opted_in_week_reset_reopens_the_held_account() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    settings(
        &rig,
        json!({"codexNoCredits":[MAIL],"codexAutoReset":[MAIL],"codexAutoResetOnly":{(MAIL):"week"}}),
    );
    usage(&vendor, 0, 100, 1);
    let key = rig.key(Some("one"));
    let (mut entered, release) = RequestPause::arm(&vendor.calls.pause_reset);
    let turn = rig.turn_before_quota_deadline(&key);
    let release_reset = async {
        until(|| entered.try_recv().is_ok()).await;
        assert!(vendor.calls.posts.lock().unwrap().is_empty());
        usage(&vendor, 0, 0, 0);
        release.send(()).unwrap();
    };
    let (reply, ()) = tokio::join!(turn, release_reset);
    assert_eq!(reply.status(), 200);
    assert!(reply.text().await.unwrap().contains("ok"));
    let uses: Value =
        serde_json::from_slice(&fs::read(rig.home.path("codex-resets-used.json")).unwrap())
            .unwrap();
    assert_eq!(uses[0]["user"], MAIL);
    assert_eq!(uses[0]["why"], "week");
    assert_eq!(uses[0]["windows"], 2);
    let state: Value =
        serde_json::from_slice(&fs::read(rig.home.path("v2/codex-maintenance.json")).unwrap())
            .unwrap();
    assert_eq!(state["resets"][0]["account"], format!("{MAIL}\nws-one"));
    assert_eq!(vendor.calls.reset_attempts.lock().unwrap().len(), 1);
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].provider_account, MAIL);
}

#[tokio::test]
async fn concurrent_week_requests_wait_until_the_single_card_is_confirmed() {
    for paid in [true, false] {
        let vendor = Vendor::start(Expiry::None, 0).await;
        let rig = Rig::start(&vendor, false).await;
        let no_credits = if paid { vec![] } else { vec![MAIL] };
        settings(
            &rig,
            json!({"codexNoCredits":no_credits,"codexAutoReset":[MAIL]}),
        );
        usage(&vendor, 0, 100, 1);
        let key = rig.key(Some("one"));
        let (mut entered, release) = RequestPause::arm(&vendor.calls.pause_reset);
        let first = rig.turn(&key, None, false);
        let second = async {
            until(|| entered.try_recv().is_ok()).await;
            let turn = rig.turn(&key, None, false);
            tokio::pin!(turn);
            tokio::select! {
                reply = &mut turn => panic!("second turn returned {} before the card reply", reply.status()),
                () = tokio::time::sleep(Duration::from_millis(250)) => {},
            }
            assert!(vendor.calls.posts.lock().unwrap().is_empty());
            usage(&vendor, 0, 0, 0);
            release.send(()).unwrap();
            turn.await
        };
        let (one, two) = tokio::join!(first, second);
        assert_eq!((one.status().as_u16(), two.status().as_u16()), (200, 200));
        assert_eq!(vendor.calls.posts.lock().unwrap().len(), 2);
        assert_eq!(vendor.calls.reset_attempts.lock().unwrap().len(), 1);
        rig.shutdown().await;
    }
}

#[tokio::test]
async fn a_codex_quota_refusal_gets_one_immediate_credits_retry() {
    for (refusals, expected) in [(1, 200), (3, 429)] {
        let vendor = Vendor::start(Expiry::None, 0).await;
        let rig = Rig::start(&vendor, false).await;
        settings(&rig, json!({"codexCreditsLast":[MAIL]}));
        usage(&vendor, 10, 10, 0);
        *vendor.calls.quota_refusals.lock().unwrap() = [refusals, 0];
        let reply = rig.turn_before_quota_deadline(&rig.key(Some("one"))).await;
        assert_eq!(reply.status(), expected);
        assert_eq!(vendor.calls.posts.lock().unwrap().len(), 2);
        assert!(vendor.calls.reset_attempts.lock().unwrap().is_empty());
        rig.shutdown().await;
    }
}

#[tokio::test]
async fn context_limited_key_fallback_precedes_the_week_reset() {
    use moepie_core::{providers::ProviderSettings, routes::groups::GroupFile};

    for (active, quota, reject_small, (turns, fallback, resets)) in [
        (true, false, false, (1, 0, 0)),
        (true, true, false, (1, 1, 0)),
        (true, true, true, (2, 1, 1)),
        (false, true, false, (2, 0, 1)),
    ] {
        let vendor = Vendor::start(Expiry::None, 0).await;
        let rig = Rig::start(&vendor, false).await;
        let mut logins: Value =
            serde_json::from_slice(&fs::read(rig.home.path("logins.json")).unwrap()).unwrap();
        logins.as_array_mut().unwrap().truncate(1);
        fs::write(rig.home.path("logins.json"), logins.to_string()).unwrap();
        let mut provider = ProviderSettings::new("small-fallback");
        provider.enabled = active;
        provider.endpoints.chat = Some(format!("http://{}/v1", vendor.addr));
        provider.models.push(MODEL.into());
        provider.add_keys(&["sk-fixture-provider"], None).unwrap();
        provider.discovery.insert(
            "contexts".into(),
            to_raw_value(&json!({(MODEL):512})).unwrap(),
        );
        ProviderFile::open(&rig.home.path("v2/providers.json"))
            .unwrap()
            .insert(provider)
            .unwrap();
        let group = GroupFile::open(&rig.home.path("v2/groups.json")).unwrap();
        group.replace(&group.snapshot().revision(), serde_json::from_value(json!({"groups":[
        {"id":"reset-fallback","routing":"order","members":[format!("small-fallback/{MODEL}"),format!("codex/{MODEL}")]}
    ]})).unwrap()).unwrap();
        rig.runtime.reload().unwrap();
        settings(&rig, json!({"codexAutoReset":[MAIL]}));
        usage(&vendor, 0, 10, 1);
        vendor.calls.first_usage.lock().unwrap().as_mut().unwrap()["credits"] = Value::Null;
        *vendor.calls.quota_refusals.lock().unwrap() = [usize::from(quota), 0];
        vendor
            .calls
            .reject_api_context
            .store(reject_small, Ordering::Relaxed);
        let key = rig
            .control
            .keys()
            .issue(
                None,
                Issue {
                    name: "fallback-caller".into(),
                    ttl: MIN_TTL,
                    models: vec!["group/reset-fallback".into()],
                    ..Default::default()
                },
                SystemClock.now(),
            )
            .unwrap();
        let at = rig.control.address().unwrap();
        let reply = rig.client.post(format!("http://{at}/v1/chat/completions"))
        .header("x-magpie-page-port", "1")
        .bearer_auth(key.secret())
        .json(&json!({"model":"group/reset-fallback","messages":[{"role":"user","content":"fixture ".repeat(600)}]}))
        .send().await.unwrap();
        assert_eq!(
            reply.status(),
            200,
            "active={active} quota={quota} reject_small={reject_small}"
        );
        assert_eq!(vendor.calls.posts.lock().unwrap().len(), turns);
        assert_eq!(vendor.calls.api.lock().unwrap().len(), fallback);
        assert_eq!(vendor.calls.reset_attempts.lock().unwrap().len(), resets);
        rig.shutdown().await;
    }
}

#[tokio::test]
async fn free_review_stays_first_and_does_not_consume_a_week_card() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    let model = "codex/codex-auto-review";
    let providers = ProviderFile::open(&rig.home.path("v2/providers.json")).unwrap();
    let revision = providers.snapshot().get("codex").unwrap().revision();
    providers
        .update("codex", &revision, |provider| {
            provider.models.push("codex-auto-review".into());
            Ok(())
        })
        .unwrap();
    rig.runtime.reload().unwrap();
    settings(
        &rig,
        json!({"codexAutoReset":[MAIL],"codexCreditsLast":[MAIL]}),
    );
    usage(&vendor, 0, 100, 1);
    let key = rig
        .control
        .keys()
        .issue(
            None,
            Issue {
                name: "free-review-caller".into(),
                ttl: MIN_TTL,
                models: vec![model.into()],
                ..Default::default()
            },
            SystemClock.now(),
        )
        .unwrap();
    let at = rig.control.address().unwrap();
    let reply = rig
        .client
        .post(format!("http://{at}/v1/chat/completions"))
        .header("x-magpie-page-port", "1")
        .bearer_auth(key.secret())
        .json(&json!({"model":model,"messages":[{"role":"user","content":"fixture"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    rig.shutdown().await;
    let posts = vendor.calls.posts.lock().unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].0["chatgpt-account-id"], "ws-one");
    assert!(vendor.calls.reset_attempts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn pinned_paid_week_resets_only_the_selected_seat_before_the_turn() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    settings(&rig, json!({"codexAutoReset":[MAIL,SECOND_USER]}));
    usage(&vendor, 0, 100, 1);
    let key = rig.key(None);
    let (mut entered, release) = RequestPause::arm(&vendor.calls.pause_reset);
    let turn = rig.turn(&key, Some("one"), false);
    let check = async {
        until(|| entered.try_recv().is_ok()).await;
        assert!(vendor.calls.posts.lock().unwrap().is_empty());
        assert_eq!(vendor.calls.reset_attempts.lock().unwrap()[0].0, "ws-one");
        usage(&vendor, 0, 0, 0);
        release.send(()).unwrap();
    };
    assert_eq!(tokio::join!(turn, check).0.status(), 200);
    rig.shutdown().await;
    let posts = vendor.calls.posts.lock().unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].0["chatgpt-account-id"], "ws-one");
}

#[tokio::test]
async fn pinned_quota_refusal_does_not_spend_a_week_card() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    settings(&rig, json!({"codexAutoReset":[MAIL]}));
    usage(&vendor, 0, 10, 1);
    vendor.calls.first_usage.lock().unwrap().as_mut().unwrap()["credits"] = Value::Null;
    *vendor.calls.quota_refusals.lock().unwrap() = [1, 1];
    let key = rig.key(None);
    for pick in ["one", "two"] {
        assert_eq!(rig.turn(&key, Some(pick), false).await.status(), 429);
        assert!(vendor.calls.reset_attempts.lock().unwrap().is_empty());
    }
    rig.shutdown().await;
    let posts = vendor.calls.posts.lock().unwrap();
    assert_eq!(posts.len(), 2);
    assert_eq!(posts[0].0["chatgpt-account-id"], "ws-one");
    assert_eq!(posts[1].0["chatgpt-account-id"], "ws-two");
}

#[tokio::test]
async fn final_quota_refusal_can_recover_an_earlier_or_credits_held_seat() {
    for held in [false, true] {
        let vendor = Vendor::start(Expiry::None, 0).await;
        let rig = Rig::start(&vendor, false).await;
        let no_credits = if held { vec![MAIL] } else { vec![] };
        settings(
            &rig,
            json!({"codexNoCredits":no_credits,"codexAutoReset":[MAIL]}),
        );
        usage(&vendor, 0, if held { 100 } else { 10 }, 1);
        vendor.calls.first_usage.lock().unwrap().as_mut().unwrap()["credits"] = Value::Null;
        *vendor.calls.quota_refusals.lock().unwrap() = [usize::from(!held), 1];
        let reply = rig.turn_before_quota_deadline(&rig.key(None)).await;
        assert_eq!(reply.status(), 200, "held = {held}");
        rig.shutdown().await;
        let calls = vendor.calls.posts.lock().unwrap();
        let seats: Vec<_> = calls
            .iter()
            .map(|(h, _)| h["chatgpt-account-id"].to_str().unwrap())
            .collect();
        if held {
            assert_eq!(seats, ["ws-two", "ws-one"]);
        } else {
            assert_eq!(seats, ["ws-one", "ws-two", "ws-one"]);
        }
        assert_eq!(vendor.calls.reset_attempts.lock().unwrap()[0].0, "ws-one");
    }
}

#[tokio::test(start_paused = true)]
async fn the_worker_rechecks_expiring_cards_five_minutes_after_spending() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    settings(
        &rig,
        json!({"codexAutoReset":[MAIL],"codexAutoResetOnly":{(MAIL):"expiring"}}),
    );
    *vendor.calls.reset_card_remaining.lock().unwrap() = Some(80 * MINUTE);
    usage(&vendor, 100, 0, 1);
    step(3 * MINUTE).await;
    until(|| rig.home.path("codex-resets-used.json").is_file()).await;
    usage(&vendor, 10, 0, 1);
    *vendor.calls.reset_card_id.lock().unwrap() = Some("another-fixture-card");
    step(5 * MINUTE).await;
    until(|| vendor.calls.reset_cards.lock().unwrap().len() == 2).await;
    assert_eq!(vendor.calls.reset_attempts.lock().unwrap().len(), 1);
    tokio::time::resume();
    rig.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn maintenance_shutdown_releases_its_wait_for_oauth() {
    let vendor = Vendor::start(Expiry::Proactive, 0).await;
    let rig = Rig::start(&vendor, false).await;
    settings(&rig, json!({"codexWarmup":"week"}));
    idle_week(&vendor);
    let (mut entered, release) = vendor.pause_oauth();
    step(2 * MINUTE).await;
    until(|| entered.try_recv().is_ok()).await;
    let Rig {
        stop,
        task,
        usage_draining,
        home,
        ..
    } = rig;
    stop.send(()).unwrap();
    until(&usage_draining).await;
    release.send(()).unwrap();
    tokio::time::resume();
    timeout(Duration::from_secs(10), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    assert!(Rig::read_ledger(&home).is_empty());
}

#[tokio::test(start_paused = true)]
async fn sent_reset_timeout_remains_reserved_after_gateway_restart() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let rig = Rig::start(&vendor, false).await;
    settings(
        &rig,
        json!({"codexAutoReset":[MAIL],"codexAutoResetOnly":{(MAIL):"expiring"}}),
    );
    usage(&vendor, 10, 0, 1);
    let (mut entered, release) = RequestPause::arm(&vendor.calls.pause_reset);
    step(3 * MINUTE).await;
    until(|| entered.try_recv().is_ok()).await;
    {
        let posts = vendor.calls.reset_attempts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].0, "ws-one");
        assert_eq!(posts[0].1["credit_id"], "fixture-card");
        assert_eq!(posts[0].1["redeem_request_id"].as_str().unwrap().len(), 36);
    }
    step(Duration::from_secs(21)).await;
    tokio::time::resume();
    let home = rig.shutdown().await;
    let journal: Value =
        serde_json::from_slice(&fs::read(home.path("v2/codex-maintenance.json")).unwrap()).unwrap();
    assert_eq!(journal["resets"].as_array().unwrap().len(), 1);
    assert!(journal["resets"][0]["outcome"].is_null());
    *vendor.calls.reset_card_id.lock().unwrap() = Some("next-card");
    let rig = Rig::open(&vendor, home).await;
    settings(
        &rig,
        json!({"codexAutoReset":[MAIL, SECOND_USER],"codexAutoResetOnly":{(MAIL):"expiring",(SECOND_USER):"expiring"}}),
    );
    tokio::time::pause();
    step(3 * MINUTE).await;
    until(|| {
        vendor
            .calls
            .usage
            .lock()
            .unwrap()
            .iter()
            .any(|(seat, _)| seat == "ws-two")
    })
    .await;
    assert_eq!(vendor.calls.reset_cards.lock().unwrap().len(), 2);
    let _ = release.send(());
    step(5 * MINUTE).await;
    until(|| vendor.calls.reset_cards.lock().unwrap().len() == 3).await;
    assert_eq!(vendor.calls.reset_attempts.lock().unwrap().len(), 1);
    tokio::time::resume();
    assert!(rig.ledger().await.is_empty());
}
