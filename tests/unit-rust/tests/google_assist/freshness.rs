use super::*;

const GENERATE: &str = "/v1internal:streamGenerateContent";
const SAVED_ACCESS: &str = "agy-freshness-saved-fixture";

#[tokio::test]
async fn concurrent_usage_reads_renew_once_before_accessing_the_project() {
    let mut row = gemini_row();
    row["project"] = json!("old-project");
    row["auth"]["expiry_date"] = json!(Fixed.now().as_millisecond() + 120_000);
    let (_h, rt, seen, upstream, vendor) = runtime(json!([row])).await;
    let target = key("gemini", "gemini-fixture");
    assert!(google_usage(&rt, &target).await.is_none());
    assert!(seen.0.lock().unwrap().is_empty());
    let running = Running::with_host(rt.clone(), Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{upstream}/metadata"))
    })
    .await
    .unwrap();
    let (first, second) = tokio::join!(google_usage(&rt, &target), google_usage(&rt, &target));
    running.shutdown().await.unwrap();
    vendor.abort();
    let _ = vendor.await;
    for value in [first, second] {
        let reading = value.expect("both callers must see the renewed quota");
        assert!(
            reading
                .windows
                .iter()
                .any(|w| w.remaining == 0. && w.resets == Some(RESET.parse().unwrap()))
        );
    }
    let hits = seen.0.lock().unwrap();
    assert_eq!(hits.iter().filter(|h| h.path == "/token").count(), 1);
    let calls: Vec<_> = hits
        .iter()
        .filter(|h| h.path.starts_with("/v1internal:"))
        .collect();
    assert!(
        calls
            .iter()
            .any(|h| h.path == "/v1internal:retrieveUserQuota")
    );
    assert!(
        calls
            .iter()
            .all(|h| h.bearer == "Bearer gemini-renewed-fixture")
    );
}

#[tokio::test]
async fn legacy_antigravity_renews_before_forwarding_inside_two_minutes() {
    for (seconds_left, access) in [
        (121, SAVED_ACCESS),
        (120, legacy::RENEWED_ACCESS),
        (119, legacy::RENEWED_ACCESS),
    ] {
        let expiry_ms = Fixed.now().as_millisecond() + seconds_left * 1_000;
        let rows = json!([{
            "id": "agy-freshness-fixture", "user": USER, "agent": "antigravity", "on": true,
            "auth": {
                "access_token": SAVED_ACCESS,
                "refresh_token": legacy::REFRESH_TOKEN,
                "expiry_date": expiry_ms,
                "project": "freshness-project-fixture",
            },
        }]);
        let (_h, rt, seen, vendor_address, vendor) = runtime(rows).await;
        let running = Running::with_host(rt, Default::default(), None, |r| {
            Workers::with_metadata(r, format!("http://{vendor_address}/metadata"))
        })
        .await
        .unwrap();
        let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
        let response = ask(&client(), address, "antigravity/claude-sonnet-4-6", "low").await;
        let status = response.status();
        let text = response.text().await.unwrap();
        gateway.abort();
        assert!(gateway.await.unwrap_err().is_cancelled());
        running.shutdown().await.unwrap();
        vendor.abort();
        assert!(vendor.await.unwrap_err().is_cancelled());

        assert_eq!(status, StatusCode::OK, "{seconds_left}s remaining: {text}");
        let hits = seen.0.lock().unwrap();
        let requests: Vec<_> = hits
            .iter()
            .filter(|hit| matches!(hit.path.as_str(), "/token" | GENERATE))
            .map(|hit| (hit.path.as_str(), hit.bearer.as_str()))
            .collect();
        let bearer = format!("Bearer {access}");
        let mut expected = Vec::new();
        if seconds_left <= 120 {
            expected.push(("/token", ""));
        }
        expected.push((GENERATE, bearer.as_str()));
        assert_eq!(requests, expected, "{seconds_left}s remaining");
    }
}
