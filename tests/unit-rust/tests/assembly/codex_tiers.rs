use super::*;
#[path = "codex_tier_review.rs"]
mod review;
use moepie_core::gateway_settings::GatewayFile;

const FAST: &str = "priority";
const ULTRA: &str = "ultrafast";

async fn run(offer: &str, pick: &str, asked: &str, exhaust: bool, agent: &str) -> Vec<String> {
    let mut vendor = Vendor::start(Expiry::None, 12).await;
    *vendor.calls.tier_offers.lock().unwrap() = Some(offer.to_owned());
    let home = Rig::prepare_home(&vendor, [0, 0], &[MODEL]);
    let path = GatewayFile::path(home.home());
    let mut settings: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let model = format!("codex/{MODEL}");
    if !pick.is_empty() {
        settings["settings"]["preferences"]["fastPicks"]["omp"] = json!([model]);
        if pick == ULTRA {
            settings["settings"]["preferences"]["ultraPicks"]["omp"] = json!([model]);
        }
        fs::write(&path, settings.to_string()).unwrap();
        let prefs = &GatewayFile::open(home.home())
            .unwrap()
            .snapshot()
            .settings
            .preferences;
        assert_eq!(prefs.fast_picks["omp"], [model.as_str()]);
        assert_eq!(prefs.ultra_picks.contains_key("omp"), pick == ULTRA);
    }
    let rig = Rig::open(&vendor, home).await;
    let key = rig.key(None);
    for seat in ["one", "two"] {
        let res = rig
            .turn(&key, Some(seat), true)
            .await
            .error_for_status()
            .unwrap();
        assert!(res.text().await.unwrap().contains("response.completed"));
    }
    let models: Vec<_> = vendor
        .calls
        .models
        .lock()
        .unwrap()
        .iter()
        .map(|(seat, _)| seat.clone())
        .collect();
    assert_eq!(models, ["ws-one", "ws-two"]);
    vendor.calls.posts.lock().unwrap().clear();
    if exhaust {
        *vendor.calls.quota_refusals.lock().unwrap() = [0, 1];
    }
    let mut body = json!({"model":model,"input":"synthetic tier","stream":true});
    if !asked.is_empty() {
        body["service_tier"] = asked.into();
    }
    let at = rig.control.address().unwrap();
    assert!(at.ip().is_loopback() && !matches!(at.port(), 3425 | 3430));
    let req = rig
        .client
        .post(format!("http://{at}/v1/responses"))
        .header("x-magpie-agent", agent)
        .header("x-magpie-page-port", "1")
        .header("user-agent", agent)
        .bearer_auth(key.secret())
        .json(&body);
    let response = req.send().await.unwrap();
    let status = response.status();
    let payload = response.text().await.unwrap();
    let rows = rig.ledger().await;
    let posts = vendor.calls.posts.lock().unwrap().clone();
    vendor.task.abort();
    assert!((&mut vendor.task).await.unwrap_err().is_cancelled());
    assert_eq!(status, 200, "{payload}");
    assert!(payload.contains("response.completed"), "{payload}");
    let reader = moepie_gateway::body::Reader::new(Room::new(1 << 20, 4 << 20), 1 << 20);
    let mut attempts = vec![];
    for (mut headers, bytes) in posts {
        let seat = headers["chatgpt-account-id"].to_str().unwrap().to_owned();
        let body = reader
            .read(&mut headers, axum::body::Body::from(bytes))
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["instructions"], format!("fixture for {seat}"));
        attempts.push(format!(
            "{seat}:{}",
            value["service_tier"].as_str().unwrap_or_default()
        ));
    }
    let recorded: Vec<_> = rows
        .iter()
        .map(|row| (&row.agent, &row.tier_asked, &row.tier_sent))
        .collect();
    assert!(rows.iter().any(|r| r.agent == agent), "{recorded:?}");
    attempts
}

