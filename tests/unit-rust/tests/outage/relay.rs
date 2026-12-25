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
    for body in [serde_json::json!({"error":{"message":"Verify your account", "details":[{"reason":"VALIDATION_REQUIRED","metadata":{"validation_url":url}}]}}).to_string(),serde_json::json!({"error":{"message":format!("agy bridge: this Google account needs to be verified: open {url} in a browser")}}).to_string()] {
   let d=one(403,&body);assert!(d.message.contains(&url));assert_eq!(d.rest.unwrap().link,Some(url.clone()));assert_eq!(one(403,&d.message).rest.unwrap().link,Some(url.clone()));
 }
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
        "You exhausted your capacity on this model",
    ] {
        assert_eq!(one(429, s).class, FailureClass::Model);
    }
    assert_eq!(
        one(429, "individual quota reached").class,
        FailureClass::Account
    );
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
}
