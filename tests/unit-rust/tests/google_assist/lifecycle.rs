use super::*;
use tokio::{sync::Notify, time::timeout};

#[tokio::test]
async fn changing_project_leaves_the_old_window_with_the_old_project() {
    let mut row = gemini_row();
    row["auth"]["expiry_date"] = json!(4_102_444_800_000_i64);
    row["project"] = json!("old-project");
    let (h, rt, seen, source, vendor) = runtime(json!([row, agy_row()])).await;
    let running = Running::with_host(rt.clone(), Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{source}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let client = client();
    let model = "gemini/gemini-3.5-flash";
    let other = "antigravity/gemini-3.7-flash";
    for seat in [
        key("gemini", "gemini-fixture"),
        key("antigravity", "agy-fixture"),
    ] {
        let reading = google_usage(&rt, &seat).await.unwrap();
        assert!(
            reading
                .windows
                .iter()
                .any(|w| w.remaining == 0. && w.resets == Some(RESET.parse().unwrap()))
        );
    }
    let first = ask_prompt(&client, address, model, "low", "quota-fixture").await;
    assert_eq!(first.status(), StatusCode::TOO_MANY_REQUESTS);
    let blocked = ask(&client, address, model, "low").await;
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(blocked.headers()["retry-after"], "18000");
    assert_eq!(
        ask(&client, address, other, "low").await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
    let initial = seen.generated();
    assert_eq!(initial.len(), 2);
    assert_eq!(initial[0]["project"], "old-project");
    google_project::Edit::open(h.home(), Arc::new(Fixed), "gemini", USER)
        .unwrap()
        .set("new-project")
        .unwrap();
    rt.reload().unwrap();
    let switched = ask(&client, address, model, "low").await;
    let status = switched.status();
    let text = switched.text().await.unwrap();
    let untouched = ask(&client, address, other, "low").await;
    gateway.abort();
    let _ = gateway.await;
    running.shutdown().await.unwrap();
    vendor.abort();
    let _ = vendor.await;
    assert_eq!(
        status,
        StatusCode::OK,
        "old quota blocked the new project: {text}"
    );
    assert_eq!(untouched.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(untouched.headers()["retry-after"], "18000");
    let after = seen.generated();
    assert_eq!(after.len(), 3);
    assert_eq!(after[2]["project"], "new-project");
}

#[tokio::test]
async fn retry_does_not_reuse_a_google_body_after_a_project_edit() {
    for change in [false, true] {
        let first = Arc::new(Notify::new());
        let resume = Arc::new(Notify::new());
        let projects = Arc::new(Mutex::new(Vec::new()));
        let routes = Router::new().route(
            "/v1internal:streamGenerateContent",
            axum::routing::post({
                let (first, resume, projects) = (first.clone(), resume.clone(), projects.clone());
                move |Json(body): Json<Value>| {
                    let (first, resume, projects) = (first.clone(), resume.clone(), projects.clone());
                    async move {
                        let attempt = {
                            let mut sent = projects.lock().unwrap();
                            sent.push(body["project"].as_str().unwrap().to_owned());
                            sent.len()
                        };
                        if attempt == 1 {
                            first.notify_one();
                            resume.notified().await;
                            return (StatusCode::BAD_REQUEST, "Thinking level HIGH is not supported")
                                .into_response();
                        }
                        (
                            [("content-type", "text/event-stream")],
                            "data: {\"response\":{\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"ok\"}]},\"finishReason\":\"STOP\"}]}}\n\n",
                        )
                            .into_response()
                    }
                }
            }),
        );
        let mut row = gemini_row();
        row["auth"]["expiry_date"] = json!(4_102_444_800_000_i64);
        row["project"] = json!("initial-project");
        let (h, rt, _, source, vendor) = runtime_with(json!([row]), routes).await;
        let running = Running::with_host(rt.clone(), Default::default(), None, |r| {
            Workers::with_metadata(r, format!("http://{source}/metadata"))
        })
        .await
        .unwrap();
        let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
        let client = client();
        let model = "gemini/gemini-3.5-flash";
        let (response, ()) = tokio::join!(ask(&client, address, model, "high"), async {
            timeout(Duration::from_secs(5), first.notified())
                .await
                .unwrap();
            if change {
                google_project::Edit::open(h.home(), Arc::new(Fixed), "gemini", USER)
                    .unwrap()
                    .set("second-project")
                    .unwrap();
                rt.reload().unwrap();
            }
            resume.notify_one();
        });
        let status = response.status();
        let text = response.text().await.unwrap();
        let sent = projects.lock().unwrap().clone();
        if change {
            let next = ask(&client, address, model, "low").await;
            assert_eq!(next.status(), StatusCode::OK);
            let _ = next.bytes().await.unwrap();
        }
        gateway.abort();
        let _ = gateway.await;
        running.shutdown().await.unwrap();
        vendor.abort();
        let _ = vendor.await;
        if change {
            assert_eq!(
                sent,
                ["initial-project"],
                "retried after editing the project"
            );
            assert!(!status.is_success(), "{text}");
            assert_eq!(
                *projects.lock().unwrap(),
                ["initial-project", "second-project"]
            );
        } else {
            assert_eq!(status, StatusCode::OK, "{text}");
            assert_eq!(sent, ["initial-project", "initial-project"]);
        }
    }
}

#[tokio::test]
async fn shutdown_reaps_inflight_google_readings() {
    let started = Arc::new(Notify::new());
    let wait = started.clone();
    let routes = Router::new().route(
        "/v1alpha:fetchQuotaStatus",
        axum::routing::get(move || {
            let wait = wait.clone();
            async move {
                wait.notify_one();
                std::future::pending::<StatusCode>().await
            }
        }),
    );
    let (_h, rt, seen, source, vendor) = runtime_with(json!([agy_row()]), routes).await;
    let lifetime = Arc::downgrade(&rt);
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{source}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let response = ask(&client(), address, "antigravity/claude-sonnet-4-6", "low").await;
    assert_eq!(response.status(), StatusCode::OK);
    let _ = response.bytes().await.unwrap();
    timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("no pending quota request");
    assert_eq!(seen.generated().len(), 1);
    gateway.abort();
    let _ = gateway.await;
    timeout(Duration::from_secs(8), running.shutdown())
        .await
        .unwrap()
        .unwrap();
    // The fake quota server never replied. No background task may still own
    // this runtime after the listener, its workers and the account host exit.
    let retained = lifetime.strong_count();
    vendor.abort();
    let _ = vendor.await;
    assert_eq!(retained, 0, "quota task survived gateway shutdown");
}