#[tokio::test]
async fn second_only() {
    assert_eq!(
        run("ws-two", "", ULTRA, false, "omp").await,
        ["ws-two:ultrafast"]
    );
}
#[tokio::test]
async fn priority_order_control() {
    assert_eq!(
        run("ws-two", "", FAST, false, "omp").await,
        ["ws-one:priority"]
    );
}
#[tokio::test]
async fn first_eligible_control() {
    assert_eq!(
        run("ws-one", "", ULTRA, false, "omp").await,
        ["ws-one:ultrafast"]
    );
}
#[tokio::test]
async fn no_eligible_account() {
    assert_eq!(run("", "", ULTRA, false, "omp").await, ["ws-one:priority"]);
}
#[tokio::test]
async fn exhausted_eligible_account() {
    assert_eq!(
        run("ws-two", "", ULTRA, true, "omp").await,
        ["ws-two:ultrafast", "ws-one:priority"]
    );
}
#[tokio::test]
async fn fast_preference() {
    assert_eq!(
        run("ws-two", FAST, "", false, "omp").await,
        ["ws-one:priority"]
    );
}
#[tokio::test]
async fn ultra_preference() {
    assert_eq!(
        run("ws-two", ULTRA, "", false, "omp").await,
        ["ws-two:ultrafast"]
    );
}
#[tokio::test]
async fn other_agent_control() {
    assert_eq!(
        run("ws-two", ULTRA, "", false, "opencode").await,
        ["ws-one:"]
    );
}

use moepie_core::routes::groups::GroupFile;
use moepie_gateway::trace::{Origin, Reader as TraceReader, SessionRoute};

const DIRECT: &str = "codex/gpt-5.4";
const OTHER: &str = "codex/gpt-5.3-codex";

struct TierRig {
    vendor: Vendor,
    rig: Rig,
    key: access::Credential,
}

impl TierRig {
    async fn start(offer: Option<&str>) -> Self {
        let vendor = Vendor::start(Expiry::None, 12).await;
        *vendor.calls.tier_offers.lock().unwrap() = offer.map(str::to_owned);
        Self::open(vendor, false).await
    }

    async fn open(vendor: Vendor, group: bool) -> Self {
        let home = Rig::prepare_home(&vendor, [0, 0], &[MODEL, "gpt-5.3-codex"]);
        if group {
            let file = GroupFile::open(&home.path("v2/groups.json")).unwrap();
            file.replace(
                &file.snapshot().revision(),
                serde_json::from_value(json!({"groups":[
                    {"id":"tier-normal", "routing":"order", "members":[DIRECT]},
                    {"id":"tier-fast", "routing":"order", "members":[DIRECT], "fast":[DIRECT]}
                ]}))
                .unwrap(),
            )
            .unwrap();
        }
        Self::from_home(vendor, home).await
    }

    async fn from_home(vendor: Vendor, home: TestSandbox) -> Self {
        let rig = Rig::open(&vendor, home).await;
        let key = rig
            .control
            .keys()
            .issue(
                None,
                Issue {
                    name: "synthetic-tier".into(),
                    ttl: MIN_TTL,
                    models: vec![
                        DIRECT.into(),
                        OTHER.into(),
                        "group/tier-normal".into(),
                        "group/tier-fast".into(),
                    ],
                    ..Default::default()
                },
                SystemClock.now(),
            )
            .unwrap();
        Self { vendor, rig, key }
    }

    async fn warm(&self) {
        self.warm_seats(&["one", "two"]).await;
    }

    async fn warm_seats(&self, seats: &[&str]) {
        for seat in seats {
            let res = self
                .rig
                .turn(&self.key, Some(seat), true)
                .await
                .error_for_status()
                .unwrap();
            assert!(res.text().await.unwrap().contains("response.completed"));
        }
        self.vendor.calls.posts.lock().unwrap().clear();
    }

    fn pick(&self, agent: &str, model: &str, value: &str) {
        let file = GatewayFile::open(self.rig.home.home()).unwrap();
        let old = file.snapshot();
        let mut next = old.settings.clone();
        let prefs = &mut next.preferences;
        for (picks, enabled) in [
            (&mut prefs.fast_picks, !value.is_empty()),
            (&mut prefs.ultra_picks, value == ULTRA),
        ] {
            let models = picks.entry(agent.to_owned()).or_default();
            models.retain(|id| id != model);
            if enabled {
                models.push(model.to_owned());
            }
        }
        file.replace(&old.revision(), next).unwrap();
        self.rig.runtime.reload().unwrap();
        let frame = self.rig.runtime.pin();
        let prefs = &frame.generation.settings.preferences;
        assert_eq!(
            prefs.fast_picks[agent].iter().any(|id| id == model),
            !value.is_empty()
        );
        assert_eq!(
            prefs.ultra_picks[agent].iter().any(|id| id == model),
            value == ULTRA
        );
    }

