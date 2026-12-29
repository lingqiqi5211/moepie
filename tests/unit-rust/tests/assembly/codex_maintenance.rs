//! The normal listener owns the maintenance worker. Its only vendor is loopback.
use super::*;

const MINUTE: Duration = Duration::from_secs(60);

pub(super) fn reset_routes(calls: &Arc<Calls>) -> Router {
    let (cards, resets) = (calls.clone(), calls.clone());
    Router::new()
        .route("/backend-api/wham/rate-limit-reset-credits", get(move |headers: axum::http::HeaderMap| async move {
            let seat = headers["chatgpt-account-id"].to_str().unwrap().to_owned();
            cards.reset_cards.lock().unwrap().push(seat);
            let expiry = SystemClock.now().checked_add(15 * MINUTE).unwrap();
            let card = cards.reset_card_id.lock().unwrap().unwrap_or("fixture-card");
            Json(json!({"credits":[{"id":card,"status":"available","expires_at":expiry.to_string()}]}))
        }))
        .route("/backend-api/wham/rate-limit-reset-credits/consume", post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
            let seat = headers["chatgpt-account-id"].to_str().unwrap().to_owned();
            resets.reset_attempts.lock().unwrap().push((seat, body));
            RequestPause::wait(&resets.pause_reset).await;
            Json(json!({"code":"reset"}))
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
    assert_eq!(vendor.calls.reset_attempts.lock().unwrap().len(), 1);
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].provider_account, MAIL);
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
