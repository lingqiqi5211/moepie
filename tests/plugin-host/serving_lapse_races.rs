use super::*;

#[tokio::test]
async fn plugin_lapse_refresh_refusal_and_new_binding_reuse_the_saved_preference_row() {
    let s = TestSandbox::new();
    start_fixture(&s, false);
    let auth = s.path("plugin-auth.json");
    let mut credentials: Value = serde_json::from_slice(&fs::read(&auth).unwrap()).unwrap();
    credentials[SEAT] = json!({"type":"oauth", "accountId":"person", "access":"synthetic-old",
        "refresh":"synthetic-refresh", "expires":1});
    fs::write(&auth, credentials.to_string()).unwrap();
    let logins = s.path("logins.json");
    let future = r#"{ "wide" : 123456789012345678901234567890 }"#;
    let pin = "fixture-legacy-pin";
    fs::write(&logins, format!(r#"[{FOREIGN},{{"agent":"plugin:{SEAT}","home":"{SEAT}","user":"person","id":"{pin}","on":true,"paused":false,"first":true,"order":7,"future":{future}}}]"#)).unwrap();
    marker(&s, "refresh-refused", true);
    let service = Service::start(&s).await;
    assert_availability(&service, false).await;
    assert_eq!(seat(&service, SEAT, "person").await.id, pin);
    let original = checked_row(&logins, pin, future, true);
    let token = service.token.clone();
    service.close().await;

    marker(&s, "refresh-refused", false);
    let service = Service::open(&s, token).await;
    assert_availability(&service, true).await;
    assert!(service.ask("saved-1").await.status().is_success());
    let mut expired = original;
    expired.as_object_mut().unwrap().remove("lapsed");
    assert_eq!(checked_row(&logins, pin, future, false), expired);
    let saved: Value = serde_json::from_slice(&fs::read(&auth).unwrap()).unwrap();
    assert_eq!(saved[SEAT]["access"], "synthetic-renewed");
    assert_eq!(
        saved["example-local#other"],
        credentials["example-local#other"]
    );
    assert_eq!(seat(&service, SEAT, "person").await.id, pin);
    service.close().await;
}

#[tokio::test]
async fn plugin_lapse_relogin_waits_for_a_usable_binding_before_advertising_models() {
    check_relogin_during_listing(false).await;
}

#[tokio::test]
async fn plugin_lapse_relogin_clears_the_saved_lapse_during_an_earlier_listing() {
    check_relogin_during_listing(true).await;
}

async fn check_relogin_during_listing(start_listing_first: bool) {
    let s = TestSandbox::new();
    start_fixture(&s, false);
    marker(&s, "login-api", true);
    let logins = s.path("logins.json");
    let saved = json!([{"agent":format!("plugin:{SEAT}"),"home":SEAT,
        "id":"fixture-pin","user":"person","on":true,"lapsed":"Sign in again"}]);
    fs::write(&logins, saved.to_string()).unwrap();
    let service = Service::start_with(&s, |p| p.options.patience_seconds = -1).await;
    assert_availability(&service, false).await;
    let left = seat(&service, SEAT, "person").await;
    let mut login = service
        .runtime
        .plugin_login(
            PluginLoginTarget::Existing(left.clone()),
            &provider_revision(&service),
            0,
        )
        .await
        .unwrap();
    login
        .api_key(Default::default(), "synthetic-left".into())
        .await
        .unwrap();
    marker(&s, "list-hold-other", true);
    if start_listing_first {
        // Change the file stamp without changing the saved login. The worker
        // may already be listing the other seat when the login is committed.
        write_atomic(&logins, format!("{saved}\n").as_bytes(), Access::Private).unwrap();
        wait_for_marker(&s, "list-other-held").await;
    }
    login.commit().await.unwrap();
    // Commit acknowledges the credential file. The worker clears the saved
    // lapse separately. Require both events before releasing the model hook.
    let rows = timeout(Duration::from_secs(5), async {
        loop {
            if s.path("list-other-held").is_file() {
                let rows: Vec<Value> = serde_json::from_slice(&fs::read(&logins).unwrap()).unwrap();
                assert_eq!(rows.len(), 1);
                assert_eq!(rows[0]["id"], "fixture-pin");
                if rows[0]["lapsed"].is_null() {
                    break rows;
                }
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the model hook did not pause or the new login was not saved");
    let mut expected = saved;
    expected[0].as_object_mut().unwrap().remove("lapsed");
    assert_eq!(Value::Array(rows), expected);
    service.runtime.reload().unwrap();
    let before = service.list("models", &service.token).await;
    let advertised = before
        .iter()
        .any(|row| row["id"] == "example-local/saved-1");
    assert!(!advertised, "advertised a stale plugin binding");
    assert!(
        before
            .iter()
            .any(|row| row["id"] == "example-local/other-1")
    );
    async fn check_reply(service: &Service, model: &str) {
        let reply = service.ask(model).await;
        assert_eq!(reply.status(), 200);
        let data: Value = serde_json::from_str(&reply.text().await.unwrap()).unwrap();
        assert_eq!(data["choices"][0]["message"]["content"], model);
    }
    check_reply(&service, "other-1").await;
    marker(&s, "list-other-release", true);
    assert_availability(&service, true).await;
    assert_eq!(seat(&service, SEAT, "person").await, left);
    check_reply(&service, "saved-1").await;
    service.close().await;
}

#[tokio::test]
async fn plugin_lapse_model_notice_waits_for_a_replacement_seat_to_publish() {
    let s = TestSandbox::new();
    start_fixture(&s, true);
    let service = Service::start(&s).await;
    assert_availability(&service, true).await;
    let old = seat(&service, SEAT, "person").await;
    let auth = s.path("plugin-auth.json");
    let logins = s.path("logins.json");
    let mut credentials: Value = serde_json::from_slice(&fs::read(&auth).unwrap()).unwrap();
    credentials[SEAT]["__moepieSeat"] = json!("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeef");
    marker(&s, "list-hold-other", true);
    marker(&s, "list-expired", true);
    write_atomic(&auth, credentials.to_string().as_bytes(), Access::Private).unwrap();
    wait_for_marker(&s, "list-other-held").await;
    wait_for_marker(&s, "list-said-reached").await;
    assert!(!logins.exists());
    assert_eq!(seat(&service, SEAT, "person").await, old);
    marker(&s, "list-other-release", true);
    let replacement = timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(raw) = fs::read(&logins) {
                let rows: Vec<Value> = serde_json::from_slice(&raw).unwrap();
                assert_eq!(rows.len(), 1);
                assert!(rows[0]["lapsed"].is_string());
                break rows[0]["id"].as_str().unwrap().to_owned();
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the model notice was lost before its seat was published");
    assert_ne!(replacement, old.id);
    assert_availability(&service, false).await;
    assert_eq!(seat(&service, SEAT, "person").await.id, replacement);
    service.close().await;
}

#[tokio::test]
async fn plugin_lapse_inflight_2xx_and_explicit_renewal_clear_an_existing_lapse() {
    for explicit in [false, true] {
        let s = TestSandbox::new();
        start_fixture(&s, true);
        let service = Service::start(&s).await;
        assert_availability(&service, true).await;
        let left = seat(&service, SEAT, "person").await;
        let logins = s.path("logins.json");
        marker(&s, "http-hold-success", true);
        if explicit {
            marker(&s, "http-explicit-renewed", true);
        }
        {
            let renewed = service.ask("saved-1");
            tokio::pin!(renewed);
            tokio::select! {
                _ = &mut renewed => panic!("the renewal finished before release"),
                () = wait_for_marker(&s, "http-success-held") => {},
            }
            // Another runtime can persist refusal while this request is in flight.
            let saved = json!([{"agent":format!("plugin:{SEAT}"),"home":SEAT,
                "id":left.id,"user":format!("seat-{}",left.id),"on":true,"lapsed":"Sign in again"}]);
            write_atomic(&logins, saved.to_string().as_bytes(), Access::Private).unwrap();
            assert_availability(&service, false).await;
            marker(&s, "http-success-release", true);
            let response = timeout(Duration::from_secs(5), renewed).await.unwrap();
            assert_eq!(response.status().is_success(), !explicit);
            assert!(!response.headers().contains_key("x-magpie-sign-in"));
        }
        assert_availability(&service, true).await;
        let rows: Vec<Value> =
            serde_json::from_slice(&fs::read(s.path("logins.json")).unwrap()).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0]["lapsed"].is_null());
        service.close().await;
    }
}

fn checked_row(path: &std::path::Path, pin: &str, future: &str, lapsed: bool) -> Value {
    let raw = fs::read_to_string(path).unwrap();
    assert!(raw.contains(FOREIGN) && raw.contains(future));
    let rows: Vec<Value> = serde_json::from_str(&raw).unwrap();
    assert_eq!(rows.len(), 2);
    let row = rows.into_iter().find(|row| row["id"] == pin).unwrap();
    assert_eq!(row["on"], true);
    assert_eq!(row["paused"], false);
    assert_eq!(row["first"], true);
    assert_eq!(row["order"], 7);
    assert_eq!(row["lapsed"].is_string(), lapsed);
    row
}

#[tokio::test]
async fn plugin_lapse_unrelated_same_host_sign_in_does_not_discard_pending_evidence() {
    let s = TestSandbox::new();
    start_fixture(&s, true);
    marker(&s, "login-api", true);
    let service = Service::start_with(&s, |p| p.options.patience_seconds = -1).await;
    assert_availability(&service, true).await;
    let right = seat(&service, SEAT, "other").await;
    let auth = s.path("plugin-auth.json");
    marker(&s, "http-throw-expired", true);
    marker(&s, "http-hold", true);
    {
        let request = service.ask("saved-1");
        tokio::pin!(request);
        tokio::select! {
            _ = &mut request => panic!("the older request finished before the test released it"),
            () = wait_for_held(&s) => {},
        }
        let before = fs::metadata(&auth).unwrap().modified().unwrap();
        let mut login = service
            .runtime
            .plugin_login(
                PluginLoginTarget::Existing(right.clone()),
                &provider_revision(&service),
                0,
            )
            .await
            .unwrap();
        login
            .api_key(Default::default(), "synthetic-right".into())
            .await
            .unwrap();
        login.commit().await.unwrap();
        assert!(fs::metadata(&auth).unwrap().modified().unwrap() > before);
        marker(&s, "http-release", true);
        let response = timeout(Duration::from_secs(5), &mut request).await.unwrap();
        assert!(s.path("http-throw-issued").is_file());
        assert!(!response.status().is_success());
        assert!(
            !response
                .text()
                .await
                .unwrap()
                .contains("synthetic-fetch-error")
        );
    }
    assert_availability(&service, false).await;
    assert_eq!(seat(&service, SEAT, "other").await, right);
    assert!(service.ask("other-1").await.status().is_success());
    let rows: Vec<Value> =
        serde_json::from_slice(&fs::read(s.path("logins.json")).unwrap()).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["home"], SEAT);
    service.close().await;
}