    fn request(
        &self,
        key: &access::Credential,
        agent: &str,
        path: &str,
        body: &Value,
    ) -> reqwest::RequestBuilder {
        let at = self.rig.control.address().unwrap();
        assert!(at.ip().is_loopback() && !matches!(at.port(), 1455 | 3425 | 3430));
        self.rig
            .client
            .post(format!("http://{at}{path}"))
            .header("x-magpie-agent", agent)
            .header("x-magpie-page-port", "1")
            .header("user-agent", agent)
            .bearer_auth(key.secret())
            .json(body)
    }

    async fn expect_ok(&self, req: reqwest::RequestBuilder) {
        let reply = req.send().await.unwrap();
        let status = reply.status();
        let body = reply.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body} {:?}", self.last_route());
        assert!(body.contains("ok"), "{body}");
    }

    async fn turns(&self) -> Vec<(String, String, String)> {
        let posts = std::mem::take(&mut *self.vendor.calls.posts.lock().unwrap());
        let reader = moepie_gateway::body::Reader::new(Room::new(1 << 20, 4 << 20), 1 << 20);
        let mut out = Vec::new();
        for (mut headers, bytes) in posts {
            let seat = headers["chatgpt-account-id"].to_str().unwrap().to_owned();
            let token = headers["authorization"].to_str().unwrap().to_owned();
            let body = reader
                .read(&mut headers, axum::body::Body::from(bytes))
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["instructions"], format!("fixture for {seat}"));
            out.push((
                seat,
                token,
                body["service_tier"].as_str().unwrap_or_default().to_owned(),
            ));
        }
        out
    }

    async fn sent(&self, expected: &[(&str, &str)]) {
        let posts = self.turns().await;
        let tiers: Vec<_> = posts
            .iter()
            .map(|(seat, _, tier)| (seat.as_str(), tier.as_str()))
            .collect();
        assert_eq!(tiers, expected, "route {:?}", self.last_route());
        for (seat, token, _) in posts {
            assert_eq!(
                token,
                if seat == "ws-two" {
                    "Bearer second"
                } else {
                    "Bearer stale-one"
                }
            );
        }
    }

    fn last_route(&self) -> SessionRoute {
        let reader = TraceReader {
            origin: Origin::Local,
            who: None,
        };
        let snap = self.rig.trace.snapshot(reader, 0).unwrap();
        let route = snap.routes.last().unwrap();
        assert!(route.done);
        SessionRoute::from(route)
    }
}

fn responses(model: &str, tier: &str) -> Value {
    let mut body = json!({"model":model,"input":"synthetic tier","stream":true});
    if !tier.is_empty() {
        body["service_tier"] = tier.into();
    }
    body
}

fn messages(tier: &str) -> Value {
    let mut body =
        json!({"model":DIRECT,"max_tokens":64,"messages":[{"role":"user","content":"ping"}]});
    if !tier.is_empty() {
        body["speed"] = tier.into();
    }
    body
}

fn chat(tier: &str) -> Value {
    let mut body = json!({"model":DIRECT,"messages":[{"role":"user","content":"ping"}]});
    if !tier.is_empty() {
        body["service_tier"] = tier.into();
    }
    body
}

#[tokio::test]
async fn native_codex_and_responses_prefer_the_second_seat_only_for_ultra() {
    let case = TierRig::start(Some("ws-two")).await;
    case.warm().await;
    for (path, model, tier, seat) in [
        (RESPONSES, MODEL, ULTRA, "ws-two"),
        (RESPONSES, MODEL, FAST, "ws-one"),
        ("/v1/responses", DIRECT, ULTRA, "ws-two"),
    ] {
        case.expect_ok(case.request(
            &case.key,
            "codex_cli_rs/0.180.0",
            path,
            &responses(model, tier),
        ))
        .await;
        case.sent(&[(seat, tier)]).await;
    }
    *case.vendor.calls.quota_refusals.lock().unwrap() = [0, 1];
    case.expect_ok(case.request(
        &case.key,
        "codex_cli_rs/0.180.0",
        RESPONSES,
        &responses(MODEL, ULTRA),
    ))
    .await;
    case.sent(&[("ws-two", ULTRA), ("ws-one", FAST)]).await;
    case.rig.shutdown().await;
}

