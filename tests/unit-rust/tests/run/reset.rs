use super::*;

#[tokio::test]
async fn cap_changes_only_the_client_delay() {
    for (step, name, value) in [
        (QUOTA, "retry-after", "8"),
        ((429, "quota by date"), "retry-after", "8"),
        ((429, "quota in milliseconds"), "retry-after-ms", "8000"),
        ((503, "back later"), "retry-after", "8"),
    ] {
        let r = Rig::custom(&[step], |_| {}, false, |s| s.retry_after_cap = Some(8)).await;
        let response = r.post(CHAT, request("b/m")).await;
        assert_eq!(response.status(), step.0);
        assert_eq!(response.headers()[name], value);
        assert!(!response.headers().contains_key("x-should-retry"));
        if step == QUOTA {
            assert_ne!(
                response.json::<Value>().await.unwrap()["error"]["code"],
                "insufficient_quota"
            );
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(10)).await;
            tokio::time::resume();
            let reply = r.post(CHAT, request("b/m")).await;
            assert_eq!(reply.status(), 429);
            assert_eq!(reply.headers()[name], value);
            assert_eq!(r.keys(), ["b1"]);
        }
    }
}

const RESP: &str = "/v1/responses";
const FAR: Step = (429, "weekly quota exceeded — back at 5 pm.");

#[tokio::test]
async fn distant_reset_ends_all_four_protocols() {
    for (path, body) in [
        (CHAT, request("team")),
        (RESP, json!({"model":"team","input":"hi"})),
        (
            "/v1/messages",
            json!({"model":"team","max_tokens":10,"messages":[{"role":"user","content":"hi"}]}),
        ),
        (
            "/v1beta/models/team:generateContent",
            json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
        ),
    ] {
        let r = Rig::new(&[FAR; 5]).await;
        let before = r.gateway.services().clock.now().as_second();
        let reply = r.post(path, body).await;
        assert_eq!(reply.status(), 429);
        assert_eq!(reply.headers()["x-should-retry"], "false");
        assert_eq!(reply.headers()["retry-after"], "18000");
        if path == RESP {
            assert_eq!(
                reply.headers()["x-codex-promo-message"],
                "weekly quota exceeded - back at 5 pm"
            );
        }
        let v = reply.json::<Value>().await.unwrap();
        let e = &v["error"];
        assert_eq!(e["message"], FAR.1);
        match path {
            CHAT => assert_eq!(e["code"], "insufficient_quota"),
            RESP => {
                assert_eq!(e["type"], "usage_limit_reached");
                assert_eq!(e["resets_in_seconds"], 18000);
                assert!(e["resets_at"].as_i64().unwrap() >= before + 18000);
            }
            "/v1/messages" => assert_eq!(e["type"], "rate_limit_error"),
            _ => {
                assert_eq!(e["status"], "RESOURCE_EXHAUSTED");
                assert_eq!(e["details"][0]["retryDelay"], "18000s");
            }
        }
    }
}

#[tokio::test]
async fn reset_threshold_and_native_fields() {
    for (cap, far) in [(300, false), (301, true), (0, true)] {
        let r = Rig::custom(&[FAR], |_| {}, false, |s| s.retry_after_cap = Some(cap)).await;
        let reply = r.post(CHAT, request("b/m")).await;
        assert_eq!(reply.headers().contains_key("x-should-retry"), far);
    }
    let native = (
        429,
        r#"{"error":{"type":"usage_limit_reached","message":"quota exceeded","resets_at":1900000000,"plan_type":"plus","debug":"never"}}"#,
    );
    let r = Rig::new(&[native]).await;
    let reply = r.post(RESP, json!({"model":"b/m","input":"hi"})).await;
    assert!(!reply.headers().contains_key("x-codex-promo-message"));
    let v = reply.json::<Value>().await.unwrap();
    assert_eq!(v["error"]["resets_at"], 1900000000);
    assert_eq!(v["error"]["plan_type"], "plus");
    assert!(v["error"].get("debug").is_none());
}

