use super::*;
use moepie_core::{
    accounts::AccountKey,
    quotas::{Failure, SeatRead},
};

#[test]
fn f1a_d3_overlapping_quota_outcomes_respect_attempt_and_generation() {
    let store = Store::default();
    let now: Timestamp = "2030-03-01T02:00:00Z".parse().unwrap();
    let seat = AccountKey {
        provider: "pool".into(),
        id: "one".into(),
    };
    let quota = |used| Card {
        provider: seat.provider.clone(),
        user: "North".into(),
        windows: vec![Window {
            name: "Weekly".into(),
            used,
            ..Window::default()
        }],
        ..Card::default()
    };
    let err = || Card {
        provider: seat.provider.clone(),
        user: "North".into(),
        ..Card::default()
    };
    let context = |generation| SeatRead {
        attempt: store.begin_read(generation),
        now,
        allow_legacy: true,
    };
    let older_success = context(1);
    store.fail(&seat, err(), Failure::Unauthorized, context(1));
    store.observe_seat(&seat, quota(50.), true, older_success);
    store.observe_seat(&seat, quota(45.), false, context(1));
    assert_eq!(
        store.located(now, Some(1))[0].card.error,
        "quota sign-in refused"
    );
    assert!(store.cards(now).is_empty());
    assert!(store.history(now, "pool", "North", now).is_empty());

    let older_failure = context(1);
    store.observe_seat(&seat, quota(40.), true, context(1));
    store.fail(&seat, err(), Failure::Unauthorized, older_failure);
    assert_eq!(store.located(now, Some(1))[0].card.windows[0].used, 40.);

    let admitted = context(1);
    store.fail(&seat, err(), Failure::Deferred, context(1));
    assert!(store.located(now, Some(1))[0].card.read_deferred);
    store.observe_seat(&seat, quota(35.), true, admitted);
    assert_eq!(store.located(now, Some(1))[0].card.windows[0].used, 35.);
    assert!(!store.located(now, Some(1))[0].card.read_deferred);

    store.fail(&seat, err(), Failure::Unauthorized, context(2));
    let obsolete = context(1);
    store.observe_seat(&seat, quota(30.), true, obsolete);
    assert_eq!(
        store.located(now, Some(2))[0].card.error,
        "quota sign-in refused"
    );
    let later = now.checked_add(std::time::Duration::from_secs(60)).unwrap();
    store.observe_seat(
        &seat,
        quota(25.),
        false,
        SeatRead {
            now: later,
            ..context(3)
        },
    );
    assert!(store.located(later, Some(3))[0].card.error.is_empty());
    assert_eq!(store.located(later, Some(3))[0].card.windows[0].used, 35.);

    let at = |generation| SeatRead {
        now: later,
        ..context(generation)
    };
    store.observe_seat(&seat, quota(20.), true, at(3));
    store.observe_seat(&seat, quota(10.), true, at(2));
    assert_eq!(store.located(later, Some(3))[0].card.windows[0].used, 20.);
}

