use super::*;

#[test]
fn verification_words() {
    for status in [401, 403] {
        for phrase in [
            "this Google account needs to be verified",
            "THIS GOOGLE ACCOUNT NEEDS TO BE VERIFIED",
        ] {
            let msg = format!("agy bridge: {phrase}: open the Antigravity app");
            let d = one(
                status,
                &serde_json::json!({"error":{"message":msg}}).to_string(),
            );
            assert_eq!(d.message, msg);
            assert_eq!(d.reason, Reason::Verify);
            let r = d.rest.unwrap();
            assert_eq!(r.by, By::Verify);
            assert_eq!(r.until, now() + secs(1800));
        }
    }
}

#[test]
fn verification_links() {
    let url = format!(
        "https://accounts.google.com/signin/continue?sarp=1&scc=1&continue=https://developers.google.com/{}%3Fx%3D1",
        "a".repeat(320)
    );
    let refusal = |url: &str| {
        serde_json::json!({"error":{"message":"Verify your account", "details":[{"reason":"VALIDATION_REQUIRED","metadata":{"validation_url":url}}]}}).to_string()
    };
    // The agy-cli plugin puts Google's refusal in words, with its own before them.
    let said = "agy bridge: open it: open the app (agy: \"Verification Required\") — ";
    let advice = format!(
        "{said}this Google account needs to be verified: open {url} in a browser signed in to it, verify it, then try again"
    );
    let relayed = serde_json::json!({"error":{"message":advice}}).to_string();
    let escaped = relayed.replace('&', r"\u0026");
    for (body, prefix) in [
        (refusal(&url), "Verify your account — "),
        (relayed, said),
        (escaped, said),
    ] {
        let d = one(403, &body);
        assert!(
            d.message
                .starts_with(&format!("{prefix}this Google account"))
        );
        assert!(d.message.contains(&format!(": open {url} in a browser")));
        assert_eq!(d.rest.unwrap().link, Some(url.clone()));
        // Another magpie passes the words on, and the link is read back.
        let passed = serde_json::json!({"error":{"message":d.message}}).to_string();
        let again = one(403, &passed);
        assert_eq!(again.message, d.message);
        assert_eq!(again.rest.unwrap().link, Some(url.clone()));
    }
    let remote = Target {
        vendor: Vendor::Remote,
        ..target()
    };
    let mut table = RestTable::default();
    let d = decide(remote, 403, &refusal(&url), now(), &table);
    table.record(d.rest.unwrap(), now());
    let (status, held) = table.held(remote, now()).unwrap();
    assert_eq!(status, 403);
    assert!(held.contains(&url));
    let other = Target {
        model: "beta",
        ..remote
    };
    assert!(table.active(other, now()).is_none());
    for url in [
        "https://google.com.invalid/path",
        "https://example.invalid/path",
        "http://google.com/path",
        "https://fake@accounts.google.com/path",
    ] {
        let d = one(
            403,
            &format!("this Google account needs to be verified: open {url} in a browser"),
        );
        assert!(!d.message.contains(url));
        assert_eq!(d.rest.unwrap().link, None);
    }
}

#[test]
fn refusal_headers() {
    for (body, name, reason) in [
        (
            r#"{"error":{"code":"content_filter","message":"安全拒绝"}}"#,
            "x-magpie-refused",
            Reason::Refused,
        ),
        (
            r#"{"code":"cmd_zdr_no_providers"}"#,
            "x-magpie-zdr-refused",
            Reason::Zdr,
        ),
    ] {
        let h = HeaderMap::new();
        let reply = Reply {
            status: 422,
            body: body.as_bytes(),
            headers: &h,
            now: now(),
        };
        let marked = moepie_core::outage::retry_headers(Vendor::Other, &reply, false);
        assert_eq!(marked[name].to_str().unwrap(), "1");
        let d = classify(
            target(),
            Reply {
                headers: &marked,
                body: "保留说明".as_bytes(),
                ..reply
            },
            &Options::default(),
            &RestTable::default(),
        )
        .unwrap();
        assert_eq!(d.reason, reason);
        assert!(d.message.contains("保留说明"));
        assert!(d.rest.is_none());
    }
}

