use super::{
    wallet_modes::{FIRST, OTHER, SECOND, caller, provider},
    *,
};
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
};
use moepie_core::{
    outage::Served,
    quotas::key::{self, Kind},
};
use moepie_unit_tests::ManualClock;

const LIVE: &str = "/v1/magpie/quotas";
const REFRESH: &str = "/v1/magpie/quotas/refresh";

fn check(row: &Value, at: Option<Timestamp>, last: bool) {
    let expected = at.map(|t| json!(t.to_string()));
    assert_eq!(row.get("lastServedAt"), expected.as_ref(), "{row}");
    assert_eq!(row.get("last"), last.then_some(&Value::Bool(true)), "{row}");
}

#[tokio::test]
async fn only_successful_answers_stamp_live_kept_refresh_and_raw_cards() {
    let h = shared();
    let peer = socket().await;
    let addr = peer.local_addr().unwrap();
    provider(&h, "wallet", addr, &[FIRST]);
    provider(&h, "unserved", addr, &[OTHER]);
    let app = Router::new().route("/v1/usage", get(|| async {
        Json(json!({"mode":"quota_limited","rate_limits":[{"window":"5h","used":1,"limit":8}]}))
    })).route(CHAT, post(|headers: HeaderMap| async move {
        if headers["authorization"] == format!("Bearer {FIRST}") {
            (StatusCode::OK, Json(json!({"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ready"},"finish_reason":"stop"}]})))
        } else {
            (StatusCode::BAD_REQUEST, Json(json!({"error":{"message":"invalid input"}})))
        }
    }));
    let vendor = tokio::spawn(async move { axum::serve(peer, app).await.unwrap() });
    let clock = Arc::new(ManualClock::at("2030-02-03T12:34:56.123Z"));
    let at = clock.now();
    let start = || {
        TestServer::start_runtime(
            Arc::new(Runtime::open(h.home(), clock.clone()).unwrap()),
            environment(),
        )
    };
    let server = start().await;
    let ask = |model| {
        server
            .request(Method::POST, CHAT)
            .json(&json!({"model":model,"messages":[{"role":"user","content":"hi"}]}))
    };
    let before = reply(server.request(Method::GET, LIVE), 200).await;
    let good = reply(ask("wallet/m"), 200).await;
    clock.advance(Duration::from_secs(2).try_into().unwrap());
    let bad = ask("unserved/m").send().await.unwrap().status();
    let live = reply(server.request(Method::GET, LIVE), 200).await;
    let refreshed = reply(server.request(Method::POST, REFRESH), 200).await;
    let raw = reply(server.request(Method::GET, CARDS), 200).await;
    let kept = reply(server.request(Method::GET, KEPT), 200).await;
    server.end().await;
    let server = start().await;
    let restored = reply(server.request(Method::GET, KEPT), 200).await;
    server.end().await;
    vendor.abort();
    assert!(vendor.await.unwrap_err().is_cancelled());
    assert_eq!(good["choices"][0]["message"]["content"], "ready");
    assert_eq!(bad, StatusCode::BAD_REQUEST);
    assert!(
        !fs::read_to_string(h.path("quotas.json"))
            .unwrap()
            .contains("lastServedAt")
    );
    for (body, expected, report) in [
        (before, None, false),
        (live, Some(at), true),
        (kept, Some(at), true),
        (restored, Some(at), true),
        (refreshed, Some(at), false),
        (raw, Some(at), false),
    ] {
        let rows = body["data"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{body}");
        let find = |id: &str| rows.iter().find(|row| row["provider"] == id).unwrap();
        check(find("unserved"), None, false);
        check(find("wallet"), expected, report);
    }
}

#[tokio::test]
async fn held_reports_mark_both_visible_ties_without_borrowing_a_hidden_key_time() {
    key_times(false).await;
}

#[tokio::test]
async fn identical_key_labels_keep_distinct_times_and_require_both_grants() {
    key_times(true).await;
}

async fn key_times(same_label: bool) {
    let h = shared();
    let p = provider(
        &h,
        "wallet",
        "127.0.0.1:1".parse().unwrap(),
        &[FIRST, SECOND],
    );
    if same_label {
        let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
        let revision = file.snapshot().get("wallet").unwrap().revision();
        file.update("wallet", &revision, |row| {
            for key in &mut row.keys {
                key.label = Some("Work".into());
            }
            Ok(())
        })
        .unwrap();
    }
    let now = SystemClock.now();
    let earlier = now.checked_sub(Duration::from_secs(60)).unwrap();
    let mut cards = json!({});
    let mut times = json!({});
    for (k, at) in p.keys.iter().zip([earlier, now]) {
        times[Served::id("wallet", "", &k.id)] = json!(at.to_string());
        let user = if same_label {
            "Work".into()
        } else {
            key::key_owner(&p, k, now).legacy_user
        };
        for kind in [Kind::Plan, Kind::Balance] {
            let tag = format!("wallet/{}", key::key_tag(kind, k));
            cards[tag] = json!({"at":now.to_string(),"quota":{"provider":"wallet","user":user,
                "balance":"$12.00","windows":[{"name":"5h","used":10}]}});
        }
    }
    fs::write(h.path("v2/served.json"), times.to_string()).unwrap();
    fs::write(h.path("quotas.json"), cards.to_string()).unwrap();
    let s = TestServer::start(&h, environment()).await;
    caller(&s, &p);
    let all = reply(s.request(Method::GET, KEPT), 200).await;
    let narrow = reply(s.remote(KEPT).bearer_auth(KEY), 200).await;
    let status = if same_label { 403 } else { 200 };
    let raw = reply(s.remote(CARDS).bearer_auth(KEY), status).await;
    s.end().await;
    let all_rows = all["data"].as_array().unwrap();
    assert_eq!(all_rows.len(), 4, "{all}");
    let first = format!("wallet/{}", p.keys[0].legacy_fingerprint());
    let mut counts = [0, 0];
    for row in all_rows {
        let newest = row["pin"] != first;
        counts[usize::from(newest)] += 1;
        check(row, Some(if newest { now } else { earlier }), newest);
    }
    assert_eq!(counts, [2, 2]);
    if same_label {
        assert_eq!(narrow["data"], json!([]));
        assert!(!raw.to_string().contains("lastServedAt"));
        return;
    }
    for (body, report) in [(narrow, true), (raw, false)] {
        let rows = body["data"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "{body}");
        assert_ne!(rows[0]["kind"], rows[1]["kind"]);
        for row in rows {
            assert_eq!(row["pin"], first);
            check(row, Some(earlier), report);
        }
    }
}

