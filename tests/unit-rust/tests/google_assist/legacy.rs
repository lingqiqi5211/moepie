use super::*;
use moepie_core::{
    accounts::{Library, StoredSource},
    logins::Error,
};
use tokio::sync::Notify;

pub(super) const REFRESH_TOKEN: &str = "agy-legacy-refresh-fixture";
pub(super) const RENEWED_ACCESS: &str = "agy-legacy-renewed-fixture";
const LEGACY_ID: &str = "agy-legacy-fixture";
const PROJECT: &str = "legacy-saved-project-fixture";

fn legacy_row() -> Value {
    json!({
        "id": LEGACY_ID, "user": USER, "agent": "antigravity", "on": true,
        "plan": "Existing legacy plan",
        "auth": {
            "access_token": "agy-legacy-expired-fixture",
            "refresh_token": REFRESH_TOKEN,
            "expiry_date": 1,
            "project": PROJECT,
            "extension": {"values": [1, 2]},
        },
        "unrelated": {"preserve": [true, null]},
    })
}

#[test]
fn expired_legacy_antigravity_gateway_grant_is_renewable() {
    let h = TestSandbox::new();
    fs::write(h.path("logins.json"), json!([legacy_row()]).to_string()).unwrap();
    let source = Arc::new(StoredSource(antigravity::ID.into()));
    let store = Arc::new(Library::new(h.home(), Arc::new(Fixed), vec![source]).unwrap());
    let row = store
        .saved(antigravity::ID)
        .unwrap()
        .get(&key(antigravity::ID, LEGACY_ID))
        .unwrap();
    let saved = antigravity::Saved::read(&row).unwrap();
    let now = Fixed.now();
    let (gateway, _) = saved.for_gateway(&row, now).unwrap();
    assert_eq!(gateway.track(), antigravity::Track::Legacy);
    assert!(!gateway.live_at(now));

    let renewal = saved
        .renewable(&row, now)
        .unwrap_or_else(|error| panic!("renewal rejected an expired legacy grant: {error:?}"));
    assert_eq!(renewal.track(), antigravity::Track::Legacy);
    assert!(renewal.observed().unwrap() == gateway.observed().unwrap());
}

#[tokio::test]
async fn expired_legacy_antigravity_renews_in_place_and_forwards_to_saved_project() {
    let legacy = legacy_row();
    let mut sibling = gemini_row();
    sibling["on"] = json!(false);
    let (h, rt, seen, vendor_address, vendor) = runtime(json!([legacy, sibling])).await;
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

    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("fixture response"), "{text}");
    {
        let hits = seen.0.lock().unwrap();
        let token_hits: Vec<_> = hits.iter().filter(|hit| hit.path == "/token").collect();
        assert_eq!(token_hits.len(), 1);
        let form: BTreeMap<_, _> = url::form_urlencoded::parse(&token_hits[0].body).collect();
        assert_eq!(form["grant_type"], "refresh_token");
        assert_eq!(form["refresh_token"], REFRESH_TOKEN);
        assert!(
            form.get("client_id")
                .is_some_and(|value| value == "agy-legacy-client-fixture")
        );
        assert!(
            form.get("client_secret")
                .is_some_and(|value| value == "agy-legacy-secret-fixture")
        );
        let generated: Vec<_> = hits
            .iter()
            .filter(|hit| hit.path.ends_with(":streamGenerateContent"))
            .collect();
        assert_eq!(generated.len(), 1);
        let hit = generated[0];
        assert_eq!(hit.path, "/v1internal:streamGenerateContent");
        assert_eq!(hit.bearer, format!("Bearer {RENEWED_ACCESS}"));
        let body: Value = serde_json::from_slice(&hit.body).unwrap();
        assert_eq!(body["project"], PROJECT);
        assert_eq!(body["model"], "claude-sonnet-4-6");
        assert!(body["request"].is_object());
    }

    let expiry: Timestamp = "2029-12-31T01:00:00Z".parse().unwrap();
    let mut expected = legacy;
    expected["auth"]["access_token"] = json!(RENEWED_ACCESS);
    expected["auth"]["expiry_date"] = json!(expiry.as_millisecond());
    expected["renewed"] = json!(Fixed.now().to_string());
    let rows: Value = serde_json::from_slice(&fs::read(h.path("logins.json")).unwrap()).unwrap();
    assert_eq!(rows, json!([expected, sibling]));
}

