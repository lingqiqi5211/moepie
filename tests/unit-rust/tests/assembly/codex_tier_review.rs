use super::*;

const COMPACT: &str = "/backend-api/codex/responses/compact";

fn note_tiers(vendor: &Vendor, token: &str, tiers: &[(&str, &str, &str)]) {
    let models: Vec<_> = tiers
        .iter()
        .map(|&(slug, seat, tier)| {
            json!({
                "slug":slug, "base_instructions":format!("fixture for {seat}"),
                "service_tiers": (!tier.is_empty()).then(|| [json!({"id":tier})])
            })
        })
        .collect();
    vendor
        .calls
        .models_for_token
        .lock()
        .unwrap()
        .insert(token.into(), json!({"models":models}));
}

fn set_group(home: &TestSandbox, affinity: &str, members: &[&str]) {
    let file = GroupFile::open(&home.path("v2/groups.json")).unwrap();
    file.replace(
        &file.snapshot().revision(),
        serde_json::from_value(json!({"groups":[
            {"id":"tier-normal", "routing":"order", "affinity":affinity, "members":members}
        ]}))
        .unwrap(),
    )
    .unwrap();
}

fn compact_response() -> Value {
    json!({"id":"compact_fixture", "status":"completed", "output":[
        {"type":"compaction", "encrypted_content":"fixture-checkpoint"}
    ], "usage":{"input_tokens":8, "output_tokens":2}})
}

fn no_tier() -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({"error":{"code":"unsupported_parameter",
        "param":"service_tier","message":"Unsupported parameter: 'service_tier'"}})),
    )
        .into_response()
}

#[tokio::test]
async fn native_compact_keeps_explicit_tier_and_ignores_ultra_preference() {
    let wire = Arc::new(Mutex::new(Vec::new()));
    let captured = wire.clone();
    let routes = Router::new().route(
        COMPACT,
        post(move |h: axum::http::HeaderMap, body: Bytes| async move {
            let seat = h["chatgpt-account-id"].to_str().unwrap().to_owned();
            let body = unpack_turn(h, body).await;
            captured.lock().unwrap().push((
                seat,
                body["service_tier"].as_str().unwrap_or_default().to_owned(),
            ));
            Json(compact_response())
        }),
    );
    let vendor = Vendor::with_routes(Expiry::None, 12, routes).await;
    *vendor.calls.tier_offers.lock().unwrap() = Some("ws-two".into());
    let home = Rig::prepare_home(&vendor, [80, 80], &[MODEL]);
    let case = TierRig::from_home(vendor, home).await;
    for agent in ["codex", "codex_cli_rs"] {
        case.pick(agent, DIRECT, ULTRA);
    }
    case.warm().await;
    case.expect_ok(case.request(
        &case.key,
        "codex_cli_rs/0.180.0",
        RESPONSES,
        &responses(MODEL, ""),
    ))
    .await;
    case.sent(&[("ws-two", ULTRA)]).await;
    for explicit in ["", ULTRA, FAST] {
        let reply = case
            .request(
                &case.key,
                "codex_cli_rs/0.180.0",
                COMPACT,
                &responses(MODEL, explicit),
            )
            .send()
            .await
            .unwrap();
        let status = reply.status();
        let body: Value = reply.json().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["output"][0]["encrypted_content"], "fixture-checkpoint");
        let route = case.last_route();
        assert_eq!(route.asked_tier, explicit);
        assert_eq!(route.tries[0].tier, explicit);
    }
    assert_eq!(
        *wire.lock().unwrap(),
        ["", ULTRA, FAST].map(|tier| ("ws-one".into(), tier.into()))
    );
    case.rig.shutdown().await;
}

