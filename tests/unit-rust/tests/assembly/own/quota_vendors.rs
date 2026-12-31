use super::*;
use moepie_core::quotas::key::{Kind, Source};

fn source(base: &str, kind: Kind) -> Source {
    let mut p = ProviderSettings::new("fixture");
    p.endpoints.chat = Some(base.into());
    p.add_keys(&["fixture-provider-key"], None).unwrap();
    Source::of(&p, &p.keys[0], kind).unwrap().unwrap()
}

#[test]
fn f1b_vendor_wallets_use_legacy_endpoints_and_reply_shapes() {
    let rows = [
        (
            "https://api.deepseek.com/v1",
            "/user/balance",
            json!({"balance_infos":[{"currency":"USD","total_balance":"0.00"},{"currency":"CNY","total_balance":"8.10","granted_balance":"1.00","topped_up_balance":"7.10"}]}),
            "¥8.10 · $0.00",
        ),
        (
            "https://api.moonshot.cn/v1",
            "/v1/users/me/balance",
            json!({"data":{"available_balance":3}}),
            "¥3.00",
        ),
        (
            "https://openrouter.ai/api/v1",
            "/api/v1/credits",
            json!({"data":{"total_credits":100,"total_usage":38.75}}),
            "$61.25",
        ),
        (
            "https://api.siliconflow.com/v1",
            "/v1/user/info",
            json!({"data":{"totalBalance":"9.25"}}),
            "$9.25",
        ),
        (
            "https://aihubmix.com/v1",
            "/dashboard/billing/remain",
            json!({"total_usage":2.25}),
            "$2.25",
        ),
        (
            "https://api.commandcode.ai/v1",
            "/alpha/billing/credits",
            json!({"credits":{"monthlyCredits":5,"purchasedCredits":2,"freeCredits":1}}),
            "$8.00",
        ),
        (
            "https://ollama.com/v1",
            "/api/balance",
            json!({"purchased":{"balance_usd":4.25}}),
            "$4.25",
        ),
        (
            "https://api.stepfun.com/v1",
            "/v1/accounts",
            json!({"balance":6.75}),
            "¥6.75",
        ),
        (
            "https://api.xiaomimimo.com/v1",
            "/v1/platform/balance",
            json!({"balance_infos":[{"currency":"CNY","total_available":"7.75"}]}),
            "¥7.75",
        ),
    ];
    for (base, path, body, want) in rows {
        let api = source(base, Kind::Balance);
        assert_eq!(api.request.url().path(), path, "wallet endpoint for {base}");
        assert_eq!(
            api.parse(&body).unwrap().unwrap().balance,
            want,
            "wallet value for {base}"
        );
    }
}

#[test]
fn f1b_wallet_bearer_prefix_keeps_key_ownership_and_origin() {
    let mut p = ProviderSettings::new("fixture");
    p.endpoints.chat = Some("https://aihubmix.com/v1".into());
    p.add_keys(&["fixture-inference-key", "fixture-second-key"], None)
        .unwrap();
    let set = |s: &str| serde_json::value::to_raw_value(s).unwrap();
    p.accounts.insert(
        "balanceToken".into(),
        set(" BeARer   fixture-inference-key "),
    );
    for (original, want) in [
        ("/v1/usage", "/v1/usage"),
        ("/api/usage/token", "/api/usage/token"),
        ("/api/v1/user/profile", "/v1/usage"),
        ("/api/user/self", "/api/usage/token"),
        ("", "/dashboard/billing/remain"),
    ] {
        if original.is_empty() {
            p.accounts.remove("balanceURL");
        } else {
            p.accounts.insert(
                "balanceURL".into(),
                set(&format!("https://aihubmix.com{original}")),
            );
        }
        for (k, secret) in p
            .keys
            .iter()
            .zip(["fixture-inference-key", "fixture-second-key"])
        {
            let src = Source::of(&p, k, Kind::Balance).unwrap().unwrap();
            assert!(!src.uses_separate_credential());
            assert_eq!(src.request.url().path(), want);
            assert_eq!(
                src.request.headers()["authorization"],
                format!("Bearer {secret}")
            );
        }
    }
    p.accounts
        .insert("balanceURL".into(), set("https://other.invalid/wallet"));
    assert!(Source::of(&p, &p.keys[0], Kind::Balance).is_err());
    p.accounts.insert(
        "balanceToken".into(),
        set("Bearer independent-wallet-token"),
    );
    let own = Source::of(&p, &p.keys[0], Kind::Balance).unwrap().unwrap();
    assert!(own.uses_separate_credential());
    assert_eq!(
        own.request.headers()["authorization"],
        "Bearer independent-wallet-token"
    );
}

#[test]
fn f1b_command_code_credits_without_usage_windows_are_pay_as_you_go() {
    let api = source("https://api.commandcode.ai/v1", Kind::Plan);
    let body = json!({"credits":{"planId":"individual-pro","monthlyCredits":5}});
    assert!(api.parse(&body).unwrap().is_none());
}