#[tokio::test]
async fn fast_pick_preserves_an_explicit_ultra_in_responses_and_chat() {
    let case = TierRig::start(Some("ws-two")).await;
    case.pick("omp", DIRECT, FAST);
    case.warm().await;
    for (path, body) in [
        ("/v1/responses", responses(DIRECT, ULTRA)),
        ("/v1/chat/completions", chat(ULTRA)),
    ] {
        case.expect_ok(case.request(&case.key, "omp", path, &body))
            .await;
        case.sent(&[("ws-two", ULTRA)]).await;
        assert_eq!(case.last_route().tries[0].tier, ULTRA);
    }
    case.expect_ok(case.request(&case.key, "omp", "/v1/responses", &responses(DIRECT, "")))
        .await;
    case.sent(&[("ws-one", FAST)]).await;
    assert_eq!(case.last_route().tries[0].tier, FAST);
    *case.vendor.calls.quota_refusals.lock().unwrap() = [0, 1];
    case.expect_ok(case.request(&case.key, "omp", "/v1/responses", &responses(DIRECT, ULTRA)))
        .await;
    case.sent(&[("ws-two", ULTRA), ("ws-one", FAST)]).await;
    case.rig.shutdown().await;
}

#[tokio::test]
async fn codex_fast_for_claude_and_opencode_and_messages_speed() {
    let case = TierRig::start(Some("ws-two")).await;
    case.warm().await;
    for (agent, path, body) in [
        ("claude", "/v1/messages", messages("")),
        ("opencode", "/v1/chat/completions", chat("")),
    ] {
        case.expect_ok(case.request(&case.key, agent, path, &body))
            .await;
        case.sent(&[("ws-one", "")]).await;
        case.pick(agent, DIRECT, FAST);
        case.expect_ok(case.request(&case.key, agent, path, &body))
            .await;
        case.sent(&[("ws-one", FAST)]).await;
        assert_eq!(case.last_route().tries[0].tier, FAST);
    }
    case.expect_ok(case.request(
        &case.key,
        "claude-desktop",
        "/v1/messages",
        &messages("fast"),
    ))
    .await;
    case.sent(&[("ws-one", FAST)]).await;
    assert_eq!(case.last_route().asked_tier, "fast");
    case.rig.shutdown().await;
}

#[tokio::test]
async fn ultra_pick_crosses_protocols_and_can_switch_back_or_off() {
    let case = TierRig::start(Some("ws-two")).await;
    case.warm().await;
    for (agent, path, body) in [
        ("omp", "/v1/responses", responses(DIRECT, "")),
        ("opencode", "/v1/chat/completions", chat("")),
        ("claude", "/v1/messages", messages("")),
    ] {
        case.pick(agent, DIRECT, ULTRA);
        case.warm().await;
        case.expect_ok(case.request(&case.key, agent, path, &body))
            .await;
        case.sent(&[("ws-two", ULTRA)]).await;
        assert_eq!(case.last_route().tries[0].tier, ULTRA);
        if agent == "omp" {
            case.expect_ok(case.request(&case.key, "opencode", path, &body))
                .await;
            case.sent(&[("ws-one", "")]).await;
        }
        case.pick(agent, DIRECT, FAST);
        case.expect_ok(case.request(&case.key, agent, path, &body))
            .await;
        case.sent(&[("ws-one", FAST)]).await;
        case.pick(agent, DIRECT, "");
        case.expect_ok(case.request(&case.key, agent, path, &body))
            .await;
        case.sent(&[("ws-one", "")]).await;
    }
    case.warm().await;
    case.expect_ok(case.request(&case.key, "cline", "/v1/chat/completions", &chat(ULTRA)))
        .await;
    case.sent(&[("ws-two", ULTRA)]).await;
    case.pick("omp", DIRECT, ULTRA);
    case.warm().await;
    *case.vendor.calls.quota_refusals.lock().unwrap() = [0, 1];
    case.expect_ok(case.request(&case.key, "omp", "/v1/responses", &responses(DIRECT, "")))
        .await;
    case.sent(&[("ws-two", ULTRA), ("ws-one", FAST)]).await;
    case.rig.shutdown().await;
}