#[tokio::test]
async fn compact_tier_refusal_does_not_remove_the_next_turns_explicit_tier() {
    let wire = Arc::new(Mutex::new(Vec::new()));
    let captured = wire.clone();
    let routes = Router::new().route(
        COMPACT,
        post(move |h, body| async move {
            let body = unpack_turn(h, body).await;
            let tier = body["service_tier"].as_str().unwrap_or_default();
            captured.lock().unwrap().push(tier.to_owned());
            if tier.is_empty() {
                Json(compact_response()).into_response()
            } else {
                no_tier()
            }
        }),
    );
    let vendor = Vendor::with_routes(Expiry::None, 12, routes).await;
    *vendor.calls.tier_offers.lock().unwrap() = Some("ws-two".into());
    let home = Rig::prepare_home(&vendor, [80, 80], &[MODEL]);
    let case = TierRig::from_home(vendor, home).await;
    case.warm().await;
    let reply = case
        .request(
            &case.key,
            "codex_cli_rs/0.180.0",
            COMPACT,
            &responses(MODEL, FAST),
        )
        .header("x-magpie-account", "codex@one")
        .send()
        .await
        .unwrap();
    let status = reply.status();
    reply.bytes().await.unwrap();
    assert_eq!(*wire.lock().unwrap(), [FAST]);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    case.expect_ok(
        case.request(
            &case.key,
            "codex_cli_rs/0.180.0",
            RESPONSES,
            &responses(MODEL, FAST),
        )
        .header("x-magpie-account", "codex@one"),
    )
    .await;
    case.sent(&[("ws-one", FAST)]).await;

    *case.vendor.calls.reject_field.lock().unwrap() = Some("service_tier");
    case.expect_ok(
        case.request(
            &case.key,
            "codex_cli_rs/0.180.0",
            RESPONSES,
            &responses(MODEL, FAST),
        )
        .header("x-magpie-account", "codex@one"),
    )
    .await;
    case.sent(&[("ws-one", FAST), ("ws-one", "")]).await;
    let compact = case
        .request(
            &case.key,
            "codex_cli_rs/0.180.0",
            COMPACT,
            &responses(MODEL, FAST),
        )
        .header("x-magpie-account", "codex@one")
        .send()
        .await
        .unwrap();
    assert_eq!(compact.status(), StatusCode::BAD_REQUEST);
    compact.bytes().await.unwrap();
    assert_eq!(*wire.lock().unwrap(), [FAST, FAST]);
    case.rig.shutdown().await;
}

async fn affinity_rig(affinity: &str, members: &[&str]) -> TierRig {
    let vendor = Vendor::start(Expiry::None, 12).await;
    note_tiers(
        &vendor,
        "Bearer stale-one",
        &[(MODEL, "ws-one", FAST), ("gpt-5.3-codex", "ws-one", FAST)],
    );
    note_tiers(
        &vendor,
        "Bearer second",
        &[(MODEL, "ws-two", ULTRA), ("gpt-5.3-codex", "ws-two", FAST)],
    );
    *vendor.calls.turn_override.lock().unwrap() = Some(Arc::new(|_, _| {
        Box::pin(async {
            Some(
                (
                    [("content-type", "text/event-stream")],
                    ANSWER.replace("\"cached_tokens\":3", "\"cached_tokens\":2048"),
                )
                    .into_response(),
            )
        })
    }));
    let home = Rig::prepare_home(&vendor, [0, 0], &[MODEL, "gpt-5.3-codex"]);
    set_group(&home, affinity, members);
    let case = TierRig::from_home(vendor, home).await;
    case.warm().await;
    case
}

fn thread_turn(case: &TierRig, tier: &str) -> reqwest::RequestBuilder {
    case.request(
        &case.key,
        "codex_cli_rs/0.180.0",
        "/v1/responses",
        &responses("group/tier-normal", tier),
    )
    .header("session_id", "synthetic-affinity")
}

#[tokio::test]
async fn non_strict_affinity_can_choose_ultra_but_strict_keeps_the_login() {
    for (mode, expected) in [
        ("", ("ws-two", ULTRA)),
        ("session", ("ws-two", ULTRA)),
        ("strict", ("ws-one", FAST)),
    ] {
        let case = affinity_rig(mode, &[DIRECT]).await;
        case.expect_ok(thread_turn(&case, "")).await;
        case.sent(&[("ws-one", "")]).await;
        case.expect_ok(thread_turn(&case, ULTRA)).await;
        case.sent(&[expected]).await;
        case.rig.shutdown().await;
    }
}

#[tokio::test]
async fn cache_affinity_of_the_failed_group_member_does_not_bind_the_next_member() {
    let case = affinity_rig("", &[OTHER, DIRECT]).await;
    case.expect_ok(thread_turn(&case, "")).await;
    case.sent(&[("ws-one", "")]).await;
    *case.vendor.calls.turn_override.lock().unwrap() = Some(Arc::new(|_, body| {
        Box::pin(async move {
            (body["model"] == "gpt-5.3-codex").then(|| {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error":{"code":"model_not_found","message":"model not found"}})),
                )
                    .into_response()
            })
        })
    }));
    case.expect_ok(thread_turn(&case, ULTRA)).await;
    let route = case.last_route();
    let posts = case.turns().await;
    assert_eq!(posts.first().unwrap().0, "ws-one", "{posts:?}");
    assert_eq!(
        posts.last().unwrap(),
        &("ws-two".into(), "Bearer second".into(), ULTRA.into()),
        "{posts:?}"
    );
    assert_eq!(route.tries.last().unwrap().model, DIRECT);
    case.rig.shutdown().await;
}

