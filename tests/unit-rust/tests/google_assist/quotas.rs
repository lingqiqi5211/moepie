use super::*;
use tokio::{sync::Notify, time::timeout};

#[path = "quota_outcomes.rs"]
mod outcomes;
#[path = "quota_provenance.rs"]
mod provenance;

#[tokio::test]
async fn f1c_asked_google_routes_with_models_and_leaves_quota_to_refresh() {
    let (home, rt, seen, upstream, vendor) = runtime(json!([agy_row()])).await;
    fs::write(home.path("settings.json"), r#"{"quotaReads":"asked"}"#).unwrap();
    rt.reload().unwrap();
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{upstream}/metadata"))
    })
    .await
    .unwrap();
    let (addr, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let client = client();
    let base = format!("http://{addr}/v1/magpie/quotas");
    let count = || {
        seen.0
            .lock()
            .unwrap()
            .iter()
            .filter(|hit| hit.path.ends_with(":fetchQuotaStatus"))
            .count()
    };
    let turn = ask(&client, addr, "antigravity/claude-sonnet-4-6", "").await;
    assert_eq!(
        turn.status(),
        StatusCode::OK,
        "{}",
        turn.text().await.unwrap()
    );
    assert_eq!(seen.generated().len(), 1);
    let pending = count();
    let refresh: Value = client
        .post(format!("{base}/refresh?provider=antigravity&user={USER}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let report: Value = client
        .get(base)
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
    assert_eq!(
        pending, 0,
        "inference must avoid the optional quota endpoint"
    );
    assert_eq!(count(), 1);
    assert_eq!(
        report["data"][0]["windows"][0]["used"],
        refresh["data"][0]["windows"][0]["used"]
    );
    assert_eq!(report["data"][0]["windows"][0]["used"], 100.0);
}

#[tokio::test]
async fn f1a_google_refresh_and_kept_use_the_existing_google_reader() {
    let (h, rt, seen, vendor_address, vendor) = runtime(json!([agy_row()])).await;
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{vendor_address}/metadata"))
    })
    .await
    .unwrap();
    let (addr, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let count = || {
        seen.0
            .lock()
            .unwrap()
            .iter()
            .filter(|hit| hit.path.ends_with(":fetchQuotaStatus"))
            .count()
    };
    let client = client();
    let base = format!("http://{addr}/v1/magpie/quotas");
    let malformed = client.get(format!("{base}/")).send().await.unwrap();
    assert_eq!(malformed.status(), StatusCode::NOT_FOUND);
    let history = client.get(format!("{base}/history")).send().await.unwrap();
    assert_eq!(history.status(), StatusCode::OK);
    assert_eq!(count(), 0);
    let kept: Value = client
        .get(format!("{base}?kept=1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let initial = count();
    let refreshed: Value = client
        .post(format!("{base}/refresh?provider=antigravity&user={USER}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let kept_again: Value = client
        .get(format!("{base}?kept=1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let final_count = count();
    gateway.abort();
    assert!(gateway.await.unwrap_err().is_cancelled());
    running.shutdown().await.unwrap();
    vendor.abort();
    assert!(vendor.await.unwrap_err().is_cancelled());

    assert_eq!(kept["data"], json!([]));
    assert_eq!(initial, 0);
    assert_eq!(refreshed["data"][0]["pin"], "antigravity/agy-fixture");
    assert_eq!(refreshed["data"][0]["windows"][0]["used"], 100.0);
    assert_eq!(kept_again["data"][0]["windows"][0]["remaining"], 0.0);
    assert_eq!(final_count, 1);
    let saved = fs::read_to_string(h.path("quotas.json")).unwrap();
    for text in [saved, refreshed.to_string(), kept_again.to_string()] {
        assert!(!text.contains("agy-access-fixture"));
        assert!(!text.contains("discovered-project"));
    }
}

#[tokio::test]
async fn f1a_d2_google_keeps_a_unique_legacy_recent_window_without_history() {
    let (h, rt, _, upstream, vendor) = runtime(json!([agy_row()])).await;
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{upstream}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let root = format!("http://{address}/v1/magpie/quotas");
    let client = client();
    assert!(
        client
            .get(&root)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    gateway.abort();
    assert!(gateway.await.unwrap_err().is_cancelled());
    running.shutdown().await.unwrap();
    let mut saved: Value =
        serde_json::from_slice(&fs::read(h.path("quotas.json")).unwrap()).unwrap();
    let row = saved[format!("antigravity/{USER}")]
        .as_object_mut()
        .unwrap();
    row.remove("account_id");
    let newer_sample = Fixed.now().checked_sub(Duration::from_secs(60)).unwrap();
    row.insert("at".into(), json!(newer_sample.to_string()));
    row.get_mut("quota").unwrap()["readAt"] = json!(newer_sample.to_string());
    for win in row.get_mut("quota").unwrap()["windows"]
        .as_array_mut()
        .unwrap()
    {
        let reset: Timestamp = win["resetsAt"].as_str().unwrap().parse().unwrap();
        win["used"] = json!(70.0);
        win["resetsAt"] = json!(
            reset
                .checked_add(Duration::from_secs(3600))
                .unwrap()
                .to_string()
        );
    }
    fs::write(h.path("quotas.json"), saved.to_string()).unwrap();
    fs::remove_file(h.path("quota-history.json")).unwrap();
    let rt = Arc::new(
        Runtime::open(h.home(), Arc::new(Fixed))
            .unwrap()
            .with_google_fixture(Loopback::new(upstream).unwrap()),
    );
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{upstream}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let card: Value = client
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
    assert_eq!(card["data"][0]["windows"][0]["used"], 70.0);
    assert!(!h.path("quota-history.json").exists());
}

#[tokio::test]
async fn f1a_google_quota_read_does_not_pin_the_account_switch() {
    quota_read_during_switch(false).await;
}

#[tokio::test]
async fn f1a_d2_hot_quota_read_does_not_return_the_replaced_seat() {
    quota_read_during_switch(true).await;
}

async fn quota_read_during_switch(warm: bool) {
    let started = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let delayed = axum::routing::get({
        let (started, resume) = (started.clone(), resume.clone());
        move || {
            let (started, resume) = (started.clone(), resume.clone());
            async move {
                started.notify_one();
                resume.notified().await;
                QUOTA
            }
        }
    });
    let routes = Router::new().route("/v1alpha:fetchQuotaStatus", delayed);
    let (h, rt, _, source, vendor) = runtime_with(json!([agy_row()]), routes).await;
    let seed = json!({format!("antigravity/{USER}"):{
        "at":"2026-01-01T00:00:00Z","quota":{
            "provider":"antigravity","user":USER,"windows":[{"name":"Weekly","used":42}]
        }
    }})
    .to_string();
    if warm {
        fs::write(h.path("quotas.json"), &seed).unwrap();
    }
    let running = Running::with_host(rt.clone(), Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{source}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let client = client();
    let root = format!("http://{address}/v1/magpie");
    if warm {
        let kept: Value = client
            .get(format!("{root}/quotas?kept=1"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(kept["data"][0]["pin"], "antigravity/agy-fixture");
    }
    let read = client
        .post(format!(
            "{root}/quotas/refresh?provider=antigravity&user={USER}"
        ))
        .send();
    let switch = async {
        timeout(Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        let mut replacement = agy_row();
        replacement["id"] = json!("agy-new-seat");
        replacement["user"] = json!("new@example.invalid");
        let path = h.path("logins.json");
        let (runtime, replacement) = (rt.clone(), json!([replacement]).to_string());
        timeout(
            Duration::from_secs(5),
            tokio::task::spawn_blocking(move || {
                fs::write(path, replacement).unwrap();
                runtime.reload().unwrap();
            }),
        )
        .await
        .unwrap()
        .unwrap();
        let accounts = timeout(
            Duration::from_secs(5),
            client
                .get(format!("{root}/accounts?provider=antigravity"))
                .send(),
        )
        .await
        .unwrap()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
        let kept = timeout(
            Duration::from_secs(5),
            client.get(format!("{root}/quotas?kept=1")).send(),
        )
        .await
        .unwrap()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
        resume.notify_one();
        (accounts, kept)
    };
    let (read, (accounts, kept)) = tokio::join!(read, switch);
    let read: Value = read.unwrap().json().await.unwrap();
    gateway.abort();
    assert!(gateway.await.unwrap_err().is_cancelled());
    running.shutdown().await.unwrap();
    vendor.abort();
    assert!(vendor.await.unwrap_err().is_cancelled());
    assert_eq!(accounts["data"][0]["pin"], "antigravity/agy-new-seat");
    assert_eq!(kept["data"], json!([]));
    assert_eq!(read["data"], json!([]));
    if warm {
        assert_eq!(fs::read_to_string(h.path("quotas.json")).unwrap(), seed);
    } else {
        assert!(!h.path("quotas.json").exists());
    }
}