#[tokio::test]
async fn reset_keeps_typed_vendor_fields_and_bounds_the_promo() {
    let native = (
        429,
        r#"{"error":{"message":"peer supplies quota headers","code":"vendor_quota","plan_type":"plus","details":[{"@type":"other","retryDelay":"4s"},{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"777s"}]}}"#,
    );
    let r = Rig::new(&[native]).await;
    let reply = r.post(RESP, json!({"model":"b/m","input":"hi"})).await;
    assert!(!reply.headers().contains_key("x-codex-usage"));
    assert_eq!(
        reply.headers()["x-codex-promo-message"],
        "peer supplies quota headers"
    );
    let v = reply.json::<Value>().await.unwrap();
    assert_eq!(v["error"]["code"], "vendor_quota");
    assert_eq!(v["error"]["plan_type"], "plus");
    assert_eq!(v["error"]["resets_in_seconds"], 18000);
    let r = Rig::new(&[native; 5]).await;
    let reply = r
        .post(
            "/v1beta/models/team:generateContent",
            json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
        )
        .await;
    let v = reply.json::<Value>().await.unwrap();
    assert_eq!(
        v["error"]["details"],
        json!([{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"777s"}])
    );
    let r = Rig::new(&[(429, "long promo")]).await;
    let reply = r.post(RESP, json!({"model":"b/m","input":"hi"})).await;
    assert_eq!(
        reply.headers()["x-codex-promo-message"],
        format!("quota 'today' ... \"ok\" - {}", "v".repeat(460))
    );
}

#[tokio::test]
async fn reset_reads_typed_fields_from_unwrapped_quota_errors() {
    let native = (
        429,
        r#"{"type":"usage_limit_reached","message":"quota reached","resets_at":1900000000,"resets_in_seconds":7200,"plan_type":"plus","debug":"private"}"#,
    );
    let r = Rig::new(&[native]).await;
    let reply = r.post(RESP, json!({"model":"b/m","input":"hi"})).await;
    assert_eq!(reply.status(), 429);
    assert!(!reply.headers().contains_key("x-codex-promo-message"));
    let v = reply.json::<Value>().await.unwrap();
    let error = &v["error"];
    assert_eq!(error["type"], "usage_limit_reached");
    assert_eq!(error["resets_at"], 1900000000);
    assert_eq!(error["resets_in_seconds"], 7200);
    assert_eq!(error["plan_type"], "plus");
    assert!(error.get("debug").is_none());
}

#[tokio::test]
async fn reset_promos_use_only_visible_diagnostics() {
    use moepie_core::access::Edit;
    let raw = (
        429,
        r#"{"message":"peer supplies quota headers b1","type":"rate_limit_exceeded","plan_type":"private b1"}"#,
    );
    for restricted in [false, true] {
        let mut r = Rig::new(&[raw]).await;
        if restricted {
            r.restricted([Edit::Models(vec!["b/m".into()])]).await;
        }
        let reply = r.post(RESP, json!({"model":"b/m","input":"hi"})).await;
        assert_eq!(reply.status(), 429);
        assert!(!reply.headers().contains_key("x-codex-usage"));
        let message = if restricted {
            "provider rejected the request"
        } else {
            "peer supplies quota headers [redacted]"
        };
        assert_eq!(reply.headers()["x-codex-promo-message"], message);
        let v = reply.json::<Value>().await.unwrap();
        assert_eq!(v["error"]["message"], message);
        if restricted {
            assert!(v["error"].get("plan_type").is_none());
        } else {
            assert_eq!(v["error"]["plan_type"], "private [redacted]");
        }
    }
}

#[tokio::test]
async fn millisecond_and_date_reset_are_not_truncated_to_an_hour() {
    // With no cooldown the gateway cannot synthesize a seconds header.
    // The client must get its duration from retry-after-ms alone.
    let r = Rig::configured(
        &[(429, "quota in milliseconds")],
        |p| {
            p[1].routing.insert(
                "limitRestOff".into(),
                serde_json::value::to_raw_value(&true).unwrap(),
            );
        },
        false,
    )
    .await;
    let reply = r.post(RESP, json!({"model":"b/m","input":"hi"})).await;
    assert_eq!(reply.status(), 429);
    assert!(!reply.headers().contains_key("retry-after"));
    assert_eq!(reply.headers()["retry-after-ms"], "420000");
    let body = reply.json::<Value>().await.unwrap();
    assert_eq!(body["error"]["resets_in_seconds"], 420);
    for (msg, seconds) in [("quota in milliseconds", 420), ("quota by date", 3601)] {
        let r = Rig::new(&[(429, msg)]).await;
        let reply = r.post(RESP, json!({"model":"b/m","input":"hi"})).await;
        let body = reply.json::<Value>().await.unwrap();
        assert!(body["error"]["resets_in_seconds"].as_u64().unwrap() >= seconds);
    }
}