#[tokio::test]
async fn ultra_does_not_promote_the_only_seat_using_paid_credits() {
    let vendor = Vendor::start(Expiry::None, 12).await;
    *vendor.calls.tier_offers.lock().unwrap() = Some("ws-one".into());
    let home = Rig::prepare_home(&vendor, [0, 0], &[MODEL]);
    fs::write(
        home.path("settings.json"),
        json!({"codexCreditsLast":[MAIL]}).to_string(),
    )
    .unwrap();
    let case = TierRig::from_home(vendor, home).await;
    case.warm().await;
    *case.vendor.calls.first_usage.lock().unwrap() = Some(json!({
        "plan_type":"team", "credits":{"has_credits":true,"balance":"10"},
        "rate_limit":{"primary_window":{"used_percent":100,"limit_window_seconds":18000,"reset_after_seconds":3600},
            "secondary_window":{"used_percent":100,"limit_window_seconds":604800,"reset_after_seconds":86400}}
    }));
    let at = case.rig.control.address().unwrap();
    let reading: Value = case
        .rig
        .client
        .post(format!("http://{at}/v1/magpie/quotas/refresh"))
        .query(&[("provider", "codex"), ("user", MAIL)])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        reading["data"][0]["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|window| window["used"] == 100.0),
        "{reading}"
    );
    let turn = |tier| case.request(&case.key, "omp", "/v1/responses", &responses(DIRECT, tier));
    case.expect_ok(turn(FAST)).await;
    case.sent(&[("ws-two", FAST)]).await;
    case.expect_ok(turn(ULTRA)).await;
    case.sent(&[("ws-two", FAST)]).await;
    case.rig.shutdown().await;
}

#[tokio::test]
async fn non_gpt_alias_uses_its_remapped_slug_but_preserves_legacy_picker_modes() {
    const ALIAS: &str = "codex/luna";
    const SLUG: &str = "gpt-wire-luna";
    let vendor = Vendor::start(Expiry::None, 12).await;
    note_tiers(
        &vendor,
        "Bearer stale-one",
        &[(MODEL, "ws-one", FAST), (SLUG, "ws-one", FAST)],
    );
    note_tiers(
        &vendor,
        "Bearer second",
        &[(MODEL, "ws-two", FAST), (SLUG, "ws-two", ULTRA)],
    );
    let home = Rig::prepare_home(&vendor, [0, 0], &[MODEL, "luna"]);
    let file = GatewayFile::open(home.home()).unwrap();
    let before = file.snapshot();
    let mut settings = before.settings.clone();
    settings
        .preferences
        .model_ids
        .insert(ALIAS.into(), MODEL.into());
    settings
        .preferences
        .model_wires
        .insert(ALIAS.into(), SLUG.into());
    file.replace(&before.revision(), settings).unwrap();
    let case = TierRig::from_home(vendor, home).await;
    let frame = case.rig.runtime.pin();
    assert_eq!(
        frame.generation.settings.preferences.model_wires[ALIAS],
        SLUG
    );
    assert_eq!(
        frame
            .generation
            .groups
            .lookup(ALIAS)
            .map(|e| e.upstream.as_str()),
        Some(SLUG)
    );
    let key = case
        .rig
        .control
        .keys()
        .issue(
            None,
            Issue {
                models: vec![ALIAS.into()],
                ttl: MIN_TTL,
                ..Default::default()
            },
            SystemClock.now(),
        )
        .unwrap();
    let turn = |tier| case.request(&key, "omp", "/v1/responses", &responses(ALIAS, tier));
    case.pick("omp", ALIAS, ULTRA);
    for pin in ["one", "two"] {
        case.expect_ok(turn(FAST).header("x-magpie-account", format!("codex@{pin}")))
            .await;
    }
    let warm = std::mem::take(&mut *case.vendor.calls.posts.lock().unwrap());
    assert_eq!(warm.len(), 2);
    for ((headers, bytes), seat) in warm.into_iter().zip(["ws-one", "ws-two"]) {
        assert_eq!(headers["chatgpt-account-id"], seat);
        let body = unpack_turn(headers, bytes).await;
        assert_eq!(body["model"], SLUG);
        assert_eq!(body["service_tier"], FAST);
    }
    for (asked, seat, sent) in [("", "ws-one", ""), (ULTRA, "ws-two", ULTRA)] {
        case.expect_ok(turn(asked)).await;
        let [(headers, body)]: [(axum::http::HeaderMap, Bytes); 1] =
            std::mem::take(&mut *case.vendor.calls.posts.lock().unwrap())
                .try_into()
                .unwrap();
        assert_eq!(headers["chatgpt-account-id"], seat);
        let body = unpack_turn(headers, body).await;
        assert_eq!(body["model"], SLUG);
        assert_eq!(body["instructions"], format!("fixture for {seat}"));
        assert_eq!(body["service_tier"].as_str().unwrap_or_default(), sent);
    }
    case.rig.shutdown().await;
}