#[tokio::test]
async fn cloud_plan_uses_only_enabled_keys_of_the_authorized_provider() {
    let h = shared();
    fs::write(h.path("settings.json"), r#"{"quotaReads":"asked"}"#).unwrap();
    let mut p = account_plans::cloud("https://ark.cn-beijing.volces.com/api/coding/v3", true);
    p.id = "wallet".into();
    p.add_keys(&[SECOND, OTHER], None).unwrap();
    p.keys[2].enabled = false;
    let mut other = p.clone();
    other.id = "sibling".into();
    let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    file.insert(p.clone()).unwrap();
    file.insert(other).unwrap();
    let now = SystemClock.now();
    let newest = now.checked_sub(Duration::from_secs(30)).unwrap();
    let older = now.checked_sub(Duration::from_secs(90)).unwrap();
    let mut times = json!({});
    for (k, at) in p.keys.iter().zip([older, newest, now]) {
        times[Served::id("wallet", "", &k.id)] = json!(at.to_string());
        times[Served::id("sibling", "", &k.id)] = json!(now.to_string());
    }
    let tag = key::account::Source::of(&p).unwrap().tag();
    let card = json!({(format!("wallet/{tag}")):{"at":now.to_string(),"quota":{
        "provider":"wallet","windows":[{"name":"5 hours","used":15}]}}});
    fs::write(h.path("v2/served.json"), times.to_string()).unwrap();
    fs::write(h.path("quotas.json"), card.to_string()).unwrap();
    let s = TestServer::start(&h, environment()).await;
    caller(&s, &p);
    let report = reply(s.request(Method::GET, KEPT), 200).await;
    let raw = reply(s.request(Method::GET, CARDS), 200).await;
    let limited = reply(s.remote(KEPT).bearer_auth(KEY), 200).await;
    s.end().await;
    assert_eq!(limited["data"], json!([]));
    for (body, last) in [(report, true), (raw, false)] {
        assert_eq!(body["data"].as_array().unwrap().len(), 1, "{body}");
        let row = &body["data"][0];
        assert_eq!(row["kind"], "plan");
        assert_eq!(row["provider"], "wallet");
        check(row, Some(newest), last);
    }
}

#[tokio::test]
async fn subscription_uses_the_normalized_account_not_a_cached_timestamp() {
    subscription_time("north", "North").await;
}

#[tokio::test]
async fn subscription_card_with_padded_name_uses_the_authorized_account() {
    subscription_time("north", "  NORTH \t").await;
}

#[tokio::test]
async fn legacy_blank_name_uses_the_single_matching_subscription() {
    subscription_time("", "   ").await;
}

async fn subscription_time(tag: &str, user: &str) {
    let h = shared();
    pool(&h);
    let now = SystemClock.now();
    let at = now.checked_sub(Duration::from_secs(30)).unwrap();
    let times = json!({"pool@north":at.to_string(),"pool@south":now.to_string()});
    fs::write(h.path("v2/served.json"), times.to_string()).unwrap();
    let cards = json!({(format!("pool/{tag}")):{"at":now.to_string(),"quota":{"provider":"pool","user":user,
        "lastServedAt":now.to_string(),"windows":[{"name":"5 hours","used":24}]}}});
    fs::write(h.path("quotas.json"), cards.to_string()).unwrap();
    let points = json!([{"at":at.to_string(),"left":76.0}, {"at":now.to_string(),"left":60.0}]);
    fs::write(
        h.path("quota-history.json"),
        json!({"pool|north":{"Five hours":points}}).to_string(),
    )
    .unwrap();
    let s = TestServer::start(&h, environment()).await;
    let report = reply(s.request(Method::GET, KEPT), 200).await;
    let raw = reply(s.request(Method::GET, CARDS), 200).await;
    let history = reply(s.request(Method::GET, HISTORY), 200).await;
    s.end().await;
    assert_eq!(history["data"][0]["provider"], "pool");
    check(&history["data"][0], None, false);
    for (body, latest) in [(report, true), (raw, false)] {
        assert_eq!(body["data"].as_array().unwrap().len(), 1);
        check(&body["data"][0], Some(at), latest);
    }
}
