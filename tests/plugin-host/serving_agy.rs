use super::*;
use moepie_gateway::codex::host::Loopback;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn antigravity_acp_routes_through_the_matching_seat_and_stops_when_disabled() {
    let s = TestSandbox::new();
    let token = Service::initialize_with(&s, |p| {
        *p = moepie_core::accounts::antigravity::provider();
        p.models.push("saved-1".into());
        p.accounts = serde_json::from_value(json!({"defaultMode":"acp"})).unwrap();
    });
    fs::write(s.path("fixture.ts"), include_bytes!("serving.ts")).unwrap();
    fs::write(
        s.path("plugins.json"),
        json!({"plugins":[{
            "spec": s.path("fixture.ts"), "options": {"id":"agy-cli", "version":1},
        }]})
        .to_string(),
    )
    .unwrap();
    fs::write(s.path("plugin-auth.json"), json!({
        "agy-cli":{"type":"api", "accountId":"Seat@example.invalid", "key":"synthetic-saved"},
        "agy-cli#other":{"type":"api", "accountId":"other@example.invalid", "key":"synthetic-other"},
    }).to_string()).unwrap();
    let mut logins = json!([{
        "id":"fixture-antigravity", "user":"seat@example.invalid", "agent":"antigravity", "on":true,
        "agyUnified":json!({"unified":true, "id_token_email":"seat@example.invalid",
            "token":{"access_token":"synthetic-google", "refresh_token":"synthetic-refresh", "expiry":"2100-01-01T00:00:00Z"}
        }).to_string(),
    }]);
    let write_logins = |value: &Value| {
        write_atomic(
            &s.path("logins.json"),
            value.to_string().as_bytes(),
            Access::Private,
        )
        .unwrap();
    };
    write_logins(&logins);
    let hits = Arc::new(AtomicUsize::new(0));
    let calls = hits.clone();
    let (upstream, vendor) = listen(Router::new().fallback(move || {
        let calls = calls.clone();
        async move {
            calls.fetch_add(1, Ordering::Relaxed);
            axum::http::StatusCode::BAD_GATEWAY
        }
    }))
    .await;
    let endpoint = upstream.strip_prefix("http://").unwrap().parse().unwrap();
    let runtime = Runtime::open(s.home(), Arc::new(SystemClock))
        .unwrap()
        .with_google_fixture(Loopback::new(endpoint).unwrap());
    let service = Service::serve(&s, token, runtime).await;
    let ask = || {
        client().post(format!("{}/chat/completions", service.base))
        .header("x-api-key", &service.token).json(&json!({
            "model":"antigravity/saved-1", "messages":[{"role":"user","content":"fixture prompt"}],
        }))
    };
    let answer = timeout(Duration::from_secs(15), async {
        loop {
            let reply = ask().send().await.unwrap();
            if reply.status().is_success() {
                return reply.json::<Value>().await.unwrap();
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("ACP fixture should become available");
    assert_eq!(answer["choices"][0]["message"]["content"], "saved-1");
    logins[0]["on"] = json!(false);
    write_logins(&logins);
    service.runtime.reload().unwrap();
    let disabled = ask().send().await.unwrap();
    assert!(!disabled.status().is_success());
    assert_eq!(hits.load(Ordering::Relaxed), 0);
    service.close().await;
    vendor.abort();
}