#[tokio::test]
async fn f1b_zen_points_at_console_without_a_balance_request() {
    let h = home(GatewaySettings::default());
    let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    for prefix in ["zen", "inference", "zen/custom"] {
        let mut p = ProviderSettings::new(prefix.replace('/', "-"));
        p.endpoints.chat = Some(format!("https://opencode.ai/{prefix}/v1"));
        p.models.push("m".into());
        p.add_keys(&["synthetic-zen-key", "synthetic-zen-spare"], None)
            .unwrap();
        file.insert(p).unwrap();
    }
    let s = TestServer::start(&h, environment()).await;
    let report = reply(s.request(Method::POST, "/v1/magpie/quotas/refresh"), 200).await;
    s.end().await;
    let data = report["data"].as_array().unwrap();
    assert_eq!(data.len(), 2, "{report}");
    for id in ["zen", "inference"] {
        let card = data.iter().find(|c| c["provider"] == id).unwrap();
        assert_eq!(card["seeAt"], "https://opencode.ai/console");
        assert!(
            card["error"]
                .as_str()
                .unwrap()
                .contains("Overview → Credits")
        );
        assert!(card.get("user").is_none());
        assert_eq!(card["kind"], "balance");
        assert!(card.get("balance").is_none());
    }
}

#[test]
fn f1b_custom_wallet_cross_origin_receives_only_its_own_token() {
    let mut p = ProviderSettings::new("fixture");
    p.endpoints.chat = Some("http://127.0.0.1:4180/v1".into());
    p.add_keys(&["fixture-inference-key"], None).unwrap();
    p.headers.insert("Cookie".into(), "synthetic-cookie".into());
    let set = |value: &str| serde_json::value::to_raw_value(value).unwrap();
    p.accounts
        .insert("balanceURL".into(), set("http://127.0.0.1:4181/wallet"));
    assert!(Source::of(&p, &p.keys[0], Kind::Balance).is_err());
    p.accounts
        .insert("balanceToken".into(), set("synthetic-wallet-token"));
    let src = Source::of(&p, &p.keys[0], Kind::Balance).unwrap().unwrap();
    assert_eq!(
        src.request.headers()["authorization"],
        "synthetic-wallet-token"
    );
    assert!(!src.request.headers().contains_key("cookie"));
    p.accounts.insert(
        "balanceURL".into(),
        set("http://127.0.0.1:4181/wallet?k={KEY}"),
    );
    assert!(Source::of(&p, &p.keys[0], Kind::Balance).is_err());
}

#[test]
fn f1b_vendor_plans_use_legacy_endpoints_and_clear_oversized_reset() {
    let rows = [
        (
            "https://open.bigmodel.cn/api/coding/paas/v4",
            "/api/monitor/usage/quota/limit",
            json!({"data":{"limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":22,"nextResetTime":2700000000000000000u64}]}}),
            "5 hours",
            22.,
        ),
        (
            "https://api.z.ai/api/coding/paas/v4",
            "/api/monitor/usage/quota/limit",
            json!({"data":{"limits":[{"unit":3,"percentage":24}]}}),
            "5 hours",
            24.,
        ),
        (
            "https://api.kimi.com/coding/v1",
            "/coding/v1/usages",
            json!({"usages":{"limit_5h":{"used_ratio":0.25}}}),
            "5 hours",
            25.,
        ),
        (
            "https://opencode.ai/inference/go/v1",
            "/zen/go/v1/usage",
            json!({"usage":{"rolling":{"percent":31}}}),
            "5 hours",
            31.,
        ),
        (
            "https://api.commandcode.ai/v1",
            "/alpha/billing/credits",
            json!({"windowLimits":{"fiveHour":{"cap":8,"used":4}}}),
            "5 hours",
            50.,
        ),
        (
            "https://api.minimax.io/v1",
            "/v1/token_plan/remains",
            json!({"base_resp":{"status_code":0},"model_remains":[{"model_name":"general","current_weekly_remaining_percent":75}]}),
            "7 days",
            25.,
        ),
        (
            "https://ollama.com/v1",
            "/api/balance",
            json!({"included":{"session":{"remaining_percent":87}}}),
            "Session limit",
            13.,
        ),
        (
            "https://api.stepfun.ai/step_plan/v1",
            "/step_plan/v1/usage",
            json!({"quota":{"windows":[{"type":"five_hour","used_percent":12}]}}),
            "5 hours",
            12.,
        ),
    ];
    for (base, path, body, name, used) in rows {
        let api = source(base, Kind::Plan);
        assert_eq!(api.request.url().path(), path, "plan endpoint for {base}");
        let card = api.parse(&body).unwrap().unwrap();
        let window = &card.windows[0];
        assert_eq!(
            (&*window.name, window.used),
            (name, used),
            "plan figures for {base}"
        );
        assert!(
            window.resets_at.is_none(),
            "invalid or absent reset cleared for {base}"
        );
    }
    for region in ["cn", "sgp", "ams"] {
        let api = source(
            &format!("https://token-plan-{region}.xiaomimimo.com/v1"),
            Kind::Plan,
        );
        assert_eq!(api.request.url().path(), "/v1/platform/token_plan");
        let body = json!({"quota":{"total_credits":40,"used_credits":5},"period":{"end_at":"2030-01-03 00:00:00"}});
        let card = api.parse(&body).unwrap().unwrap();
        assert_eq!(card.windows[0].used, 12.5);
        assert_eq!(
            card.windows[0].resets_at,
            Some("2030-01-03T00:00:00Z".parse().unwrap())
        );
    }
}
