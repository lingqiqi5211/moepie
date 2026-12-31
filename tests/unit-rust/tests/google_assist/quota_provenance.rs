use super::*;
use std::sync::atomic::{AtomicU16, Ordering};

#[tokio::test]
async fn f1a_d3_quota_fault_outlives_old_cache_and_equal_time_fresh_success_recovers() {
    for persisted in [false, true] {
        let status = Arc::new(AtomicU16::new(200));
        let count = Arc::new(AtomicU16::new(0));
        let response = axum::routing::get({
            let (status, count) = (status.clone(), count.clone());
            move || {
                let status = status.load(Ordering::Relaxed);
                count.fetch_add(1, Ordering::Relaxed);
                async move {
                    match status {
                        401 => (
                            StatusCode::UNAUTHORIZED,
                            "agy-access-fixture must stay private".into(),
                        ),
                        201 => (
                            StatusCode::OK,
                            QUOTA.replace("\"remainingFraction\":0,", "\"remainingFraction\":0.3,"),
                        ),
                        _ => (StatusCode::OK, QUOTA.into()),
                    }
                }
            }
        });
        let (h, rt, _, upstream, vendor) = runtime_with(
            json!([agy_row()]),
            Router::new().route("/v1alpha:fetchQuotaStatus", response),
        )
        .await;
        let running = Running::with_host(rt.clone(), Default::default(), None, |r| {
            Workers::with_metadata(r, format!("http://{upstream}/metadata"))
        })
        .await
        .unwrap();
        let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
        let client = client();
        let root = format!("http://{address}/v1/magpie/quotas");
        let seat = key("antigravity", "agy-fixture");
        assert!(google_usage(&rt, &seat).await.is_some());
        if persisted {
            let first = read_quota(client.get(format!("{root}/cards"))).await;
            assert_eq!(first["data"][0]["windows"][0]["used"], 100.0);
        }
        status.store(401, Ordering::Relaxed);
        let refresh = || client.post(format!("{root}/refresh?provider=antigravity"));
        let failure = read_quota(refresh()).await;
        let mut held = vec![];
        for suffix in ["/cards", "?kept=1", ""] {
            held.push(read_quota(client.get(format!("{root}{suffix}"))).await);
        }
        let before = count.load(Ordering::Relaxed);
        let history =
            read_quota(client.get(format!("{root}/history?provider=antigravity&user={USER}")))
                .await;
        let local = running.gateway.services().quotas.cards(Fixed.now());
        status.store(201, Ordering::Relaxed);
        // Only the cooldown advances. The wall-clock observation timestamp remains identical.
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(31)).await;
        tokio::time::resume();
        let recovery = read_quota(refresh()).await;
        let cached = read_quota(client.get(format!("{root}/cards"))).await;
        gateway.abort();
        let _ = gateway.await;
        running.shutdown().await.unwrap();
        vendor.abort();
        let _ = vendor.await;

        for body in std::iter::once(failure).chain(held) {
            assert_eq!(body["data"][0]["error"], "quota sign-in refused", "{body}");
            assert_eq!(body["data"][0]["windows"], json!([]));
            assert!(!body.to_string().contains("agy-access-fixture"));
        }
        assert_eq!(before, 2);
        assert_eq!(count.load(Ordering::Relaxed), 3);
        assert_eq!(local.len(), usize::from(persisted));
        assert_eq!(history["data"].as_array().unwrap().is_empty(), !persisted);
        for body in [recovery, cached] {
            assert!(body["data"][0].get("error").is_none(), "{body}");
            assert_eq!(body["data"][0]["windows"][0]["used"], 70.0);
        }
        let disk: Value =
            serde_json::from_slice(&fs::read(h.path("quotas.json")).unwrap()).unwrap();
        assert_eq!(
            disk[format!("antigravity/{USER}")]["quota"]["windows"][0]["used"],
            70.0
        );
    }
}

async fn read_quota(req: reqwest::RequestBuilder) -> Value {
    req.send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}
