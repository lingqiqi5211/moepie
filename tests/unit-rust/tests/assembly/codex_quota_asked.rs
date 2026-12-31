use super::*;

async fn asked(vendor: &Vendor, caps: [u8; 2], settings: Value) -> Rig {
    let home = Rig::prepare_home(vendor, caps, &[MODEL]);
    let mut settings = settings;
    settings["quotaReads"] = json!("asked");
    fs::write(home.path("settings.json"), settings.to_string()).unwrap();
    Rig::open(vendor, home).await
}

fn visits(vendor: &Vendor) -> Vec<String> {
    vendor
        .calls
        .usage
        .lock()
        .unwrap()
        .iter()
        .map(|(seat, _)| seat.clone())
        .collect()
}

async fn quotas(rig: &Rig, method: reqwest::Method, suffix: &str) -> Value {
    let addr = rig.control.address().unwrap();
    rig.client
        .request(method, format!("http://{addr}/v1/magpie/quotas{suffix}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn f1c_asked_codex_route_uses_local_policy_without_fetching() {
    let vendor = Vendor::start(Expiry::None, 25).await;
    let rig = asked(&vendor, [80, 80], json!({})).await;
    let response = rig.turn(&rig.key(None), None, false).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        response.text().await.unwrap()
    );
    rig.shutdown().await;
    assert_eq!(visits(&vendor), Vec::<String>::new());
}

#[tokio::test]
async fn f1c_asked_codex_credit_policy_still_holds_unknown_seats() {
    let vendor = Vendor::start(Expiry::None, 25).await;
    let rig = asked(
        &vendor,
        [0, 0],
        json!({"codexNoCredits":[MAIL, SECOND_USER]}),
    )
    .await;
    let response = rig.turn(&rig.key(None), None, false).await;
    let status = response.status();
    rig.shutdown().await;
    assert_eq!(visits(&vendor), Vec::<String>::new());
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn f1c_asked_codex_get_stays_kept_and_refresh_is_targeted() {
    let vendor = Vendor::start(Expiry::None, 25).await;
    let rig = asked(&vendor, [80, 80], json!({})).await;
    for suffix in ["?kept=1", "/cards", "/history", ""] {
        quotas(&rig, reqwest::Method::GET, suffix).await;
    }
    let before = visits(&vendor);
    let refresh = quotas(
        &rig,
        reqwest::Method::POST,
        "/refresh?provider=codex&user=a%40example.invalid",
    )
    .await;
    let live = quotas(&rig, reqwest::Method::GET, "").await;
    let kept = quotas(&rig, reqwest::Method::GET, "?kept=1").await;
    rig.shutdown().await;
    assert_eq!(before, Vec::<String>::new());
    assert_eq!(visits(&vendor), ["ws-one"]);
    for reading in [refresh, live, kept] {
        let card = &reading["data"][0];
        assert_eq!(card["pin"], "codex/one");
        assert_eq!(card["windows"][0]["used"], 25.0);
    }
}

#[tokio::test(start_paused = true)]
async fn f1c_asked_codex_warm_timer_does_not_fetch_uncached_quota() {
    let vendor = Vendor::start(Expiry::None, 25).await;
    let rig = asked(
        &vendor,
        [0, 0],
        json!({
            "codexWarmup":"week",
            "codexAutoReset":[SECOND_USER], "codexAutoResetOnly":{(SECOND_USER):"expiring"}
        }),
    )
    .await;
    tokio::task::yield_now().await;
    tokio::time::advance(Duration::from_secs(180)).await;
    tokio::time::resume();
    timeout(Duration::from_secs(5), async {
        while !visits(&vendor).iter().any(|seat| seat == "ws-two") {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the worker must reach the opted-in expiry check");
    rig.shutdown().await;
    assert_eq!(visits(&vendor), ["ws-two"]);
}

#[tokio::test]
async fn f1c_asked_codex_refusal_reads_only_the_rejected_workspace_once() {
    let vendor = Vendor::start(Expiry::None, 25).await;
    let rig = asked(&vendor, [0, 0], json!({})).await;
    vendor.calls.quota_refusals.lock().unwrap()[0] = 1;
    let response = rig.turn(&rig.key(Some("one")), Some("one"), false).await;
    assert_eq!(
        response.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        response.text().await.unwrap()
    );
    timeout(Duration::from_secs(4), async {
        while visits(&vendor).is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("quota refusal should schedule one usage read");
    let response = rig.turn(&rig.key(Some("two")), Some("two"), false).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        response.text().await.unwrap()
    );
    quotas(&rig, reqwest::Method::GET, "").await;
    rig.shutdown().await;
    assert_eq!(visits(&vendor), ["ws-one"]);
}