#[test]
fn relayed_restrictions() {
    for text in [
        "WorkBuddy restricted this account for unusual activity; it stays out until WorkBuddy lifts that, which an appeal (Submit feedback in WorkBuddy) asks for",
        "ZCode's risk control blocked this account for unusual activity (code 3012); it rests, and the group's other providers are used. If the ZCode app fails on this account too, only ZCode support can lift the block",
    ] {
        let body =
            serde_json::json!({"error":{"message":format!("Remote magpie: {text}")}}).to_string();
        for code in [403, 429, 502] {
            for vendor in [Vendor::Other, Vendor::Remote] {
                let d = decide(
                    Target { vendor, ..target() },
                    code,
                    &body,
                    now(),
                    &RestTable::default(),
                );
                assert_eq!(d.reason, Reason::Restricted);
                let r = d.rest.unwrap();
                assert_eq!(
                    r.scope(),
                    if vendor == Vendor::Remote {
                        Scope::Model
                    } else {
                        Scope::Account
                    }
                );
                assert_eq!(r.until, now() + secs(7200));
            }
        }
    }
    assert_ne!(one(403, r#"{"code":11140}"#).reason, Reason::Restricted);
}

#[test]
fn relay_quota() {
    for s in [
        "agy bridge: Antigravity quota reached: individual quota reached. Resets in 115h0m0s.",
        "agy-tui: Antigravity quota reached: Third-party quota reached. Resets in 4h41m53s.",
        "You exhausted your capacity on this model",
    ] {
        assert_eq!(one(429, s).class, FailureClass::Model);
    }
    let r = one(
        429,
        "agy bridge: Antigravity quota reached: individual quota reached. Resets in 115h0m0s.",
    )
    .rest
    .unwrap();
    assert_eq!(r.until, now() + secs(115 * 3600));
    for s in [
        "individual quota reached",
        "Quota exceeded for this API key. Resets in 1h.",
        "agy bridge: request failed: upstream closed. Individual quota reached? no",
    ] {
        assert_eq!(one(429, s).class, FailureClass::Account, "{s}");
    }
}

#[test]
fn organization_retry() {
    for status in [400, 409, 422] {
        for text in [
            "This organization has been disabled",
            "OAuth authentication is currently not allowed for this organization",
        ] {
            let d = one(status, text);
            assert!(d.retryable);
            assert_ne!(d.reason, Reason::Restricted);
            let d = decide(
                Target {
                    vendor: Vendor::Claude,
                    agent: "claude",
                    ..target()
                },
                status,
                text,
                now(),
                &RestTable::default(),
            );
            assert!(d.retryable);
            assert_eq!(d.reason, Reason::Restricted);
        }
    }
    let text = "Your account can’t receive replies from Claude right now.";
    for (vendor, agent, status, restricted) in [
        (Vendor::Claude, "", 403, true),
        (Vendor::Claude, "claude", 502, false),
        (Vendor::Codex, "codex", 403, false),
        (Vendor::Other, "", 403, false),
    ] {
        let t = Target {
            vendor,
            agent,
            ..target()
        };
        let d = decide(t, status, text, now(), &RestTable::default());
        assert!(d.retryable);
        assert_eq!(d.reason == Reason::Restricted, restricted, "{vendor:?}");
    }
    // About the request, so every account would answer the same.
    let same = "Third-party apps now draw from your extra usage, not your plan.";
    assert!(!one(400, same).retryable);
}

#[test]
fn damaged_unicode() {
    for prefix in ["", "data: "] {
        for broken in [&b"\xff"[..], br"\ud800", br"\udfff"] {
            let body = [
                prefix.as_bytes(),
                br#"{"error":{"status":429,"message":"quota "#,
                broken,
                br#"\ud83d\ude00\\ud800","resets_in_seconds":120}}"#,
            ]
            .concat();
            let h = HeaderMap::new();
            let reply = Reply {
                status: 200,
                headers: &h,
                body: &body,
                now: now(),
            };
            let d = classify(target(), reply, &Options::default(), &RestTable::default()).unwrap();
            assert_eq!(d.status, 429);
            assert_eq!(d.message, r"quota �😀\ud800");
            if prefix.is_empty() {
                assert_eq!(resets_at(Vendor::Other, &body, now()), Some(secs(120)));
            }
        }
    }
}

#[test]
fn policy_codes() {
    for code in [
        "refusal",
        "content_filter",
        "content-filter",
        "content_policy_violation",
        "content_policy_rejected",
        "sensitive",
        "data_inspection_failed",
        "DataInspectionFailed",
        "SAFETY",
        "PROHIBITED_CONTENT",
        "BLOCKLIST",
        "SPII",
        "IMAGE_SAFETY",
    ] {
        let body = serde_json::json!({"error":{"code":code,"message":"filtered"}}).to_string();
        let d = one(503, &body);
        assert_eq!(d.reason, Reason::Refused, "{code}");
        assert!(d.rest.is_none());
        assert!(d.message.contains("filtered"));
    }
    for (code, message, refused) in [
        ("bio_policy", "x", true),
        ("OutputImageSensitiveContentDetected", "x", true),
        (
            "invalid_prompt",
            "Your prompt was flagged as violating our usage policy",
            true,
        ),
        ("invalid_prompt", "The prompt is not valid", false),
        (
            "bad_request",
            "The request was rejected because it was considered high risk",
            true,
        ),
        ("policy_error", "x", false),
    ] {
        let body = serde_json::json!({"error":{"code":code,"message":message}}).to_string();
        assert_eq!(
            one(400, &body).reason == Reason::Refused,
            refused,
            "{code}: {message}"
        );
    }
    // The vendor's advice comes after its reason, past the usual limit.
    let long = format!("{} start a new session", "why ".repeat(150));
    let body = serde_json::json!({"error":{"code":"refusal","message":long}}).to_string();
    let message = one(403, &body).message;
    assert!(message.ends_with("start a new session"), "{message}");
}

#[test]
fn epoch_millis() {
    let mut h = HeaderMap::new();
    h.insert(
        "x-ratelimit-reset",
        (now().as_millisecond() + 12_345).into(),
    );
    assert_eq!(retry_after(&h, now()), Some(Duration::from_millis(12_345)));
    h.insert("x-ratelimit-reset", (now().as_millisecond() - 1).into());
    assert_eq!(retry_after(&h, now()), None);
}

#[test]
fn refusal_identity() {
    let a = "Authorization: Bearer hidden";
    let b = "Authorization: Bearer second";
    assert_eq!(one(403, a).plain.as_deref(), Some("403"));
    assert_eq!(one(403, b).plain, one(403, a).plain);
    assert_ne!(one(503, a).plain, one(503, b).plain);
    assert!(!one(503, a).plain.unwrap().contains("hidden"));
    assert_eq!(
        one(503, "server 123456 busy").plain,
        one(503, "server 456789 busy").plain
    );
}

#[test]
fn partial_redaction() {
    for secret in [
        "Authorization: Bearer hidden",
        "X-Session: hidden",
        "api_key=hidden",
        "api_key: Bearer hidden",
        "Token: Bearer hidden",
        "token is Bearer hidden",
        "token: hidden",
        "key: hidden",
        "/api/auth/sk-fakehidden",
        "hidden@example.invalid",
        "https://example.invalid/a?credential=hidden",
        "/home/hidden/test",
        r"D:\Users\hidden\folder",
    ] {
        let msg=serde_json::json!({"error":{"message":format!("Bad payload at /v1/responses {secret}")}}).to_string();
        let d = decide(
            Target {
                user: "hidden-user",
                key: "hidden-key",
                ..target()
            },
            503,
            &msg,
            now(),
            &RestTable::default(),
        );
        assert!(
            d.message.contains("Bad payload at /v1/responses"),
            "{}",
            d.message
        );
        assert!(!format!("{d:?}").contains("hidden"), "{}", d.message);
    }
}

#[test]
fn readable_redaction() {
    for (said, shown) in [
        (
            "Incorrect API key provided: sk-abcdefghijklmnop1234.",
            "Incorrect API key provided: [redacted]",
        ),
        (
            "invalid access token or token expired",
            "invalid access token or token expired",
        ),
        (
            "Authentication Fails, Your api key: ****1234 is invalid",
            "Authentication Fails, Your api key: [redacted] is invalid",
        ),
        ("your token is abcdef123456.", "your token is [redacted]"),
        (
            r#"Unrecognized key: "store""#,
            r#"Unrecognized key: "store""#,
        ),
        (
            "token: someone@example.invalid expired",
            "token: [redacted] expired",
        ),
        (
            "max_tokens must be <= 8192, valid range: [1, 8192]",
            "max_tokens must be <= 8192, valid range: [1, 8192]",
        ),
        (
            "metric: example.invalid/generate_content_paid_tier_input_token_count, limit: 2",
            "metric: example.invalid/generate_content_paid_tier_input_token_count, limit: 2",
        ),
        (
            "No route for /v1beta/models/alpha:generateContent or /api/v3/chat/completions",
            "No route for /v1beta/models/alpha:generateContent or /api/v3/chat/completions",
        ),
        (
            "No route for /api/v3/0123456789abcdef0123456789abcdef",
            "No route for [redacted]",
        ),
        (
            "bad id 0123456789abcdef0123456789abcdef01234567",
            "bad id [redacted]",
        ),
    ] {
        let body = serde_json::json!({"error":{"message":said}}).to_string();
        assert_eq!(one(400, &body).message, shown);
    }
}

#[test]
fn transport_hints() {
    for start in ["id: abc", "retry: 1500"] {
        assert_eq!(
            one(
                200,
                &format!("{start}\ndata: {{\"error\":{{\"status\":503}}}}\n\n")
            )
            .status,
            503
        );
    }
    assert!(
        one(403, "Your Go plan doesn't include API access.")
            .message
            .contains("Command Code plugin")
    );
    assert_eq!(
        resets_at(
            Vendor::Zhipu,
            b"Your limit will reset at 2026-01-01 08:01\n123",
            now()
        ),
        Some(secs(60))
    );
    assert_eq!(one(0, "insufficient_quota").reason, Reason::Credit);
    assert_eq!(one(0, "quota exceeded").reason, Reason::Quota);
}

#[test]
fn bounded_scan() {
    let big = serde_json::json!({"a":"x".repeat(170_000),"error":{"status":503,"message":"busy"}})
        .to_string();
    assert_eq!(one(200, &big).status, 503);
    let tail = format!(
        "{} quota exceeded resets in 10 minutes",
        "题".repeat(45_000)
    );
    assert_eq!(one(429, &tail).reason, Reason::Rate);
    assert_eq!(resets_at(Vendor::Other, tail.as_bytes(), now()), None);
    assert_eq!(
        one(429, &format!("quota exceeded {tail}")).reason,
        Reason::Quota
    );
    // The message still counts behind a long echo of the request.
    let echo = serde_json::json!({"a":"x".repeat(170_000),"error":{"message":"quota exceeded resets in 10 minutes"}}).to_string();
    let d = one(429, &echo);
    assert_eq!(d.message, "quota exceeded resets in 10 minutes");
    assert_eq!(d.reason, Reason::Quota);
    assert_eq!(d.rest.unwrap().until, now() + secs(600));
    let refused = serde_json::json!({"a":"x".repeat(170_000),"error":{"code":"content_filter"}});
    assert_eq!(one(400, &refused.to_string()).reason, Reason::Refused);
}

#[test]
fn mixed_script_limits() {
    // Adjacent Chinese characters are outside an ASCII word. The wildcard
    // between the model and the failure counts characters, not UTF-8 bytes.
    let advice = "错误user location is not supported for the API use。";
    assert_eq!(one(403, advice).reason, Reason::Region);
    for n in [12, 13] {
        let msg = format!("模型{}不存在", "试".repeat(n));
        assert_eq!(one(400, &msg).reason == Reason::Unserved, n == 12);
    }
    assert_eq!(one(400, "prompt is too long").reason, Reason::Overflow);
    assert_ne!(one(400, "prompt iſ too long").reason, Reason::Overflow);
}

#[test]
fn overflow_phrases() {
    for (status, msg) in [
        (
            400,
            "The input token count (1196265) exceeds the maximum number of tokens allowed (1048575)",
        ),
        (
            400,
            "This model's maximum prompt length is 131072 but the request contains 537812 tokens",
        ),
        (
            400,
            "Please reduce the length of the messages or completion",
        ),
        (
            400,
            "Input length 2000 exceeds the maximum allowed input length of 1000 tokens.",
        ),
        (
            400,
            "The input (2000 tokens) is longer than the model's context length (1000 tokens).",
        ),
        (
            400,
            "the request exceeds the available context size, try increasing it",
        ),
        (
            400,
            "tokens to keep from the initial prompt is greater than the context length",
        ),
        (400, "prompt token count of 2000 exceeds the limit of 1000"),
        (400, "invalid params, context window exceeds limit"),
        (
            400,
            "Your request exceeded model token limit: 1000 (requested: 2000)",
        ),
        (
            400,
            "Prompt has 2000 tokens, but the configured context size is 1000 tokens",
        ),
        (400, "{\"code\":\"1261\",\"message\":\"Prompt too long\"}"),
        (
            400,
            "{\"code\":\"1261\",\"message\":\"Prompt exceeds max length\"}",
        ),
        (400, "model_context_window_exceeded"),
        (
            400,
            "prompt too long; exceeded max context length by 100 tokens",
        ),
        (400, "Range of input length should be [1, 98304]"),
        (400, "token limit exceeded"),
        (400, "内容太长了，请精简输入或开启新对话"),
        (
            400,
            "{\"error\":{\"code\":\"1261\",\"message\":\"Prompt 超长\"}}",
        ),
        (
            400,
            "token数量超过上限。对话历史+问题的字数太多，需要精简输入",
        ),
        (400, "输入过长，请缩短后重试"),
        (400, "输入长度超过限制"),
        (400, "输入内容超过模型最大token数"),
        (400, "提示词超出最大长度"),
        (413, "请求内容过长"),
    ] {
        let d = one(status, msg);
        assert_eq!(d.reason, Reason::Overflow, "{msg}");
        assert!(!d.retryable && d.rest.is_none());
    }
    for msg in [
        "内容太长，已达到速率限制",
        "请求过于频繁，输入内容过长的请求请稍后再试",
        "输入token数超过每分钟限制",
        "输入过长：已超过并发上限",
        "每日token数量超过上限",
        "token数量超过上限",
        "名称超出最大长度",
        "输出过长，请调小 max_tokens",
        "文件名过长",
        "参数错误",
        "服务出现问题，请联系管理员",
        "模型不存在",
        "maximum context length per minute",
        "max_tokens: too many tokens",
    ] {
        assert_ne!(one(400, msg).reason, Reason::Overflow, "{msg}");
    }
    assert!(one(400, "内容太长，已达到速率限制").retryable);
    assert_ne!(
        one(429, "Too many tokens, please wait before trying again.").reason,
        Reason::Overflow
    );
}

#[test]
fn quota_bounds() {
    use moepie_core::allowance::{Allowance, Limit};
    for code in [
        "limit reached|1767225610",
        "usage_limit_reached",
        "RESOURCE_EXHAUSTED",
    ] {
        assert_eq!(one(502, code).reason, Reason::Quota);
    }
    for (hours, expected) in [(3, 3), (365 * 24, 8 * 24)] {
        let a = Allowance {
            limits: vec![Limit {
                used: 100.,
                resets: Some(now() + secs(hours * 3600)),
                span: secs(604800),
                ..Default::default()
            }],
            ..Default::default()
        };
        let d = classify(
            Target {
                vendor: Vendor::Claude,
                agent: "claude",
                ..target()
            },
            Reply {
                status: 502,
                body: b"bad gateway",
                headers: &HeaderMap::new(),
                now: now(),
            },
            &Options {
                allowance: Some(&a),
                ..Default::default()
            },
            &RestTable::default(),
        )
        .unwrap();
        let r = d.rest.unwrap();
        assert_eq!(r.by, By::Window);
        assert_eq!(r.until, now() + secs(expected * 3600));
    }
    for (scope, days) in [("monthly", 35), ("daily", 8)] {
        let d = one(
            429,
            &format!(
                r#"{{"error":{{"message":"{scope} quota exceeded","resets_in_seconds":8640000}}}}"#
            ),
        );
        assert_eq!(d.rest.unwrap().until, now() + secs(days * 86400));
    }
}

#[test]
fn model_ladder() {
    let mut table = RestTable::default();
    let t = target();
    let at = now();
    let r = decide(t, 404, "model not found", at, &table).rest.unwrap();
    assert_eq!(r.scope(), Scope::Model);
    assert_eq!(r.failures, 1);
    table.record(r.clone(), at);
    let duplicate = decide(t, 404, "model not found", at, &table).rest.unwrap();
    assert_eq!(duplicate.failures, 1);
    table.record(duplicate, at);
    let second = decide(t, 503, "down", r.until, &table).rest.unwrap();
    assert_eq!(second.scope(), Scope::Model);
    assert_eq!(second.failures, 2);
    assert_eq!(second.until, r.until + secs(120));
    table.record(second.clone(), r.until);
    let sibling = decide(
        Target { model: "beta", ..t },
        503,
        "down",
        second.until,
        &table,
    )
    .rest
    .unwrap();
    assert_eq!(sibling.scope(), Scope::Account);
    assert_eq!(sibling.failures, 2);
}
