use super::*;
use moepie_core::{
    clock::Timestamp,
    quotas::{Card, Store, Window},
};
use std::fs;

#[path = "quota_allowance.rs"]
mod allowance;

#[path = "quota_account_plans.rs"]
mod account_plans;
#[path = "quota_cached_refresh.rs"]
mod cached_refresh;
#[path = "quota_compat.rs"]
mod compat;
#[path = "quota_daily.rs"]
mod daily;
#[path = "quota_key_policy.rs"]
mod key_policy;
#[path = "quota_order.rs"]
mod order;
#[path = "quota_peer.rs"]
mod peer;
#[path = "quota_plugin.rs"]
mod plugin;
#[path = "quota_queue_generation.rs"]
mod queue_generation;
#[path = "quota_renewal.rs"]
mod renewal;
#[path = "quota_seats.rs"]
mod seats;
#[path = "quota_served.rs"]
mod served;
#[path = "quota_vendors.rs"]
mod vendors;
#[path = "quota_wallet.rs"]
mod wallet;
#[path = "quota_wallet_amounts.rs"]
mod wallet_amounts;
#[path = "quota_wallet_dual.rs"]
mod wallet_dual;
#[path = "quota_wallet_modes.rs"]
mod wallet_modes;
#[path = "quota_wallet_scope.rs"]
mod wallet_scope;
#[path = "quota_wallet_shared.rs"]
mod wallet_shared;
#[path = "quota_window_ledger.rs"]
mod window_ledger;
#[path = "quota_wire_reader.rs"]
mod wire_reader;

const CARDS: &str = "/v1/magpie/quotas/cards";
const KEPT: &str = "/v1/magpie/quotas?kept=1";
const HISTORY: &str = "/v1/magpie/quotas/history?provider=pool&user=North";