#[tokio::test]
async fn records_asked_sent_and_reported_tiers_for_each_try() {
    let case = TierRig::start(Some("ws-two")).await;
    case.warm().await;
    let call = |tier| case.request(&case.key, "omp", "/v1/responses", &responses(DIRECT, tier));
    *case.vendor.calls.tier_reply.lock().unwrap() = TierReply::Echo;
    case.expect_ok(call(ULTRA)).await;
    case.sent(&[("ws-two", ULTRA)]).await;
    let route = case.last_route();
    assert_eq!(
        (route.tier.as_str(), route.tier_served.as_str()),
        (ULTRA, ULTRA)
    );
    let echoed = route.id;

    case.expect_ok(call("")).await;
    case.sent(&[("ws-one", "")]).await;
    let route = case.last_route();
    assert_eq!(
        (
            route.asked_tier.as_str(),
            route.tier.as_str(),
            route.tier_served.as_str()
        ),
        ("", "", "")
    );
    let defaulted = route.id;

    *case.vendor.calls.tier_reply.lock().unwrap() = TierReply::Report(ULTRA, FAST);
    case.expect_ok(call(ULTRA)).await;
    case.sent(&[("ws-two", ULTRA)]).await;
    let route = case.last_route();
    assert_eq!(
        (route.tier.as_str(), route.tier_served.as_str()),
        (ULTRA, FAST)
    );
    assert_eq!(route.tries[0].tier_served, FAST);
    let corrected = route.id;

    *case.vendor.calls.tier_reply.lock().unwrap() = TierReply::Report(ULTRA, "auto");
    case.expect_ok(call(ULTRA)).await;
    case.sent(&[("ws-two", ULTRA)]).await;
    assert_eq!(case.last_route().tier_served, "");
    let auto = case.last_route().id;

    *case.vendor.calls.tier_reply.lock().unwrap() = TierReply::Omit;
    *case.vendor.calls.quota_refusals.lock().unwrap() = [0, 1];
    case.expect_ok(call(ULTRA)).await;
    case.sent(&[("ws-two", ULTRA), ("ws-one", FAST)]).await;
    let route = case.last_route();
    let tiers: Vec<_> = route
        .tries
        .iter()
        .map(|t| (t.tier.as_str(), t.tier_served.as_str(), t.status))
        .collect();
    assert_eq!(tiers, [(ULTRA, "", 429), (FAST, "", 200)]);
    assert_eq!(
        (
            route.asked_tier.as_str(),
            route.tier.as_str(),
            route.tier_served.as_str()
        ),
        (ULTRA, FAST, "")
    );
    let exhausted = route.id;

    // The known Ultra seat now has a live quota hold. It is skipped before dispatch.
    case.expect_ok(call(ULTRA)).await;
    case.sent(&[("ws-one", FAST)]).await;
    assert_eq!(case.last_route().tries.len(), 1);

    let home = case.rig.shutdown().await;
    verify_tier_ledger(
        &home,
        exhausted,
        &[
            (exhausted, ULTRA, FAST, ""),
            (auto, ULTRA, ULTRA, ""),
            (echoed, ULTRA, ULTRA, ULTRA),
            (defaulted, "", "", ""),
            (corrected, ULTRA, ULTRA, FAST),
        ],
    );
}

fn verify_tier_ledger(home: &TestSandbox, exhausted: u64, expected: &[(u64, &str, &str, &str)]) {
    let db = SqliteLedger::open(&home.path("v2")).unwrap();
    let filter = |id| moepie_core::usage::Filter {
        route_id: Some(id as i64),
        ..Default::default()
    };
    for &(id, asked, sent, served) in expected {
        let mut rows = db.requests(&filter(id), &Default::default()).unwrap().items;
        assert_eq!(rows.len(), 1);
        let row = db.request(rows.remove(0).id).unwrap().unwrap().record;
        assert_eq!(
            (
                row.tier_asked.as_str(),
                row.tier_sent.as_str(),
                row.tier_served.as_str()
            ),
            (asked, sent, served)
        );
        if id == exhausted {
            let attempts: Vec<_> = row
                .attempts
                .iter()
                .map(|a| (a.tier_sent.as_str(), a.tier_served.as_str(), a.status))
                .collect();
            assert_eq!(attempts, [(ULTRA, "", Some(429)), (FAST, "", Some(200))]);
        } else {
            assert_eq!(row.attempts.len(), 1);
            assert_eq!(
                (
                    row.attempts[0].tier_sent.as_str(),
                    row.attempts[0].tier_served.as_str()
                ),
                (sent, served)
            );
        }
    }
    let mut csv = Vec::new();
    db.write_csv(&filter(exhausted), &mut csv).unwrap();
    let csv = String::from_utf8(csv).unwrap();
    let lines: Vec<_> = csv.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].ends_with(",tier_asked,tier_sent,tier_served,upstream_stop,credits"));
    assert!(lines[1].contains(",ultrafast,priority,,"), "{csv}");
    db.close().unwrap();
}

