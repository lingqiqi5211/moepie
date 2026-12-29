use super::*;

#[path = "active_writer.rs"]
mod active_writer;
use active_writer::ActiveWriter;

#[path = "serving_lapse_move.rs"]
mod moving;
#[path = "serving_lapse_races.rs"]
mod races;

const FOREIGN: &str = r#"{ "agent" : "other", "id" : "foreign", "future" : { "counter" : 123456789012345678901234567890 } }"#;
const SEAT: &str = "example-local";
const ACCOUNT_PATH: &str = "magpie/accounts?provider=example-local";

fn start_fixture(s: &TestSandbox, nonce: bool) {
    fs::write(s.path("fixture.ts"), include_bytes!("serving_lapse.ts")).unwrap();
    let mut left = json!({"type":"api","accountId":"person","key":"synthetic-left"});
    if nonce {
        left["__moepieSeat"] = json!("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
    }
    fs::write(
        s.path("plugin-auth.json"),
        json!({(SEAT):left,"example-local#other":{"type":"api","key":"synthetic-right","accountId":"other"}})
            .to_string(),
    )
    .unwrap();
    install(s, 1, false);
}

fn marker(s: &TestSandbox, name: &str, value: bool) {
    if value {
        fs::write(s.path(name), b"1").unwrap();
    } else {
        fs::remove_file(s.path(name)).unwrap();
    }
}

async fn assert_availability(s: &Service, available: bool) {
    timeout(Duration::from_secs(15), async {
        loop {
            let rows = s.list("models", &s.token).await;
            let has = |id: &str| rows.iter().any(|row| row["id"] == id);
            if has("example-local/other-1") && has("example-local/saved-1") == available {
                break;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("seat did not publish availability {available}"));
}

async fn wait_for_held(s: &TestSandbox) {
    wait_for_marker(s, "http-held").await;
}

async fn wait_for_marker(s: &TestSandbox, name: &str) {
    timeout(Duration::from_secs(5), async {
        while !s.path(name).is_file() {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the older request did not enter the plugin");
}

async fn refused(s: &Service) -> u16 {
    let response = s.ask("saved-1").await;
    let status = response.status();
    assert!(!status.is_success());
    assert!(!response.headers().contains_key("x-magpie-sign-in"));
    assert!(!response.text().await.unwrap().contains("synthetic-"));
    status.as_u16()
}

#[tokio::test]
async fn plugin_lapse_from_request_survives_reopen_and_is_cleared_by_model_evidence() {
    let s = TestSandbox::new();
    start_fixture(&s, true);
    let logins = s.path("logins.json");
    let original = format!("[\n  {FOREIGN}\n]\n");
    fs::write(&logins, &original).unwrap();
    let service = Service::start(&s).await;
    let left = seat(&service, SEAT, "person").await;
    let right = seat(&service, SEAT, "other").await;
    assert_availability(&service, true).await;
    assert!(service.ask("saved-1").await.status().is_success());
    assert_eq!(fs::read_to_string(&logins).unwrap(), original);

    for name in ["http-kept", "http-model"] {
        marker(&s, name, true);
        refused(&service).await;
        marker(&s, name, false);
        assert_eq!(fs::read_to_string(&logins).unwrap(), original, "{name}");
        assert_availability(&service, true).await;
    }
    let token = service.token.clone();
    service.close().await;
    let service = Service::open(&s, token.clone()).await;
    assert_availability(&service, true).await;
    marker(&s, "http-expired", true);
    refused(&service).await;
    assert!(s.path("http-expired-reached").is_file());
    assert_availability(&service, false).await;
    let raw = fs::read_to_string(&logins).unwrap();
    assert!(raw.contains(FOREIGN));
    assert!(!raw.contains("synthetic-"));
    let rows: Vec<Value> = serde_json::from_str(&raw).unwrap();
    assert_eq!(rows.len(), 2);
    let saved = rows.iter().find(|row| row["id"] == left.id).unwrap();
    assert_eq!(saved["agent"], "plugin:example-local");
    assert_eq!(saved["home"], SEAT);
    assert!(
        saved["lapsed"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    assert!(service.ask("other-1").await.status().is_success());
    assert_eq!(fs::read_to_string(&logins).unwrap(), raw);
    service.close().await;

    let extra = r#"{ "counter" : 987654321098765432109876543210 }"#;
    let raw = raw.replacen(
        "\"lapsed\"",
        &format!("\"futurePatch\":{extra},\"lapsed\""),
        1,
    );
    fs::write(&logins, &raw).unwrap();
    marker(&s, "http-expired", false);
    marker(&s, "http-saved-reached", false);
    let service = Service::open(&s, token.clone()).await;
    assert_availability(&service, false).await;
    refused(&service).await;
    assert!(!s.path("http-saved-reached").exists());
    assert_eq!(seat(&service, SEAT, "person").await, left);
    assert_eq!(seat(&service, SEAT, "other").await, right);
    let accounts = service.list(ACCOUNT_PATH, &token).await;
    assert!(
        accounts
            .iter()
            .any(|row| row["id"] == left.id && row["on"] == false)
    );
    assert_eq!(fs::read_to_string(&logins).unwrap(), raw);
    policy(&s, json!(true));
    service
        .wait_for("lapse during discovery off", Some("free-2"))
        .await;
    assert_eq!(fs::read_to_string(&logins).unwrap(), raw);
    policy(&s, json!(false));
    assert_availability(&service, false).await;
    assert_eq!(seat(&service, SEAT, "person").await, left);
    assert_eq!(fs::read_to_string(&logins).unwrap(), raw);
    service.close().await;

    marker(&s, "list-renewed", true);
    let service = Service::open(&s, token.clone()).await;
    timeout(Duration::from_secs(15), async {
        loop {
            let data = fs::read_to_string(&logins).unwrap();
            assert!(data.contains(FOREIGN));
            assert!(data.contains(extra));
            let rows: Vec<Value> = serde_json::from_str(&data).unwrap();
            if rows
                .iter()
                .any(|row| row["id"] == left.id && row["lapsed"].is_null())
            {
                break;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("renewed model hook did not clear the saved lapse");
    service.close().await;
    marker(&s, "list-renewed", false);
    let service = Service::open(&s, token).await;
    assert_availability(&service, true).await;
    assert_eq!(seat(&service, SEAT, "person").await, left);
    assert!(service.ask("saved-1").await.status().is_success());
    service.close().await;
}

#[tokio::test]
async fn plugin_lapse_worker_retries_after_a_busy_auth_marker_without_a_new_notice() {
    let s = TestSandbox::new();
    start_fixture(&s, true);
    let service = Service::start(&s).await;
    assert_availability(&service, true).await;
    let left = seat(&service, SEAT, "person").await;
    let token = service.token.clone();
    service.close().await;

    let logins = s.path("logins.json");
    let original = json!([{"id":left.id,"agent":"plugin:example-local","home":SEAT,
        "user":"person","on":true,"lapsed":"Sign in again","future":[1,2]}]);
    fs::write(&logins, original.to_string()).unwrap();
    let writer = ActiveWriter::hold(s.path("plugin-auth.json.lock"), b"synthetic active writer");
    marker(&s, "list-renewed", true);
    let service = Service::open(&s, token).await;
    assert_availability(&service, false).await;
    assert!(s.path("list-said-reached").is_file());
    assert_eq!(fs::read_to_string(&logins).unwrap(), original.to_string());
    assert_eq!(
        fs::read(s.path("plugin-auth.json.lock")).unwrap(),
        b"synthetic active writer"
    );
    marker(&s, "list-renewed", false);
    writer.release();
    let mut expected = original;
    expected[0].as_object_mut().unwrap().remove("lapsed");
    timeout(Duration::from_secs(5), async {
        loop {
            let saved: Value = serde_json::from_slice(&fs::read(&logins).unwrap()).unwrap();
            if saved == expected {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the worker did not retry the existing notice");
    assert_availability(&service, true).await;
    service.close().await;
}

#[tokio::test]
async fn plugin_lapse_relogin_preserves_the_seat_and_rejects_other_hosts_older_evidence() {
    let s = TestSandbox::new();
    start_fixture(&s, true);
    marker(&s, "login-api", true);
    let auth = s.path("plugin-auth.json");
    fs::write(
        &auth,
        r#"{"example-local":{"type":"api","key":"synthetic-left","accountId":"person","__moepieSeat":"aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"},"example-local#other":{"type":"api","key":"synthetic-right","accountId":"other"}}"#,
    )
    .unwrap();
    let original = serde_json::from_slice::<Value>(&fs::read(&auth).unwrap()).unwrap();
    let service = Service::start_with(&s, |p| p.options.patience_seconds = -1).await;
    assert_availability(&service, true).await;
    let left = seat(&service, SEAT, "person").await;
    let peer = Service::open(&s, service.token.clone()).await;
    assert_availability(&peer, true).await;
    marker(&s, "http-hold", true);
    {
        let request = peer.ask("saved-1");
        tokio::pin!(request);
        tokio::select! {
            _ = &mut request => panic!("the older request finished before the test released it"),
            () = wait_for_held(&s) => {},
        }
        marker(&s, "http-expired", true);
        let status = refused(&service).await;
        assert!(
            s.path("http-expired-reached").is_file(),
            "initial refusal did not reach the plugin, status {status}"
        );
        assert_eq!(status, 401);
        assert_availability(&service, false).await;
        marker(&s, "http-expired", false);
        let revision = provider_revision(&service);
        let mut login = service
            .runtime
            .plugin_login(PluginLoginTarget::Existing(left.clone()), &revision, 0)
            .await
            .unwrap();
        login
            .api_key(Default::default(), "synthetic-left".into())
            .await
            .unwrap();
        login.commit().await.unwrap();
        assert_availability(&service, true).await;
        assert_eq!(seat(&service, SEAT, "person").await, left);
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&auth).unwrap()).unwrap(),
            original
        );
        let logins = s.path("logins.json");
        let recovered = fs::read(&logins).unwrap();
        marker(&s, "http-release", true);
        let response = timeout(Duration::from_secs(5), &mut request).await.unwrap();
        assert!(!response.status().is_success());
        assert!(!response.headers().contains_key("x-magpie-sign-in"));
        marker(&s, "http-hold", false);
        assert_availability(&service, true).await;
        assert_eq!(fs::read(&logins).unwrap(), recovered);
    }
    peer.close().await;
    marker(&s, "http-held", false);
    marker(&s, "http-hold", true);
    let status = refused(&service).await;
    assert!(
        s.path("http-held").is_file(),
        "new refusal did not reach the plugin after re-login, status {status}"
    );
    assert_eq!(status, 403);
    assert_availability(&service, false).await;
    service.close().await;
}

#[tokio::test]
async fn plugin_lapse_checks_discovery_again_before_writing_request_evidence() {
    for settings in [b"{broken".as_slice(), br#"{"noAccountDiscovery":true}"#] {
        let s = TestSandbox::new();
        start_fixture(&s, true);
        let logins = s.path("logins.json");
        let good = format!("[\n  {FOREIGN}\n]\n");
        fs::write(&logins, &good).unwrap();
        let service = Service::start(&s).await;
        assert_availability(&service, true).await;
        marker(&s, "http-hold", true);
        {
            let request = service.ask("saved-1");
            tokio::pin!(request);
            tokio::select! {
                _ = &mut request => panic!("the older request finished before the test released it"),
                () = wait_for_held(&s) => {},
            }
            write_atomic(&s.path("settings.json"), settings, Access::Private).unwrap();
            marker(&s, "http-release", true);
            let response = timeout(Duration::from_secs(5), &mut request).await.unwrap();
            assert!(!response.status().is_success());
            assert!(!response.headers().contains_key("x-magpie-sign-in"));
        }
        service.close().await;
        assert_eq!(fs::read_to_string(&logins).unwrap(), good);
        assert!(!s.path("logins.json.bak").exists());
    }
}

#[tokio::test]
async fn plugin_lapse_leaves_a_damaged_primary_and_public_seats_read_only() {
    let s = TestSandbox::new();
    start_fixture(&s, false);
    let logins = s.path("logins.json");
    let backup = s.path("logins.json.bak");
    let good = format!("[\n  {FOREIGN}\n]\n");
    let bad = b"[broken primary\r\n";
    fs::write(&logins, bad).unwrap();
    fs::write(&backup, &good).unwrap();
    let service = Service::start(&s).await;
    assert_availability(&service, true).await;
    marker(&s, "http-expired", true);
    refused(&service).await;
    assert!(s.path("http-expired-reached").is_file());
    assert_eq!(fs::read(&logins).unwrap(), bad);
    assert_eq!(fs::read_to_string(&backup).unwrap(), good);
    assert!(!s.path("logins.json.lock").exists());
    let token = service.token.clone();
    service.close().await;

    fs::write(&logins, &good).unwrap();
    policy(&s, json!(true));
    let service = Service::open(&s, token).await;
    service.wait_for("public lapse", Some("free-2")).await;
    let response = service.ask("free-2").await;
    assert!(!response.status().is_success());
    assert!(!response.headers().contains_key("x-magpie-sign-in"));
    assert!(s.path("public-expired-reached").is_file());
    service.wait_for("public seat kept", Some("free-2")).await;
    assert_eq!(fs::read_to_string(&logins).unwrap(), good);
    assert_eq!(fs::read_to_string(&backup).unwrap(), good);
    assert!(!s.path("logins.json.lock").exists());
    service.close().await;
}