fn add_seats(home: &TestSandbox, added: &[&str]) {
    let path = home.path("logins.json");
    let mut rows: Vec<Value> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for (index, id) in added.iter().enumerate() {
        rows.insert(index + 1, json!({
            "id":id, "user":format!("{id}@example.invalid"), "agent":"codex", "on":true,
            "auth":{"auth_mode":"chatgpt","tokens":{"id_token":TEAM,"account_id":format!("ws-{id}"),
                "access_token":id,"refresh_token":format!("rotate-{id}")}}
        }));
    }
    for (index, row) in rows.iter_mut().enumerate() {
        row["order"] = (index + 1).into();
    }
    fs::write(path, serde_json::to_vec(&rows).unwrap()).unwrap();
}

fn quota_rejection() -> Response {
    (
        StatusCode::TOO_MANY_REQUESTS,
        [("retry-after", "120")],
        Json(json!({
            "error":{"type":"usage_limit_reached","message":"synthetic quota"}
        })),
    )
        .into_response()
}

#[tokio::test]
async fn a_peer_cooled_after_planning_does_not_move_ahead_of_the_original_seat() {
    let vendor = Vendor::start(Expiry::None, 12).await;
    for (token, seat, tier) in [
        ("Bearer stale-one", "ws-one", ""),
        ("Bearer plain", "ws-plain", FAST),
        ("Bearer middle", "ws-middle", ""),
        ("Bearer second", "ws-two", ULTRA),
    ] {
        note_tiers(&vendor, token, &[(MODEL, seat, tier)]);
    }
    let home = Rig::prepare_home(&vendor, [0, 0], &[MODEL]);
    add_seats(&home, &["plain", "middle"]);
    let case = TierRig::from_home(vendor, home).await;
    case.warm_seats(&["one", "plain", "middle", "two"]).await;
    let pause = Arc::new(Mutex::new(None));
    let (entered, resume) = RequestPause::arm(&pause);
    *case.vendor.calls.turn_override.lock().unwrap() = Some(Arc::new(move |seat, _| {
        let pause = pause.clone();
        Box::pin(async move {
            if seat == "ws-one" {
                RequestPause::wait(&pause).await;
            }
            matches!(seat.as_str(), "ws-one" | "ws-two").then(quota_rejection)
        })
    }));
    let ask = responses(DIRECT, ULTRA);
    let pending = case.request(&case.key, "omp", "/v1/responses", &ask);
    let task = tokio::spawn(pending.send());
    timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    let cooled = case
        .request(&case.key, "omp", "/v1/responses", &ask)
        .header("x-magpie-account", "codex@two")
        .send()
        .await
        .unwrap();
    assert_eq!(cooled.status(), StatusCode::TOO_MANY_REQUESTS);
    cooled.bytes().await.unwrap();
    resume.send(()).unwrap();
    let reply = task.await.unwrap().unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    reply.bytes().await.unwrap();
    assert_eq!(
        case.turns().await,
        [
            ("ws-one".into(), "Bearer stale-one".into(), ULTRA.into()),
            ("ws-two".into(), "Bearer second".into(), ULTRA.into()),
            ("ws-plain".into(), "Bearer plain".into(), FAST.into()),
        ]
    );
    case.rig.shutdown().await;
}

#[tokio::test]
async fn manually_uppercase_preferences_do_not_match_the_normalized_agent() {
    let case = TierRig::start(Some("ws-two")).await;
    case.pick("OMP", DIRECT, ULTRA);
    case.warm().await;
    let turn = || case.request(&case.key, "omp", "/v1/responses", &responses(DIRECT, ""));
    case.expect_ok(turn()).await;
    case.sent(&[("ws-one", "")]).await;
    case.pick("omp", DIRECT, ULTRA);
    case.warm().await;
    case.expect_ok(turn()).await;
    case.sent(&[("ws-two", ULTRA)]).await;
    case.rig.shutdown().await;
}