#[tokio::test]
async fn group_fast_is_independent_of_exact_agent_and_model_picks() {
    let vendor = Vendor::start(Expiry::None, 12).await;
    *vendor.calls.tier_offers.lock().unwrap() = Some("ws-two".into());
    let case = TierRig::open(vendor, true).await;
    case.pick("omp", OTHER, ULTRA);
    case.warm().await;
    let request = |agent, model, tier| {
        case.request(&case.key, agent, "/v1/responses", &responses(model, tier))
    };
    case.expect_ok(request("OMP", DIRECT, "")).await;
    case.sent(&[("ws-one", "")]).await;
    case.pick("omp", DIRECT, ULTRA);
    case.warm().await;
    for (agent, model, asked, seat, sent) in [
        ("OMP", DIRECT, "", "ws-two", ULTRA),
        ("omp", "group/tier-normal", "", "ws-one", ""),
        ("omp", "group/tier-fast", "", "ws-one", FAST),
        ("opencode", "group/tier-fast", "", "ws-one", FAST),
        ("omp", "group/tier-fast", ULTRA, "ws-two", ULTRA),
    ] {
        case.expect_ok(request(agent, model, asked)).await;
        case.sent(&[(seat, sent)]).await;
    }
    case.rig.shutdown().await;
}

#[tokio::test]
async fn unsupported_and_unknown_capabilities_are_distinct_for_the_target() {
    let case = TierRig::start(None).await;
    let offerings = |other: &str| {
        json!({"models":[
            {"slug":MODEL,"base_instructions":"fixture for ws-one","service_tiers":[]},
            {"slug":other,"service_tiers":[{"id":"ultrafast"}]}
        ]})
    };
    // An advertised tier on another model makes an empty target list known.
    case.vendor
        .calls
        .models_for_token
        .lock()
        .unwrap()
        .insert("Bearer stale-one".into(), offerings("different-model"));
    case.warm().await;
    let ask = responses(DIRECT, ULTRA);
    case.expect_ok(case.request(&case.key, "omp", "/v1/responses", &ask))
        .await;
    case.sent(&[("ws-one", FAST)]).await;
    // With a fresh credential and a tierless listing, unknown keeps Ultra.
    case.rig
        .edit_home_credential(|t| t["access_token"] = "no-tiers".into());
    case.expect_ok(case.request(&case.key, "omp", "/v1/responses", &ask))
        .await;
    assert_eq!(
        case.turns().await,
        [("ws-one".into(), "Bearer no-tiers".into(), ULTRA.into())]
    );
    case.rig.shutdown().await;
}

#[tokio::test]
async fn an_unknown_middle_seat_keeps_its_place_before_an_advertised_ultra_seat() {
    let vendor = Vendor::start(Expiry::None, 12).await;
    *vendor.calls.tier_offers.lock().unwrap() = Some("ws-two".into());
    vendor.calls.models_for_token.lock().unwrap().insert(
        "Bearer middle".into(),
        json!({"models":[{"slug":MODEL,"base_instructions":"fixture for ws-middle"}]}),
    );
    let home = Rig::prepare_home(&vendor, [0, 0], &[MODEL]);
    let path = home.path("logins.json");
    let mut rows: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    rows.as_array_mut().unwrap().insert(1, json!({
        "id":"middle","user":"b@example.invalid","agent":"codex","on":true,
        "auth":{"auth_mode":"chatgpt","tokens":{"id_token":TEAM,"account_id":"ws-middle","access_token":"middle","refresh_token":"rotate-middle"}}
    }));
    for (at, row) in rows.as_array_mut().unwrap().iter_mut().enumerate() {
        row["order"] = (at + 1).into();
    }
    fs::write(path, rows.to_string()).unwrap();
    let case = TierRig::from_home(vendor, home).await;
    case.warm_seats(&["one", "middle", "two"]).await;
    case.expect_ok(case.request(&case.key, "omp", "/v1/responses", &responses(DIRECT, ULTRA)))
        .await;
    assert_eq!(
        case.turns().await,
        [("ws-middle".into(), "Bearer middle".into(), ULTRA.into())]
    );
    case.rig.shutdown().await;
}

