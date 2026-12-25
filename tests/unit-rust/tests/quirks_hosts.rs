use moepie_protocol::{
    Protocol::*,
    quirks::{Auth, Rules, both_refused, coding_refused},
};

#[test]
fn prefill_and_google_are_local_only_by_model() {
    for host in [
        "localhost",
        "box.local",
        "[::1]",
        "127.0.0.1",
        "10.11.0.1",
        "192.168.10.55",
        "172.16.1.1",
        "[fd01::1]",
    ] {
        assert_eq!(
            Rules::new(host, "", "DeepSeek-v4").prefill(),
            Some("prefix")
        );
        assert_eq!(Rules::new(host, "", "Kimi-k2").prefill(), Some("partial"));
        assert!(Rules::new(host, "", "Gemini-2").gemini_chat());
    }
    for host in [
        "api.deepseek.com.example",
        "api.kimi.ai.example",
        "generativelanguage.googleapis.com.example",
        "evil.local.example",
        "172.32.1.1",
        "notdeepseek.com",
    ] {
        let r = Rules::new(host, "", "deepseek-kimi-gemini");
        assert_eq!(r.prefill(), None);
        assert!(!r.gemini_chat());
    }
}

#[test]
fn key_modes_and_conflict_evidence_are_specific() {
    for host in [
        "api.anthropic.com",
        "bedrock-runtime.us-east-1.amazonaws.com",
        "bedrock-mantle.us-east-1.api.aws",
        "demo.services.ai.azure.com",
        "demo.cognitiveservices.azure.com",
        "demo.openai.azure.com",
    ] {
        let r = Rules::new(host, "", "m");
        assert_eq!(r.auth(Messages), Auth::ApiKey);
        if host.ends_with("azure.com") {
            assert_eq!(r.auth(Chat), Auth::Azure);
            assert_eq!(r.auth(Responses), Auth::Azure);
            assert_eq!(r.messages_endpoint(None, None).auth(Messages), Auth::Both);
            assert_eq!(
                r.messages_endpoint(Some(host), None).auth(Messages),
                Auth::ApiKey
            );
        }
        let fake = format!("{host}.example");
        let r = Rules::new(&fake, "", "m");
        assert_eq!(r.auth(Messages), Auth::Both);
        assert_eq!(r.auth(Chat), Auth::Bearer);
        assert_eq!(r.auth(Gemini), Auth::Google);
    }
    let b = b"X-api-key and Authorization cannot both be used";
    assert!(both_refused(401, b));
    assert!(!both_refused(403, b));
    assert!(!both_refused(401, b"missing x-api-key or authorization"));
}

#[test]
fn dispatch_uses_the_selected_host_and_profile() {
    for h in [
        "dashscope-intl.aliyuncs.com",
        "cn.maas.aliyuncs.com",
        "maas.qianwenaiapi.com",
        "us.maas.qwencloudapi.com",
    ] {
        assert!(Rules::new(h, "", "m").collect_chat());
        assert!(!Rules::new(&format!("{h}.example"), "", "qwen").collect_chat());
    }
    assert!(Rules::new("relay.example", "qwen-cn", "m").collect_chat());
    let h = "bedrock-mantle.us-east-1.api.aws";
    for (m, pref, path) in [
        ("openai.gpt-5", Some(Responses), "/openai/v1/responses"),
        ("xai.grok", None, "/openai/v1/responses"),
        ("openai.gpt-oss-20b", None, "/v1/responses"),
        ("us.anthropic.claude", Some(Messages), "/v1/responses"),
    ] {
        let r = Rules::new(h, "", m);
        assert_eq!(r.preferred(), pref);
        assert_eq!(r.mantle_path("/openai/v1/responses").as_deref(), Some(path));
        let r = Rules::new("bedrock-mantle.us-east-1.api.aws.example", "", m);
        assert_eq!(r.preferred(), None);
        assert_eq!(r.mantle_path("/v1/responses"), None);
    }
}

