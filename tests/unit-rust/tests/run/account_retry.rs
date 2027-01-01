//! Inspect what the upstream observed, including re-signing after admission.
use super::*;

pub(super) fn fixture(case: &str, first: bool) -> Option<Response> {
    if matches!(case, "continue" | "continue_revoked") {
        return Some(reply(if first {
            continuing::START
        } else {
            continuing::FINISH
        }));
    }
    if !first && case != "effort_all" {
        return None;
    }
    if matches!(
        case,
        "effort" | "effort_all" | "effort_busy" | "gemini-plan" | "gemini-mates"
    ) {
        let mut response = reply((
            400,
            r#"{"error":{"message":"Unsupported value: 'high' is not supported. Supported values are: 'low', 'medium'.","param":"reasoning.effort"}}"#,
        ));
        if case == "effort_busy" {
            *response.status_mut() = StatusCode::TOO_MANY_REQUESTS;
            response.headers_mut().insert("retry-after", 230.into());
        }
        return Some(response);
    }
    Some(reply(match case {
        "rewrite" | "renew_revoked" => (400, "Unsupported parameter: store"),
        "unforce" => (400, "tool_choice type tool and any are not supported"),
        "region" => REGION,
        "brief" => (503, "temporary failure"),
        "gemini-refit" | "gemini-unified" | "gemini-api-change" | "gemini-wire-change" => {
            (400, "Thinking level HIGH is not supported")
        }
        "retry-update-level" => (400, "thinking level xhigh is not supported"),
        "signature" => (400, "Invalid thought signature"),
        "wrong_api" => (
            400,
            "not supported in /v1/responses, use /v1/chat/completions",
        ),
        _ => return None,
    }))
}

#[tokio::test]
async fn google_plan_refusal_changes_login_and_keeps_the_level() {
    for kind in ["gemini", "antigravity"] {
        let a = AccountRig::new(kind, "gemini-plan").await;
        let r = &a.rig;
        for effort in ["high", "high", "low"] {
            let response = r
                .post(CHAT, request(&format!("a/gemini-3-flash:{effort}")))
                .await;
            let status = response.status();
            let text = response.text().await.unwrap();
            assert_eq!(status, 200, "{kind} {text}");
        }
        assert_eq!(
            r.keys(),
            [
                "sk-fake-first",
                "sk-fake-next",
                "sk-fake-next",
                "sk-fake-first"
            ],
            "{kind}"
        );
        let levels: Vec<_> = r
            .seen
            .lock()
            .unwrap()
            .iter()
            .map(|(_, v)| {
                v["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"].clone()
            })
            .collect();
        assert_eq!(levels, ["high", "high", "high", "low"]);
        r.gateway.services().shutdown().await.unwrap();
        r.idle();
    }
}