#[tokio::test]
async fn legacy_renewal_without_a_cli_or_registration_leaves_the_row_untouched() {
    let mut row = legacy_row();
    // Never take the application registration from the stored credential.
    row["auth"]["client_id"] = json!("untrusted-fixture");
    row["auth"]["client_secret"] = json!("untrusted-fixture");
    let (h, _, seen, source, vendor) = runtime(json!([row])).await;
    let rt = Arc::new(
        Runtime::open(h.home(), Arc::new(Fixed))
            .unwrap()
            .with_google_fixture(Loopback::new(source).unwrap()),
    );
    let target = key(antigravity::ID, LEGACY_ID);
    let saved = rt
        .pin()
        .accounts
        .as_ref()
        .unwrap()
        .saved(antigravity::ID)
        .unwrap()
        .get(&target)
        .unwrap();
    let token = antigravity::Saved::read(&saved)
        .unwrap()
        .renewable(&saved, Fixed.now())
        .unwrap();
    let before = fs::read(h.path("logins.json")).unwrap();
    let hosts = Registry::builtins(&rt).hosts(rt.clone());
    let error = hosts
        .renewals
        .renew(target, token.observed().unwrap())
        .await
        .err();
    hosts.sign_ins.shutdown().await;
    hosts.renewals.shutdown().await;
    vendor.abort();
    assert!(vendor.await.unwrap_err().is_cancelled());
    assert_eq!(error, Some(Error::Unavailable));
    assert!(seen.0.lock().unwrap().is_empty());
    assert_eq!(fs::read(h.path("logins.json")).unwrap(), before);
}

#[tokio::test]
async fn legacy_antigravity_renewal_cannot_overwrite_a_new_unified_sidecar() {
    let requested = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let token_endpoint = {
        let (requested, release) = (requested.clone(), release.clone());
        move || {
            let (requested, release) = (requested.clone(), release.clone());
            async move {
                requested.notify_one();
                release.notified().await;
                Json(json!({"access_token": RENEWED_ACCESS, "expires_in": 3600}))
            }
        }
    };
    let router = Router::new().route("/token", axum::routing::post(token_endpoint));
    let (h, rt, _, _, vendor) = runtime_with(json!([legacy_row()]), router).await;
    let target = key(antigravity::ID, LEGACY_ID);
    let store = rt
        .pin()
        .accounts
        .as_ref()
        .unwrap()
        .saved(antigravity::ID)
        .unwrap();
    let row = store.get(&target).unwrap();
    let (old, _) = antigravity::Saved::read(&row)
        .unwrap()
        .for_gateway(&row, Fixed.now())
        .unwrap();
    let observed = old.observed().unwrap();
    let hosts = Registry::builtins(&rt).hosts(rt.clone());
    let renewal = {
        let renewals = hosts.renewals.clone();
        let target = target.clone();
        tokio::spawn(async move { renewals.renew(target, observed).await })
    };
    tokio::time::timeout(Duration::from_secs(8), requested.notified())
        .await
        .unwrap();

    let mut dual = legacy_row();
    dual["agyUnified"] = agy_row()["agyUnified"].clone();
    let path = h.path("logins.json");
    let edited = json!([dual]).to_string();
    fs::write(&path, &edited).unwrap();
    release.notify_one();

    let result = tokio::time::timeout(Duration::from_secs(8), renewal)
        .await
        .unwrap()
        .unwrap();
    hosts.sign_ins.shutdown().await;
    hosts.renewals.shutdown().await;
    vendor.abort();
    assert!(vendor.await.unwrap_err().is_cancelled());

    assert_eq!(result.err(), Some(Error::Conflict));
    assert_eq!(fs::read_to_string(&path).unwrap(), edited);
    let store = rt
        .pin()
        .accounts
        .as_ref()
        .unwrap()
        .saved(antigravity::ID)
        .unwrap();
    let row = store.get(&target).unwrap();
    let preferred = antigravity::Saved::read(&row)
        .unwrap()
        .renewable(&row, Fixed.now())
        .unwrap();
    assert_eq!(preferred.track(), antigravity::Track::Unified);
    assert_eq!(preferred.auth().access_token, "agy-access-fixture");
}