#[tokio::test]
async fn f1a_d3_service_plan_tags_are_not_restored_as_generic_key_cards() {
    let h = shared();
    let providers = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    let mut wallet = ProviderSettings::new("wallet");
    wallet.endpoints.chat = Some("http://127.0.0.1:1/v1".into());
    wallet.models.push("m".into());
    wallet.add_keys(&["synthetic-wallet-key"], None).unwrap();
    providers.insert(wallet).unwrap();
    let at = SystemClock.now().to_string();
    let card = |label, user| json!({"at":at,"quota":{"provider":"wallet","user":user,"windows":[{"name":label,"used":20.0}]}});
    let fixture = json!({
        "wallet/plan a1cea6d610f2113c":card("Plan", ""),
        "wallet/tencent ap-guangzhou 6d50796571ac0070":card("Tencent", ""),
        "wallet/tencent ap-guangzhou team 6d50796571ac0070":card("Tencent team", "Team"),
        "wallet/volc getcodingplan 6d50796571ac0070":card("Volc", ""),
        "wallet/legacy a1cea6d610f2113c":card("Unbound", "Old seat"),
        "wallet/balance 82bcf22b08395b34":card("Deleted", "")
    })
    .to_string();
    fs::write(h.path("quotas.json"), &fixture).unwrap();
    let s = TestServer::start(&h, environment()).await;
    let cards = reply(s.request(Method::GET, CARDS), 200).await;
    let accounts = reply(
        s.request(Method::GET, "/v1/magpie/accounts?provider=wallet"),
        200,
    )
    .await;
    let keys = s.control.keys();
    let k = keys
        .add("other synthetic key", NewKey::Custom(KEY))
        .unwrap();
    for edit in [Edit::Models(vec!["other/*".into()]), Edit::Quotas(true)] {
        keys.edit(
            &k.key.id,
            &keys.list().unwrap().revision,
            edit,
            SystemClock.now(),
        )
        .unwrap();
    }
    let _ = reply(s.remote(CARDS).bearer_auth(KEY), 403).await;
    s.end().await;
    assert_eq!(fs::read_to_string(h.path("quotas.json")).unwrap(), fixture);
    assert_eq!(cards["data"].as_array().unwrap().len(), 1, "{cards}");
    assert_eq!(cards["data"][0]["windows"][0]["name"], "Plan");
    assert_eq!(cards["data"][0]["pin"], accounts["data"][0]["pin"]);
}

#[tokio::test]
async fn f1a_d3_kept_key_cards_require_both_digest_and_legacy_name() {
    let h = shared();
    let providers = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    let base = |id| {
        let mut p = ProviderSettings::new(id);
        p.endpoints.chat = Some("http://127.0.0.1:1/v1".into());
        p.models.push("m".into());
        p
    };
    let mut multi = base("wallet");
    multi
        .add_key("synthetic-team-first", Some("Équipe".into()))
        .unwrap();
    multi
        .add_key("synthetic-team-second", Some("Équipe".into()))
        .unwrap();
    multi.add_key("qu4d-fixture-mask-9d2x", None).unwrap();
    providers.insert(multi).unwrap();
    let mut single = base("separate");
    single
        .add_key("synthetic-wallet-key", Some("Renamed".into()))
        .unwrap();
    providers.insert(single).unwrap();
    let at = SystemClock.now().to_string();
    let card = |provider, window, user| json!({"at":at,"quota":{"provider":provider,"user":user,"windows":[{"name":window,"used":20.0}]}});
    let fixture = json!({
        "wallet/plan 3fdeb22d09c0dfb9":card("wallet", "Team one", "éQUIPE"),
        "wallet/plan 9ec2cb84d1332550":card("wallet", "Team two", "Équipe"),
        "wallet/plan 1cf2588b0efdf095":card("wallet", "Unnamed", "qu4d…9d2x"),
        "wallet/balance 3fdeb22d09c0dfb9":card("wallet", "Stale label", "Former"),
        "wallet/balance 9ec2cb84d1332550":card("wallet", "Missing label", ""),
        "wallet/balance 1cf2588b0efdf095":card("wallet", "Former mask", "qu4d…xxxx"),
        "separate/plan a1cea6d610f2113c":card("separate", "Only key", ""),
        "separate/balance a1cea6d610f2113c":card("separate", "Was multiple", "Renamed")
    })
    .to_string();
    fs::write(h.path("quotas.json"), &fixture).unwrap();
    let server = TestServer::start(&h, environment()).await;
    let reply_body = reply(server.request(Method::GET, CARDS), 200).await;
    server.end().await;
    let rows = reply_body["data"].as_array().unwrap();
    assert_eq!(rows.len(), 4, "{reply_body}");
    let row = |window| {
        rows.iter()
            .find(|card| card["windows"][0]["name"] == window)
            .unwrap()
    };
    assert_eq!(row("Team one")["pin"], "wallet/3fdeb22d09");
    assert_eq!(row("Team two")["pin"], "wallet/9ec2cb84d1");
    assert_eq!(row("Unnamed")["pin"], "wallet/1cf2588b0e");
    assert_eq!(row("Only key")["pin"], "separate/a1cea6d610");
    assert!(!reply_body.to_string().contains("qu4d"));
    assert!(!reply_body.to_string().contains("9d2x"));
    assert_eq!(fs::read_to_string(h.path("quotas.json")).unwrap(), fixture);
}