/// Only another login of the same provider goes ahead of the group's order.
#[tokio::test]
async fn a_level_refusal_does_not_favour_another_providers_login() {
    let a = AccountRig::new("gemini", "gemini-mates").await;
    let r = &a.rig;
    let response = r.post(CHAT, request("mates")).await;
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    assert_eq!(r.keys(), ["sk-fake-first", "sk-fake-next"]);
    let seen = r.seen.lock().unwrap().clone();
    let models: Vec<_> = seen.iter().map(|(_, v)| v["model"].clone()).collect();
    assert_eq!(models, ["gemini-3-flash", "m"]);
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn google_level_refusal_rewrites_and_remembers_the_sent_field() {
    for (kind, case) in [
        ("gemini", "gemini-refit"),
        ("antigravity", "gemini-refit"),
        ("antigravity", "gemini-unified"),
    ] {
        let a = AccountRig::new(kind, case).await;
        let r = &a.rig;
        for _ in 0..2 {
            let response = r.post(CHAT, request("a/gemini-3-flash:high")).await;
            let status = response.status();
            let text = response.text().await.unwrap();
            assert_eq!(status, 200, "{kind} {case} {text}");
        }
        assert_eq!(r.keys(), ["sk-fake-first"; 3], "{kind} {case}");
        let sent = r.seen.lock().unwrap().clone();
        for ((_, body), level) in sent.iter().zip(["high", "medium", "medium"]) {
            let req = if case == "gemini-unified" {
                body
            } else {
                assert!(body.get("generationConfig").is_none());
                assert_eq!(body["project"], "fixture");
                &body["request"]
            };
            assert_eq!(
                req["generationConfig"]["thinkingConfig"]["thinkingLevel"], level,
                "{kind} {case} {body}"
            );
        }
        assert_eq!(
            super::super::cases::route(r)
                .tries
                .last()
                .unwrap()
                .lane
                .effort,
            "medium"
        );
        r.gateway.services().shutdown().await.unwrap();
        r.idle();
    }
}

#[tokio::test]
async fn corrected_google_request_stays_on_the_original_api_and_wire_model() {
    for case in ["gemini-api-change", "gemini-wire-change"] {
        let mut a = AccountRig::new("antigravity", case).await;
        a.restrict(&["a/first"]).await;
        let r = &a.rig;
        let response = r.post(CHAT, request("a/gemini-3-flash:high")).await;
        let status = response.status();
        let text = response.text().await.unwrap();
        r.gateway.services().shutdown().await.unwrap();
        r.idle();
        assert_eq!(
            *a.host.refreshed.lock().unwrap(),
            ["first", "first"],
            "{case} {text}"
        );
        assert_eq!(
            r.keys(),
            ["sk-fake-first"],
            "stale Google replay for {case}"
        );
        assert!(!status.is_success(), "{case} {text}");
    }
}

#[tokio::test]
async fn translated_account_replays_unforced_tools() {
    let a = AccountRig::new(API, "unforce").await;
    let r = &a.rig;
    let mut body = request("a/m");
    body["tools"] = json!([{"name":"ping","input_schema":{"type":"object"}}]);
    body["tool_choice"] = json!({"type":"any"});
    for _ in 0..2 {
        let res = r.post("/v1/messages", body.clone()).await;
        let status = res.status();
        let text = res.text().await.unwrap();
        assert_eq!(status, 200, "{text}");
    }
    let sent = r.seen.lock().unwrap().clone();
    assert_eq!(r.keys(), ["sk-fake-first"; 3]);
    assert_eq!(sent[0].1["tool_choice"], "required");
    for (_, v) in &sent[1..] {
        assert_ne!(v["tool_choice"], "required");
        assert_eq!(v["tools"][0]["name"], "ping");
    }
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn rewritten_body_uses_new_login_and_releases_both_holds() {
    for kind in [CHATGPT, API] {
        let a = AccountRig::new(kind, "rewrite").await;
        let r = &a.rig;
        let res = r
            .post(
                "/v1/responses",
                json!({"model":"a/m","input":"fruit","store":false}),
            )
            .await;
        let status = res.status();
        let text = res.text().await.unwrap();
        assert_eq!(status, 200, "{kind} {text}");
        let sent = r.seen.lock().unwrap().clone();
        assert_eq!(sent.len(), 2, "{kind} {sent:?}");
        assert_eq!(sent[0].1["store"], false);
        assert!(sent[1].1.get("store").is_none(), "{sent:?}");
        assert_eq!(r.keys(), ["sk-fake-first", "sk-rotated-first"]);
        assert_eq!(*a.host.refreshed.lock().unwrap(), ["first", "first"]);
        a.settled().await;
        let db = rusqlite::Connection::open(r.home.path("usage.sqlite3")).unwrap();
        assert_eq!(ledger::holds(&db), 0);
    }
}

#[tokio::test]
async fn final_effort_responses_uses_last_nonempty_update() {
    let a = AccountRig::new(CHATGPT, "retry-update-level").await;
    let r = &a.rig;
    let body = json!({"model":"a/m","reasoning":{"effort":"low"},"input":[
        {"type":"configuration_update","reasoning":{"effort":"medium"}},
        {"type":"configuration_update","reasoning":{"effort":"xhigh"}},
        {"type":"configuration_update","reasoning":{"summary":"auto"}},
        {"role":"user","content":"hi"}]});
    let response = r.post("/v1/responses", body).await;
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    let sent = r.seen.lock().unwrap().clone();
    assert_eq!(sent.len(), 2, "{sent:?}");
    let route = super::super::cases::route(r);
    for (i, level) in ["xhigh", "high"].into_iter().enumerate() {
        let body = &sent[i].1;
        assert_eq!(body["reasoning"]["effort"], "low", "{body}");
        assert_eq!(body["input"][1]["reasoning"]["effort"], level, "{body}");
        assert_eq!(route.tries[i].lane.effort, level);
    }
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn fixed_responses_updates_the_last_in_thread_pick() {
    let a = AccountRig::new(API, "levels").await;
    let r = &a.rig;
    let body = json!({"model":"fixed","reasoning":{"effort":"none","context":"all_turns"},"input":[
        {"type":"configuration_update","reasoning":{"effort":"high"}},
        {"type":"configuration_update","reasoning":{"effort":"none"}},
        {"role":"user","content":"hi"}]});
    let response = r.post("/v1/responses", body).await;
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    assert_eq!(r.keys(), ["sk-fake-first"]);
    let sent = r.seen.lock().unwrap()[0].1.clone();
    assert_eq!(
        sent["reasoning"],
        json!({"effort":"low","context":"all_turns"})
    );
    assert_eq!(sent["input"][0]["reasoning"]["effort"], "high");
    assert_eq!(sent["input"][1]["reasoning"]["effort"], "low");
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn signed_turn_tracks_the_wire_level_and_respects_message_budgets() {
    for (path, model, limit, level) in [
        (CHAT, "b/n", 0, "medium"),
        (CHAT, "b/m:high", 0, "high"),
        ("/v1/messages", "b/m:high", 1024, ""),
        ("/v1/messages", "b/m:high", 32000, "high"),
    ] {
        let a = AccountRig::new(API, "levels").await;
        let r = &a.rig;
        let mut input = request(model);
        if path == CHAT {
            input["prompt_cache_key"] = "explicit".into();
            input["reasoning_effort"] = "none".into();
        } else {
            input["thinking"] = json!({"type":"disabled"});
            input["max_tokens"] = limit.into();
        }
        let response = r.post(path, input).await;
        assert_eq!(response.status(), 200);
        response.bytes().await.unwrap();
        assert_eq!(r.keys(), ["sk-fake-first"]);
        let sent = r.seen.lock().unwrap()[0].1.clone();
        assert_eq!(
            sent["reasoning"]["effort"].as_str().unwrap_or_default(),
            level,
            "{sent}"
        );
        if path == CHAT {
            assert_eq!(sent["prompt_cache_key"], "explicit");
        }
        assert_eq!(super::super::cases::route(r).tries[0].lane.effort, level);
        r.gateway.services().shutdown().await.unwrap();
        r.idle();
    }
}

#[tokio::test]
async fn account_levels_preserve_the_only_authorized_lane() {
    let mut a = AccountRig::new(API, "listed").await;
    let ask = json!({"model":"a/m","input":"fruit","reasoning":{"effort":"high"}});
    for single in [false, true] {
        if single {
            a.restrict(&["a/first"]).await;
        }
        let res = a.rig.post("/v1/responses", ask.clone()).await;
        assert_eq!(res.status(), 200);
        res.bytes().await.unwrap();
    }
    assert_eq!(a.rig.keys(), ["sk-fake-next", "sk-fake-first"]);
    assert!(
        a.rig
            .seen
            .lock()
            .unwrap()
            .iter()
            .all(|(_, b)| b["reasoning"]["effort"] == "high")
    );
    a.rig.gateway.services().shutdown().await.unwrap();
    a.rig.idle();
}

#[tokio::test]
async fn direct_login_replays_without_borrowing_a_host_account() {
    let a = AccountRig::new(CHATGPT, "rewrite").await;
    let r = &a.rig;
    let res = r
        .client
        .post(format!("{}/backend-api/codex/responses", r.url))
        .bearer_auth("sk-client")
        .json(&json!({"model":"m","stream":true,"input":"fruit","store":false}))
        .send()
        .await
        .unwrap();
    let status = res.status();
    let text = res.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    assert_eq!(r.keys(), ["sk-client", "sk-client"]);
    assert!(a.host.refreshed.lock().unwrap().is_empty());
    let sent = r.seen.lock().unwrap().clone();
    assert_eq!(sent[0].1["store"], false);
    assert!(sent[1].1.get("store").is_none());
    a.settled().await;
}

#[tokio::test]
async fn effort_refusal_moves_only_this_level_to_the_mate() {
    for case in ["effort", "effort_busy"] {
        check_effort_mate(case).await;
    }
}

async fn check_effort_mate(case: &'static str) {
    let a = AccountRig::new(CHATGPT, case).await;
    let r = &a.rig;
    for level in ["high", "high", "low"] {
        let res = r
            .post(
                "/v1/responses",
                json!({"model":"a/m","input":"fruit","reasoning":{"effort":level}}),
            )
            .await;
        let status = res.status();
        let text = res.text().await.unwrap();
        assert_eq!(status, 200, "{level} {text} {:?}", r.keys());
    }
    assert_eq!(
        r.keys(),
        [
            "sk-fake-first",
            "sk-fake-next",
            "sk-fake-next",
            "sk-fake-first"
        ]
    );
    assert_eq!(
        r.seen
            .lock()
            .unwrap()
            .iter()
            .map(|v| v.1["reasoning"]["effort"].clone())
            .collect::<Vec<_>>(),
        ["high", "high", "high", "low"]
    );
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn no_matching_plan_returns_the_asked_level_and_available_choices() {
    let a = AccountRig::new(CHATGPT, "effort_all").await;
    let r = &a.rig;
    let res = r
        .post(
            "/v1/responses",
            json!({"model":"a/m","input":"fruit","reasoning":{"effort":"high"}}),
        )
        .await;
    let status = res.status();
    let text = res.text().await.unwrap();
    assert_eq!(status, 400, "{text}");
    assert!(
        text.contains("high")
            && text.contains("low, medium")
            && text.contains("pick a lower effort"),
        "{text}"
    );
    assert!(text.contains("Unsupported value"), "{text}");
    assert_eq!(r.keys(), ["sk-fake-first", "sk-fake-next"]);
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn only_eligible_account_is_retained_after_an_effort_refusal() {
    let mut a = AccountRig::new(CHATGPT, "effort").await;
    a.restrict(&["a/first"]).await;
    let r = &a.rig;
    for expected in [400, 200] {
        let res = r
            .post(
                "/v1/responses",
                json!({"model":"a/m","input":"fruit","reasoning":{"effort":"high"}}),
            )
            .await;
        let status = res.status();
        let text = res.text().await.unwrap();
        assert_eq!(status, expected, "{text}");
        if expected == 400 {
            assert!(
                text.contains("pick a lower effort") && !text.contains("Unsupported value"),
                "{text}"
            );
        }
    }
    assert_eq!(r.keys(), ["sk-fake-first"; 2]);
    assert_eq!(r.seen.lock().unwrap()[1].1["reasoning"]["effort"], "high");
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn revoked_reissue_never_reuses_the_old_bearer() {
    let a = AccountRig::new(CHATGPT, "renew_revoked").await;
    let r = &a.rig;
    let res = r
        .post(
            "/v1/responses",
            json!({"model":"a/m","input":"fruit","store":false}),
        )
        .await;
    let status = res.status();
    let text = res.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    assert_eq!(
        *a.host.refreshed.lock().unwrap(),
        ["first", "first", "next"]
    );
    assert_eq!(r.keys(), ["sk-fake-first", "sk-fake-next"]);
    assert_eq!(r.seen.lock().unwrap()[1].1["store"], false);
    a.settled().await;
}

#[tokio::test]
async fn fixed_api_never_probes_another_protocol() {
    let mut a = AccountRig::new(API, "wrong_api").await;
    a.restrict(&["a/first"]).await;
    let r = &a.rig;
    let res = r.post(CHAT, request("a/m")).await;
    assert_eq!(res.status(), 400);
    assert_eq!(
        *a.network.urls.lock().unwrap(),
        ["https://api.openai.com/v1/responses"]
    );
    assert_eq!(*a.host.refreshed.lock().unwrap(), ["first"]);
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn translated_vertex_claude_continues_with_new_login() {
    let a = AccountRig::new(VERTEX, "continue").await;
    let r = &a.rig;
    let res = r
        .post(
            "/v1/responses",
            json!({"model":"a/claude-test","input":"go","stream":true}),
        )
        .await;
    let status = res.status();
    let text = res.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("response.completed"), "{text}");
    assert_eq!(r.keys(), ["sk-fake-a", "sk-rotated-a"]);
    let sent = r.seen.lock().unwrap().clone();
    assert_eq!(sent[1].1["messages"][1]["content"][0]["text"], "hello");
    assert_eq!(
        sent[1].1["anthropic_version"],
        sent[0].1["anthropic_version"]
    );
    assert!(sent[1].1.get("model").is_none());
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
    let db = rusqlite::Connection::open(r.home.path("usage.sqlite3")).unwrap();
    assert_eq!(ledger::holds(&db), 0);
}

#[tokio::test]
async fn continuation_refresh_failure_records_no_sent_tier() {
    let a = AccountRig::new(VERTEX, "continue_revoked").await;
    let r = &a.rig;
    let reply = r
        .post(
            "/v1/responses",
            json!({"model":"a/claude-test","input":"go","stream":true}),
        )
        .await;
    assert_eq!(reply.status(), StatusCode::OK);
    let body = reply.text().await.unwrap();
    assert!(!body.contains("response.completed"), "{body}");
    assert_eq!(r.keys(), ["sk-fake-a"]);
    let signings = a.host.refreshed.lock().unwrap().clone();
    assert!(
        signings.len() > 1 && signings.iter().all(|id| id == "a"),
        "{signings:?}"
    );
    let route = super::super::cases::route(r);
    assert!(route.tries.len() > 1, "{route:?}");
    assert!(
        route
            .tries
            .iter()
            .all(|attempt| attempt.lane.tier.is_empty()),
        "{route:?}"
    );
    assert!(
        route
            .tries
            .iter()
            .skip(1)
            .any(|attempt| attempt.result.status == 401),
        "{route:?}"
    );
    r.idle();
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let totals = db.totals(&Default::default()).unwrap();
    assert_eq!((totals.requests, totals.input, totals.output), (1, 5, 2));
    let sql = rusqlite::Connection::open(r.home.path("usage.sqlite3")).unwrap();
    assert_eq!(ledger::holds(&sql), 0);
}

#[tokio::test]
async fn vertex_rebuilds_after_invalid_call_signature() {
    let a = AccountRig::new(VERTEX, "signature").await;
    let r = &a.rig;
    let body = json!({"contents":[{"role":"model","parts":[{"text":"hello","thoughtSignature":"text-signature"},{"functionCall":{"name":"weather","args":{}},"thoughtSignature":"bad-call"}]},{"role":"user","parts":[{"text":"fruit"}]}]});
    let res = r.post("/v1beta/models/a/m:generateContent", body).await;
    let status = res.status();
    let text = res.text().await.unwrap();
    assert_eq!(status, 200, "{text} {:?}", r.keys());
    let sent = r.seen.lock().unwrap().clone();
    assert_eq!(r.keys(), ["sk-fake-a", "sk-fake-a"]);
    assert!(sent[0].1.to_string().contains("bad-call"), "{sent:?}");
    assert!(!sent[1].1.to_string().contains("bad-call"));
    assert!(sent[1].1.to_string().contains("text-signature"));
    assert_eq!(*a.host.refreshed.lock().unwrap(), ["a", "a"]);
    a.settled().await;
}

#[tokio::test]
async fn region_changes_account_and_short_wait_revisits_only_authorized_login() {
    for case in ["region", "brief"] {
        let mut a = AccountRig::new("gemini", case).await;
        if case == "brief" {
            a.restrict(&["a/first"]).await;
        }
        let r = &a.rig;
        let res = r.post(CHAT, request("a/m")).await;
        let status = res.status();
        let text = res.text().await.unwrap();
        assert_eq!(status, 200, "{case} {text}");
        let other = if case == "region" { "next" } else { "first" };
        assert_eq!(*a.host.refreshed.lock().unwrap(), ["first", other]);
        assert_eq!(
            r.keys(),
            ["sk-fake-first".to_string(), format!("sk-fake-{other}")]
        );
        a.settled().await;
    }
}

#[tokio::test]
async fn shutdown_stops_the_listener_pool_before_forwarding() {
    let a = AccountRig::new(CHATGPT, "shutdown").await;
    let r = &a.rig;
    r.gateway
        .services()
        .transport
        .as_ref()
        .unwrap()
        .shutdown()
        .await;
    let response = r.post(CHAT, request("a/m")).await;
    assert_eq!(response.status(), 502);
    assert!(a.network.urls.lock().unwrap().is_empty());
    assert!(r.keys().is_empty());
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}