#[tokio::test]
async fn explicit_pin_and_account_restricted_key_stay_on_the_granted_seat() {
    let case = TierRig::start(Some("ws-two")).await;
    case.warm().await;
    let limited = case.rig.key(Some("one"));
    let ask = responses(DIRECT, ULTRA);
    let pinned = || {
        case.request(&case.key, "omp", "/v1/responses", &ask)
            .header("x-magpie-account", "codex@one")
    };
    let restricted = || case.request(&limited, "omp", "/v1/responses", &ask);
    case.expect_ok(pinned()).await;
    case.sent(&[("ws-one", FAST)]).await;
    case.expect_ok(restricted()).await;
    case.sent(&[("ws-one", FAST)]).await;
    *case.vendor.calls.quota_refusals.lock().unwrap() = [1, 0];
    let reply = pinned().send().await.unwrap();
    assert_eq!(reply.status(), StatusCode::TOO_MANY_REQUESTS);
    reply.bytes().await.unwrap();
    case.sent(&[("ws-one", FAST)]).await;
    let reply = restricted()
        .header("x-magpie-account", "codex@two")
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), StatusCode::NOT_FOUND);
    let body = reply.text().await.unwrap();
    assert!(
        !body.contains("ws-two") && !body.contains(SECOND_USER),
        "{body}"
    );
    case.sent(&[]).await;
    case.rig.shutdown().await;
}

fn model_offer(tier: &str) -> Value {
    json!({"models":[{"slug":MODEL,"base_instructions":"fixture for ws-one","service_tiers":[{"id":tier}]}]})
}

#[tokio::test]
async fn a_same_seat_re_sign_uses_its_new_tier_and_keeps_a_removed_field_removed() {
    for (field, expected) in [("parallel_tool_calls", ULTRA), ("service_tier", "")] {
        let case = TierRig::start(Some("ws-two")).await;
        *case.vendor.calls.reject_field.lock().unwrap() = Some(field);
        case.vendor
            .calls
            .models_for_token
            .lock()
            .unwrap()
            .insert("Bearer rotated-tier".into(), model_offer(ULTRA));
        let (waiting, resume) = RequestPause::arm(&case.vendor.calls.pause_tier_turn);
        let ask = responses(DIRECT, ULTRA);
        let key = case.rig.key(Some("one"));
        let req = case.request(&key, "omp", "/v1/responses", &ask);
        tokio::join!(case.expect_ok(req), async {
            timeout(Duration::from_secs(10), waiting)
                .await
                .unwrap()
                .unwrap();
            case.rig
                .edit_home_credential(|t| t["access_token"] = "rotated-tier".into());
            resume.send(()).unwrap();
        });
        assert_eq!(
            case.turns().await,
            [
                ("ws-one".into(), "Bearer stale-one".into(), FAST.into()),
                (
                    "ws-one".into(),
                    "Bearer rotated-tier".into(),
                    expected.into()
                ),
            ]
        );
        let route = case.last_route();
        let tries: Vec<_> = route
            .tries
            .iter()
            .map(|t| (t.status, t.tier.as_str()))
            .collect();
        assert_eq!(tries, [(400, FAST), (200, expected)]);
        case.rig.shutdown().await;
    }
}

#[tokio::test]
async fn an_in_flight_old_model_list_cannot_authorize_a_new_token_or_change_its_tier() {
    let case = TierRig::start(Some("ws-one")).await;
    case.vendor
        .calls
        .models_for_token
        .lock()
        .unwrap()
        .insert("Bearer replaced-tier".into(), model_offer(FAST));
    let (waiting, resume) = RequestPause::arm(&case.vendor.calls.pause_models);
    let key = case.rig.key(Some("one"));
    let req = || case.request(&key, "omp", "/v1/responses", &responses(DIRECT, ULTRA));
    let (old, ()) = tokio::join!(req().send(), async {
        timeout(Duration::from_secs(10), waiting)
            .await
            .unwrap()
            .unwrap();
        case.rig
            .edit_home_credential(|t| t["access_token"] = "replaced-tier".into());
        case.expect_ok(req()).await;
        resume.send(()).unwrap();
    });
    let old = old.unwrap();
    let status = old.status();
    let payload = old.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{payload}");
    assert!(payload.contains("response.completed"), "{payload}");
    case.expect_ok(req()).await;
    let current = (
        "ws-one".to_owned(),
        "Bearer replaced-tier".to_owned(),
        FAST.to_owned(),
    );
    assert_eq!(
        case.turns().await,
        [current.clone(), current.clone(), current]
    );
    assert_eq!(
        *case.vendor.calls.models.lock().unwrap(),
        [
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-one".into(), "Bearer replaced-tier".into()),
        ]
    );
    case.rig.shutdown().await;
}

