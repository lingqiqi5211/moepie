use super::*;
use std::sync::atomic::{AtomicU16, Ordering};

#[tokio::test]
async fn f1a_d2_google_quota_failures_do_not_erase_the_last_good_snapshot() {
    for (status, warm) in [(500, false), (401, false), (429, true), (401, true)] {
        let code = Arc::new(AtomicU16::new(if warm { 200 } else { status }));
        let endpoint = axum::routing::get({
            let code = code.clone();
            move || {
                let status = code.load(Ordering::Relaxed);
                async move {
                    (
                        StatusCode::from_u16(status).unwrap(),
                        if status == 200 {
                            QUOTA
                        } else {
                            "agy-access-fixture must stay private"
                        },
                    )
                }
            }
        });
        let (h, rt, _, upstream, vendor) = runtime_with(
            json!([agy_row()]),
            Router::new().route("/v1alpha:fetchQuotaStatus", endpoint),
        )
        .await;
        let running = Running::with_host(rt, Default::default(), None, |r| {
            Workers::with_metadata(r, format!("http://{upstream}/metadata"))
        })
        .await
        .unwrap();
        let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
        let root = format!("http://{address}/v1/magpie/quotas");
        let client = client();
        if warm {
            let succeeded: Value = client
                .get(&root)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(succeeded["data"][0]["windows"][0]["used"], 100.0);
        }
        code.store(status, Ordering::Relaxed);
        let response: Value = client
            .post(format!("{root}/refresh?provider=antigravity"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        let cached: Value = client
            .get(format!("{root}/cards"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        gateway.abort();
        assert!(gateway.await.unwrap_err().is_cancelled());
        running.shutdown().await.unwrap();
        vendor.abort();
        assert!(vendor.await.unwrap_err().is_cancelled());
        for body in [response, cached] {
            let card = &body["data"][0];
            assert_eq!(card["pin"], "antigravity/agy-fixture");
            match status {
                429 => {
                    assert!(card["asOf"].is_string());
                    assert!(card.get("error").is_none());
                    assert_eq!(card["windows"][0]["used"], 100.0);
                    assert!(card.get("readDeferred").is_none());
                }
                _ => {
                    let expected = if status == 401 {
                        "quota sign-in refused"
                    } else {
                        "quota reading temporarily unavailable"
                    };
                    assert_eq!(card["error"], expected);
                    assert_eq!(card["windows"], json!([]));
                    assert!(card.get("asOf").is_none());
                }
            }
            assert!(!body.to_string().contains("agy-access-fixture"));
        }
        if warm {
            let saved: Value =
                serde_json::from_slice(&fs::read(h.path("quotas.json")).unwrap()).unwrap();
            let file = &saved[format!("antigravity/{USER}")]["quota"];
            assert_eq!(file["windows"][0]["used"], 100.0);
            assert!(file.get("error").is_none());
        } else {
            assert!(!h.path("quotas.json").exists());
        }
    }
}

fn second(user: &str) -> Value {
    let mut row = agy_row();
    row["id"] = json!("agy-second");
    row["user"] = json!(user);
    let mut binding: Value = serde_json::from_str(row["agyUnified"].as_str().unwrap()).unwrap();
    binding["token"]["access_token"] = json!("agy-second-fixture");
    binding["token"]["refresh_token"] = json!("agy-second-refresh-fixture");
    binding["id_token_email"] = json!(user);
    row["agyUnified"] = json!(binding.to_string());
    row
}

#[tokio::test]
async fn f1a_d2_same_name_google_accounts_are_sampled_without_an_ambiguous_pin() {
    let (_h, rt, seen, upstream, vendor) = runtime(json!([agy_row(), second(USER)])).await;
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{upstream}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let response: Value = client()
        .get(format!("http://{address}/v1/magpie/quotas"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    gateway.abort();
    assert!(gateway.await.unwrap_err().is_cancelled());
    running.shutdown().await.unwrap();
    vendor.abort();
    assert!(vendor.await.unwrap_err().is_cancelled());
    let mut hits: Vec<_> = seen
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|hit| hit.path.ends_with(":fetchQuotaStatus"))
        .map(|hit| hit.bearer.clone())
        .collect();
    hits.sort();
    assert_eq!(
        hits,
        ["Bearer agy-access-fixture", "Bearer agy-second-fixture"]
    );
    let cards = response["data"].as_array().unwrap();
    assert_eq!(cards.len(), 2);
    assert!(cards.iter().all(|card| card.get("pin").is_none()));
}

#[tokio::test]
async fn f1a_d2_slow_google_seat_leaves_a_successful_partial_reply() {
    let slow = Arc::new(Notify::new());
    let endpoint = axum::routing::get({
        let slow = slow.clone();
        move |headers: axum::http::HeaderMap| {
            let slow = slow.clone();
            async move {
                if headers["authorization"] == "Bearer agy-second-fixture" {
                    slow.notify_one();
                    std::future::pending::<()>().await;
                }
                QUOTA
            }
        }
    });
    let (_h, rt, _, upstream, vendor) = runtime_with(
        json!([agy_row(), second("second@example.invalid")]),
        Router::new().route("/v1alpha:fetchQuotaStatus", endpoint),
    )
    .await;
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{upstream}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let response: Value = client()
        .get(format!("http://{address}/v1/magpie/quotas"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    timeout(Duration::from_secs(1), slow.notified())
        .await
        .unwrap();
    gateway.abort();
    assert!(gateway.await.unwrap_err().is_cancelled());
    running.shutdown().await.unwrap();
    vendor.abort();
    assert!(vendor.await.unwrap_err().is_cancelled());
    let cards = response["data"].as_array().unwrap();
    let card = |pin| cards.iter().find(|card| card["pin"] == pin).unwrap();
    assert_eq!(card("antigravity/agy-fixture")["windows"][0]["used"], 100.0);
    assert_eq!(
        card("antigravity/agy-second")["error"],
        "quota reading temporarily unavailable"
    );
}