fn pool(home: &TestSandbox) {
    let mut provider = ProviderSettings::new("pool");
    provider.account_only = true;
    provider.models.push("m".into());
    ProviderFile::open(&home.path("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
    fs::write(
        home.path("logins.json"),
        br#"[{"agent":"pool","user":"North","id":"one","on":true,"auth":{"token":"private-fixture-token"}}]"#,
    )
    .unwrap();
}

#[tokio::test]
async fn f1a_legacy_kept_cards_match_account_pin_without_private_fields() {
    let h = home(GatewaySettings::default());
    pool(&h);
    let at = SystemClock.now().to_string();
    fs::write(
        h.path("quotas.json"),
        json!({"pool/north":{"at":at,"quota":{
            "provider":"pool","name":"Pool","icon":"","user":"North",
            "windows":[{"name":"5 hours","used":24,"accessToken":"private-fixture-token"}],
            "token":"private-fixture-token","pin":"pool/forged"
        },"spans":[{"span":18000000000000u64,"model":"m","aside":false}]}})
        .to_string(),
    )
    .unwrap();
    let s = TestServer::start(&h, environment()).await;
    let accounts = reply(
        s.request(Method::GET, "/v1/magpie/accounts?provider=pool"),
        200,
    )
    .await;
    let cards = reply(s.request(Method::GET, CARDS), 200).await;
    let kept = reply(s.request(Method::GET, KEPT), 200).await;
    s.end().await;
    assert_eq!(accounts["data"][0]["pin"], "pool/one");
    assert_eq!(cards["data"].as_array().unwrap().len(), 1);
    assert_eq!(cards["data"][0]["pin"], accounts["data"][0]["pin"]);
    assert_eq!(cards["data"][0]["kind"], "subscription");
    assert_eq!(kept["data"][0]["asOf"], at);
    assert_eq!(
        kept["data"][0]["windows"],
        json!([{"name":"5 hours","used":24.0,"remaining":76.0,"holdsWhy":"clock","spendWhy":"short"}])
    );
    assert_eq!(
        cards["data"][0]["windows"],
        json!([{"name":"5 hours","used":24.0}])
    );
    for output in [cards, kept] {
        assert!(!output.to_string().contains("private-fixture-token"));
    }
}

#[tokio::test]
async fn f1a_legacy_history_drops_fixed_cycle_glitches_without_dropping_the_line() {
    let h = home(GatewaySettings::default());
    pool(&h);
    let now = SystemClock.now();
    let ago = |seconds| {
        now.checked_sub(Duration::from_secs(seconds))
            .unwrap()
            .to_string()
    };
    let reset = now
        .checked_add(Duration::from_secs(3600))
        .unwrap()
        .to_string();
    let reading = |at, left, deadline| json!({"at":at,"left":left,"resetsAt":deadline});
    let before = reading(ago(1200), 40.0, Some(&reset));
    let after = reading(ago(600), 36.0, Some(&reset));
    fs::write(
        h.path("quota-history.json"),
        json!({"pool|north":{"Five hours":[before,{"at":ago(900),"left":100},after]}}).to_string(),
    )
    .unwrap();
    let s = TestServer::start(&h, environment()).await;
    let history = reply(s.request(Method::GET, HISTORY), 200).await;
    s.end().await;
    assert_eq!(
        history["data"],
        json!([{"provider":"pool","user":"north","lines":[{
            "name":"Five hours","points":[before,after]
        }]}])
    );
}

#[tokio::test]
async fn f1a_google_old_windows_do_not_replace_the_new_cycle_or_extend_its_hold() {
    let origin: Timestamp = "2030-01-01T00:00:00Z".parse().unwrap();
    let at = |s| origin.checked_add(Duration::from_secs(s)).unwrap();
    let old_reset = at(25 * 3600);
    let new_reset = at(7 * 86400);
    let reading = |provider: &str, sampled, resets_at, used, short| Card {
        provider: provider.into(),
        user: "North".into(),
        read_at: Some(sampled),
        windows: vec![
            Window {
                name: "Weekly".into(),
                used,
                resets_at: Some(resets_at),
                ..Window::default()
            },
            Window {
                name: "5 hours".into(),
                used: short,
                resets_at: Some(at(5 * 3600)),
                ..Window::default()
            },
        ],
        ..Card::default()
    };
    let h = home(GatewaySettings::default());
    let store = Store::open(h.home(), origin).await.unwrap();
    for p in ["gemini", "antigravity", "other"] {
        store.observe("", reading(p, origin, new_reset, 12.0, 9.0), origin);
        store.observe("", reading(p, at(3600), old_reset, 94.0, 19.0), at(3600));
    }
    store.shutdown().await.unwrap();
    let store = Store::open(h.home(), at(3600)).await.unwrap();
    for (_, card) in store.cards(at(3600)) {
        let google = card.provider != "other";
        assert_eq!(card.windows[0].used, if google { 12.0 } else { 94.0 });
        assert_eq!(
            card.windows[0].resets_at,
            Some(if google { new_reset } else { old_reset })
        );
        assert_eq!(card.windows[1].used, 19.0);
        let data = store.history(origin, &card.provider, " NORTH ", at(3600));
        let points = data[0]["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find(|line| line["name"] == "Weekly")
            .unwrap()["points"]
            .as_array()
            .unwrap();
        assert_eq!(points.len(), if google { 1 } else { 2 });
    }
    for provider in ["gemini", "antigravity"] {
        store.observe(
            "",
            reading(provider, at(7500), old_reset, 94.0, 24.0),
            at(7500),
        );
    }
    for (_, card) in store.cards(at(7500)) {
        assert_eq!(card.windows[0].used, 94.0);
        assert_eq!(card.windows[0].resets_at, Some(old_reset));
    }
    store.shutdown().await.unwrap();
}

#[tokio::test]
async fn f1a_legacy_snapshot_keeps_unmodified_rows_and_prunes_45_day_history() {
    let h = home(GatewaySettings::default());
    let now: Timestamp = "2030-03-01T00:00:00Z".parse().unwrap();
    let ago = |days: u64| now.checked_sub(Duration::from_secs(days * 86400)).unwrap();
    let retained = json!({"at":ago(45).to_string(),"left":40.0});
    let legacy = json!({"at":now.to_string(),"quota":{
        "provider":"keyvendor","name":"Balance","windows":[],"balance":"3 credits",
        "balanceSplit":[{"label":"Granted","amount":3,"unit":"credits"}]
    }});
    fs::write(
        h.path("quotas.json"),
        json!({"keyvendor/balance fixture":legacy}).to_string(),
    )
    .unwrap();
    fs::write(
        h.path("quota-history.json"),
        json!({"pool|north":{"Weekly":[
            {"at":ago(46).to_string(),"left":42.0},retained
        ]}})
        .to_string(),
    )
    .unwrap();
    let store = Store::open(h.home(), now).await.unwrap();
    assert_eq!(
        store.history(ago(90), "pool", "North", now)[0]["lines"][0]["points"],
        json!([retained])
    );
    store.observe(
        "",
        Card {
            provider: "pool".into(),
            user: "North".into(),
            windows: vec![Window {
                name: "Weekly".into(),
                used: 64.0,
                ..Window::default()
            }],
            ..Card::default()
        },
        now,
    );
    store.shutdown().await.unwrap();
    let read = |path| serde_json::from_slice::<Value>(&fs::read(h.path(path)).unwrap()).unwrap();
    assert_eq!(read("quotas.json")["keyvendor/balance fixture"], legacy);
    assert_eq!(
        read("quota-history.json")["pool|north"]["Weekly"],
        json!([retained,{"at":now.to_string(),"left":36.0}])
    );
}