struct RelayNetwork {
    client: reqwest::Client,
    addr: SocketAddrV4,
}

impl moepie_gateway::live::Network for RelayNetwork {
    fn send_until<'a>(
        &'a self,
        mut request: reqwest::Request,
        _: Option<&'a str>,
        deadline: tokio::time::Instant,
    ) -> Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<reqwest::Response, moepie_gateway::live::NetworkError>,
                > + Send
                + 'a,
        >,
    > {
        use moepie_gateway::live::NetworkError;
        Box::pin(async move {
            assert_eq!(request.url().host_str(), Some("chatgpt.com"));
            assert_eq!(request.url().path(), RESPONSES);
            *request.url_mut() =
                reqwest::Url::parse(&format!("http://{}{RESPONSES}", self.addr)).unwrap();
            tokio::time::timeout_at(deadline, self.client.execute(request))
                .await
                .map_err(|_| NetworkError::Timeout)?
                .map_err(|_| NetworkError::Connect)
        })
    }

    fn retire(&self, _: &reqwest::Url, _: Option<&str>) {}
}

#[tokio::test]
async fn direct_codex_sign_in_relay_records_its_own_tiers() {
    use moepie_gateway::{Gateway, Services, Sockets, live::Frame};
    let vendor = Vendor::start(Expiry::None, 12).await;
    *vendor.calls.tier_reply.lock().unwrap() = TierReply::Echo;
    let home = TestSandbox::create();
    fs::create_dir_all(home.path("v2")).unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut frame = Frame::explicit(Default::default());
    frame.network = Some(Arc::new(RelayNetwork {
        client: client.clone(),
        addr: vendor.addr,
    }));
    let frame = Arc::new(frame);
    let services = Services::open(&home.path("v2"), frame.clone(), Arc::new(SystemClock))
        .await
        .unwrap();
    let gateway = Gateway::listen(
        move || frame.clone(),
        Sockets::default(),
        client.clone(),
        services,
    );
    let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    assert!(addr.ip().is_loopback() && !matches!(addr.port(), 1455 | 3425 | 3430));
    let (stop, done) = oneshot::channel();
    let serving = tokio::spawn(
        axum::serve(
            socket,
            moepie_gateway::routes(gateway.clone())
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async { done.await.unwrap() })
        .into_future(),
    );
    let reply = client
        .post(format!("http://{addr}{RESPONSES}"))
        .header("user-agent", "codex_cli_rs/0.180.0")
        .header("chatgpt-account-id", "ws-one")
        .bearer_auth("synthetic-relay")
        .json(&responses(MODEL, FAST))
        .send()
        .await
        .unwrap();
    let status = reply.status();
    let payload = reply.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{payload}");
    assert!(payload.contains("response.completed"), "{payload}");
    let snapshot = gateway
        .trace()
        .snapshot(
            TraceReader {
                origin: Origin::Local,
                who: None,
            },
            0,
        )
        .unwrap();
    let route = SessionRoute::from(snapshot.routes.last().unwrap());
    assert_eq!(
        (
            route.asked_tier.as_str(),
            route.tier.as_str(),
            route.tier_served.as_str()
        ),
        (FAST, FAST, FAST)
    );
    stop.send(()).unwrap();
    timeout(Duration::from_secs(10), serving)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    gateway.services().shutdown().await.unwrap();
    let rows = Rig::read_ledger(&home);
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (
            rows[0].tier_asked.as_str(),
            rows[0].tier_sent.as_str(),
            rows[0].tier_served.as_str()
        ),
        (FAST, FAST, FAST)
    );
    let posts = vendor.calls.posts.lock().unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].0["authorization"], "Bearer synthetic-relay");
    assert_eq!(posts[0].0["chatgpt-account-id"], "ws-one");
}