#[test]
fn coding_plan_requires_exact_host_path_and_balance_code() {
    for h in ["open.bigmodel.cn", "api.z.ai"] {
        let r = Rules::new(h, "", "glm");
        let path = "/api/paas/v4/chat/completions";
        assert_eq!(
            r.coding_path(path).as_deref(),
            Some("/api/coding/paas/v4/chat/completions")
        );
        assert_eq!(r.coding_path("/api/paas/v40/chat/completions"), None);
        assert_eq!(r.coding_path("/api/paas/v4/responses"), None);
        assert_eq!(
            Rules::new(&format!("{h}.example"), "", "glm").coding_path(path),
            None
        );
    }
    let body = br#"{"error":{"code":"1113"}}"#;
    assert!(coding_refused(429, body));
    assert!(coding_refused(429, br#"{"code":1113}"#));
    assert!(!coding_refused(401, body));
    assert!(!coding_refused(429, br#"{"error":{"code":1302}}"#));
}

#[test]
fn beta_lists_merge_without_login_or_foreign_flags() {
    let lines = [
        "oauth-dev,a,advanced-tool-use-2025-11-20",
        "a, prompt-caching-scope-2026-01-05,redact-thinking-2026-02-12,dangerous-tool-use-test",
    ];
    let b = Rules::new("bedrock-runtime.eu.amazonaws.com", "", "m").betas(lines, true);
    assert_eq!(b, ["a", "tool-search-tool-2025-10-19"]);
    let b = Rules::new("api.anthropic.com", "", "m").betas(lines, true);
    assert_eq!(b.last(), Some(&"fast-mode-2026-02-01"));
    for h in [
        "bedrock-runtime.eu.amazonaws.com.example",
        "api.anthropic.com.example",
    ] {
        assert!(
            Rules::new(h, "", "claude-opus-4-7")
                .betas(lines, false)
                .contains(&"dangerous-tool-use-test")
        );
        assert_eq!(
            Rules::new(h, "", "m").betas(lines, true),
            [
                "a",
                "advanced-tool-use-2025-11-20",
                "prompt-caching-scope-2026-01-05",
                "redact-thinking-2026-02-12"
            ]
        );
    }
}

#[test]
fn session_and_client_headers_stay_at_their_destination() {
    for (host, ua) in [
        ("api.cline.bot", "Cline/3.5.54"),
        ("api.kilo.ai", "Kilo-Code/7.8.3"),
        ("opencode.ai", "opencode/latest/2.4.4/cli"),
    ] {
        let r = Rules::new(host, "", "m");
        assert!(r.client_headers().contains(&("user-agent", ua)));
        let session = |nonce| {
            r.session_headers("seed", "parent", "fixture", nonce)
                .into_iter()
                .collect::<std::collections::HashMap<_, _>>()
        };
        let h = session("a");
        if host != "api.cline.bot" {
            let seed = r.session_seed(br#"{"messages":[{"role":"user","content":"one"}]}"#);
            assert_eq!(seed,r.session_seed(br#"{"messages":[{"role":"user","content":"one"},{"role":"user","content":"two"}]}"#));
            assert_ne!(
                seed,
                r.session_seed(br#"{"messages":[{"role":"user","content":"two"}]}"#)
            );
        }
        if host == "opencode.ai" {
            assert_eq!(h["x-opencode-parent-session-id"], h["x-session-id"]);
            assert_ne!(h["x-opencode-session-id"], h["x-session-id"]);
            assert_ne!(h["traceparent"], session("b")["traceparent"]);
        }
        if host == "api.kilo.ai" {
            assert_eq!(h["x-kilocode-taskid"], h["x-session-affinity"]);
        }
        let fake = format!("{host}.example");
        let r = Rules::new(&fake, "", "m");
        assert!(r.client_headers().is_empty());
        assert!(
            r.session_headers("seed", "parent", "fixture", "a")
                .is_empty()
        );
    }
}
