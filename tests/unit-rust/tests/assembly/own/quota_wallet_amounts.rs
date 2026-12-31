use super::*;
use axum::{Json, Router, routing::get};

#[tokio::test]
async fn f1b_wallet_numeric_limits_isolate_bad_values_and_preserve_single_custom_text() {
    let socket = socket().await;
    let addr = socket.local_addr().unwrap();
    let app = Router::new().route(
        "/amount",
        get(|| async { Json(json!({"large":1e303,"text":"NaN","good":1.25})) }),
    );
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    let h = home(GatewaySettings::default());
    let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    for (id, pick) in [("bad", "large"), ("text", "text"), ("good", "good")] {
        let mut p = ProviderSettings::new(id);
        p.endpoints.chat = Some(format!("http://{addr}/v1"));
        p.models.push("m".into());
        p.add_keys(&["synthetic-amount-key"], None).unwrap();
        for (name, value) in [
            ("balanceURL", format!("http://{addr}/amount")),
            ("balancePath", pick.into()),
        ] {
            p.accounts.insert(
                name.into(),
                serde_json::value::to_raw_value(&value).unwrap(),
            );
        }
        file.insert(p).unwrap();
    }
    let s = TestServer::start(&h, environment()).await;
    let reports = reply(s.request(Method::GET, "/v1/magpie/quotas"), 200).await;
    s.end().await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let row = |id: &str| {
        reports["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["provider"] == id)
            .unwrap()
    };
    assert_eq!(row("text")["balance"], "NaN");
    assert_eq!(row("good")["balance"], "1.25");
    assert!(
        row("bad")["balance"].is_null(),
        "numeric amounts above the bound are rejected"
    );
    assert!(row("bad")["error"].as_str().is_some());
}

#[tokio::test]
async fn f1b_wallet_clock_rollback_keeps_the_signed_trend_and_other_cards() {
    let h = home(GatewaySettings::default());
    let now: Timestamp = "2030-01-01T00:00:00Z".parse().unwrap();
    let day = |d: u64| now.checked_add(Duration::from_secs(86400 * d)).unwrap();
    fs::write(
        h.path("balance-history.json"),
        json!({"future|":[
            {"at":day(3).to_string(),"amount":-10.},
            {"at":day(4).to_string(),"amount":-15.},
            {"at":day(5).to_string(),"amount":-20.}
        ]})
        .to_string(),
    )
    .unwrap();
    let store = Store::open(h.home(), now).await.unwrap();
    for provider in ["other", "future"] {
        store.observe(
            "",
            Card {
                provider: provider.into(),
                kind: "balance".into(),
                balance: "$5.00".into(),
                read_at: Some(now),
                ..Card::default()
            },
            now,
        );
    }
    let cards = store.cards(now);
    store.shutdown().await.unwrap();
    assert!(
        cards
            .iter()
            .any(|(_, c)| c.provider == "other" && c.balance == "$5.00")
    );
    let (_, card) = cards.iter().find(|(_, c)| c.provider == "future").unwrap();
    let fit = card.balance_trend.as_ref().unwrap();
    assert_eq!(fit.fit_now, 5.);
    assert_eq!(fit.runs_out, Some(day(1)));
}

#[tokio::test]
async fn f1b_wallet_history_handles_suffixes_fits_and_old_large_points() {
    let h = home(GatewaySettings::default());
    let now: Timestamp = "2030-01-03T00:00:00Z".parse().unwrap();
    let old = |d| now.checked_sub(Duration::from_secs(d)).unwrap();
    let point = |amount, d| json!({"amount":amount,"at":old(d).to_string()});
    fs::write(
        h.path("balance-history.json"),
        json!({"bad-old|":[point(1e303,86400),point(0.,43200)]}).to_string(),
    )
    .unwrap();
    let store = Store::open(h.home(), now).await.unwrap();
    let note = |id: &str, wallet: &str, at| {
        store.observe(
            "",
            Card {
                provider: id.into(),
                kind: "balance".into(),
                balance: wallet.into(),
                read_at: Some(at),
                ..Card::default()
            },
            at,
        )
    };
    note("suffix", "12.3k credits", old(86400));
    note("suffix", "2M tokens", now);
    note("percent", "45%", now);
    let too_big = format!("{}k credits", "9".repeat(100));
    note("big", &too_big, now);
    note("negative", "$-1.20", old(86400));
    note("negative", "$-2.20", old(43200));
    note("negative", "$-3.20", now);
    note("multi", "$3.00 · ¥10.00", now);
    note("multi-ambiguous", "$3.00 · 10.00", now);
    note("bad-old", "$0.00", now);
    store.shutdown().await.unwrap();
    let raw: Value =
        serde_json::from_slice(&fs::read(h.path("balance-history.json")).unwrap()).unwrap();
    assert_eq!(
        raw["suffix|"][0]["amount"], 12300.0,
        "legacy amount suffix k"
    );
    assert_eq!(raw["suffix|"][1]["amount"], 2e6);
    assert_eq!(raw["negative|"][2]["amount"], -3.2);
    assert!(raw["percent|"].is_null());
    assert!(raw["big|"].is_null());
    assert_eq!(raw["multi||¥"][0]["amount"], 10.0);
    assert!(raw["multi-ambiguous||$"].is_null());
    assert_eq!(raw["bad-old|"][0]["amount"], 1e303);
    let store = Store::open(h.home(), now).await.unwrap();
    let cards = store.cards(now);
    let trend = |id: &str| {
        cards
            .iter()
            .find(|(_, card)| card.provider == id)
            .unwrap()
            .1
            .balance_trend
            .as_ref()
            .unwrap()
    };
    assert_eq!(trend("negative").runs_out, Some(now));
    assert!(trend("bad-old").fit_from.is_none());
    store.shutdown().await.unwrap();
}
