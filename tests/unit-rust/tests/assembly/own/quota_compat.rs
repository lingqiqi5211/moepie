use super::*;

const NOW: &str = "2030-03-01T02:00:00Z";

#[tokio::test]
async fn f1a_d2_public_fields_and_held_scope_round_trip_without_nested_credentials() {
    let h = shared();
    pool(&h);
    let at = SystemClock.now().to_string();
    let fields = json!({
        "at":at,"quota":{
            "provider":"pool","user":"North","balance":"3 credits",
            "balanceParts":[{"text":"$3.00"}],
            "balanceSplit":[{"label":"granted","text":"$3.00","credential":"private-field"}],
            "balanceTrend":{"points":[{"at":at,"amount":3.0}]},"sharedBalance":"one",
            "resets":{"count":3,"each":[{"window":"weekly","token":"private-field"}]},
            "resetsUsed":[{"user":"North","at":at,"why":"by hand"}],
            "seat":"Named seat","needsAccessKey":true,"seeAt":"https://example.invalid/credits",
            "daily":{"since":"2030-01-01","days":[{"day":"2030-01-01","used":3.0}]},
            "checkins":true,"checkin":{"day":"2030-01-01","at":at,"outcome":"done"},
            "windows":[{"name":"Weekly","used":24.0,"holds":{"tokens":400,"ratedSecret":"private-field"},
                "holdsWhy":"few","routed":{"calls":1,"tokens":300},"spend":{"cost":3.0},"spendWhy":"few"}]
        }
    });
    fs::write(
        h.path("quotas.json"),
        json!({"pool/north":fields}).to_string(),
    )
    .unwrap();
    let s = TestServer::start(&h, environment()).await;
    let keys = s.control.keys();
    let key = keys.add("quota-compat", NewKey::Custom(KEY)).unwrap();
    for edit in [Edit::Models(vec!["pool/*".into()]), Edit::Quotas(true)] {
        keys.edit(
            &key.key.id,
            &keys.list().unwrap().revision,
            edit,
            SystemClock.now(),
        )
        .unwrap();
    }
    for path in [CARDS, KEPT] {
        let owner = reply(s.request(Method::GET, path), 200).await;
        let held = reply(s.remote(path).bearer_auth(KEY), 200).await;
        let row = &owner["data"][0];
        for key in [
            "balanceSplit",
            "sharedBalance",
            "resets",
            "resetsUsed",
            "seat",
        ] {
            assert!(row.get(key).is_some(), "missing {key} on {path}");
            assert_eq!(row[key], held["data"][0][key]);
        }
        for key in ["holds", "holdsWhy", "routed", "spend", "spendWhy"] {
            assert!(row["windows"][0].get(key).is_some());
            assert!(held["data"][0]["windows"][0].get(key).is_none());
        }
        assert_eq!(row.get("daily").is_some(), path == CARDS);
        for output in [held, owner] {
            assert!(!output.to_string().contains("private-field"));
        }
    }
    s.end().await;
}

#[tokio::test]
async fn f1a_d2_legacy_cards_resolve_names_and_hide_removed_keys_and_disabled_providers() {
    let h = home(GatewaySettings::default());
    pool(&h);
    let providers = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    let mut disabled = ProviderSettings::new("disabled");
    disabled.enabled = false;
    disabled.account_only = true;
    providers.insert(disabled).unwrap();
    let mut key_provider = ProviderSettings::new("wallet");
    key_provider.endpoints.chat = Some(format!("http://{}/v1", address(&socket().await)));
    key_provider
        .add_keys(&["different-synthetic-key"], None)
        .unwrap();
    providers.insert(key_provider).unwrap();
    fs::write(
        h.path("logins.json"),
        json!([
            {"agent":"pool","id":"one","user":"North","on":false,"label":"paused north"},
            {"agent":"pool","id":"two","user":"North","on":true,"label":"active north"},
            {"agent":"pool","id":"east","user":"East","on":true},
            {"agent":"pool","id":"south","user":"South","on":false},
            {"agent":"disabled","id":"hidden","user":"North","on":true}
        ])
        .to_string(),
    )
    .unwrap();
    let at = SystemClock.now().to_string();
    let quota =
        |p, user| json!({"at":at,"quota":{"provider":p,"user":user,"balance":"3", "windows":[]}});
    fs::write(
        h.path("quotas.json"),
        json!({
            "pool/north":quota("pool", "North"),"pool/east":quota("pool", ""),
            "pool/south":quota("pool", "South"),"disabled/north":quota("disabled", "North"),
            "wallet/balance 0000000000000000":quota("wallet", "Old wallet")
        })
        .to_string(),
    )
    .unwrap();
    let s = TestServer::start(&h, environment()).await;
    let cards = reply(s.request(Method::GET, CARDS), 200).await;
    s.end().await;
    let rows = cards["data"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{rows:?}");
    let find = |user| rows.iter().find(|row| row["user"] == user).unwrap();
    let north = find("North");
    assert!(
        north.get("pin").is_none() && north.get("off").is_none() && north.get("alias").is_none()
    );
    assert_eq!(find("East")["pin"], "pool/east");
    assert_eq!(find("South")["off"], true);
}

fn observed(provider: &str, windows: Vec<Window>) -> Card {
    Card {
        provider: provider.into(),
        user: "North".into(),
        windows,
        ..Card::default()
    }
}

#[tokio::test]
async fn f1a_d2_go_null_signed_and_broken_siblings_survive_a_write() {
    let h = home(GatewaySettings::default());
    let now = NOW.parse().unwrap();
    let bad_card = r#"{ "at": 5, "quota": ["invalid"] }"#;
    let bad_line = r#"{ "unexpected": [1, 2] }"#;
    let bad_point = r#"{ "at": "unknown", "left": 20 }"#;
    let legacy = format!(
        r#"{{"one/north":{{"at":"2030-03-01T08:00:00+08:00","quota":{{"provider":"one","windows":null,"balance":"3 USD"}},"spans":null}},
        "two/north":{{"at":"2030-03-01T00:00:00Z","quota":{{"provider":"two","windows":[{{"name":"Weekly","used":10,"resetSecs":-2}}]}},"spans":[{{"span":-5}}]}},
        "bad/north":{bad_card}}}"#
    );
    let history = format!(
        r#"{{"one|north":null,"two|north":{{"None":null,"Bad":{bad_line},"Weekly":[{bad_point},{{"at":"2030-03-01T00:00:00Z","left":90}}]}}}}"#
    );
    fs::write(h.path("quotas.json"), legacy).unwrap();
    fs::write(h.path("quota-history.json"), history).unwrap();
    let store = Store::open(h.home(), now).await.unwrap();
    let cards = store.cards(now);
    assert_eq!(cards.len(), 2);
    assert_eq!(cards[0].1.balance, "3 USD");
    assert!(cards[0].1.windows.is_empty());
    assert_eq!(cards[1].1.windows[0].reset_secs, 0);
    assert_eq!(cards[1].1.windows[0].span, Duration::ZERO);
    assert_eq!(
        cards[0].1.as_of.unwrap().to_string(),
        "2030-03-01T00:00:00Z"
    );
    let since = "2030-02-01T00:00:00Z".parse().unwrap();
    let old = store.history(since, "two", "North", now);
    assert_eq!(old[0]["lines"][0]["points"][0]["left"], 90.0);
    let win = Window {
        name: "Weekly".into(),
        used: 30.0,
        ..Window::default()
    };
    store.observe("", observed("two", vec![win.clone()]), now);
    store.observe("", observed("bad", vec![win]), now);
    store.shutdown().await.unwrap();
    let read = |name| fs::read_to_string(h.path(name)).unwrap();
    let file = read("quotas.json");
    let saved: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(saved["two/north"]["quota"]["windows"][0]["used"], 30.0);
    assert!(file.contains(bad_card));
    let file = read("quota-history.json");
    assert!(file.contains(bad_line));
    assert!(file.contains(bad_point));
    let saved: Value = serde_json::from_str(&file).unwrap();
    assert!(
        saved["two|north"]["Weekly"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["left"] == 70.0)
    );
}

#[test]
fn f1a_d2_a_deferred_read_dates_the_old_snapshot_for_its_generation() {
    use moepie_core::{
        accounts::AccountKey,
        quotas::{Failure, SeatRead},
    };
    let now: Timestamp = NOW.parse().unwrap();
    let store = Store::default();
    let seat = AccountKey {
        provider: "pool".into(),
        id: "one".into(),
    };
    let card = observed(
        &seat.provider,
        vec![Window {
            name: "Weekly".into(),
            used: 18.0,
            ..Window::default()
        }],
    );
    store.observe_seat(
        &seat,
        card,
        true,
        SeatRead {
            attempt: store.begin_read(1),
            now,
            allow_legacy: true,
        },
    );
    let later = now.checked_add(Duration::from_secs(60)).unwrap();
    store.fail(
        &seat,
        observed(&seat.provider, vec![]),
        Failure::Deferred,
        SeatRead {
            attempt: store.begin_read(1),
            now: later,
            allow_legacy: true,
        },
    );
    let held = store.located(later, Some(1));
    assert_eq!(held[0].card.as_of, Some(now));
    assert!(held[0].card.read_deferred && held[0].card.error.is_empty());
    assert_eq!(held[0].card.windows[0].used, 18.0);
    let current = store.located(later, Some(2));
    assert!(!current[0].card.read_deferred);
}

#[tokio::test]
async fn f1a_d2_corrupt_files_are_never_overwritten() {
    let h = home(GatewaySettings::default());
    let broken = b"{\"valid-prefix\": 1,\n  broken bytes";
    for file in ["quotas.json", "quota-history.json"] {
        fs::write(h.path(file), broken).unwrap();
    }
    let now = NOW.parse().unwrap();
    let store = Store::open(h.home(), now).await.unwrap();
    store.observe(
        "",
        observed(
            "two",
            vec![Window {
                name: "Weekly".into(),
                used: 10.0,
                ..Window::default()
            }],
        ),
        now,
    );
    assert!(store.shutdown().await.is_err());
    for file in ["quotas.json", "quota-history.json"] {
        assert_eq!(fs::read(h.path(file)).unwrap(), broken);
    }
}

#[tokio::test]
async fn f1a_d2_history_only_protects_google_pool_and_family() {
    let h = home(GatewaySettings::default());
    let now = NOW.parse().unwrap();
    let reset = "2030-03-08T00:00:00Z";
    let seen = "2030-03-01T01:00:00Z";
    let current = json!({"at":seen,"left":88.0,"start":"2030-03-01T00:00:00Z","resetsAt":reset});
    fs::write(
        h.path("quota-history.json"),
        json!({"antigravity|north":{"Gemini · Weekly":[current]}}).to_string(),
    )
    .unwrap();
    let store = Store::open(h.home(), now).await.unwrap();
    let old = Window {
        name: "Weekly".into(),
        pool: "Gemini".into(),
        used: 95.0,
        resets_at: Some("2030-03-03T00:00:00Z".parse().unwrap()),
        ..Window::default()
    };
    let family = Window {
        name: "Gemini Pro".into(),
        span: Duration::from_secs(7 * 86400),
        family: "Gemini".into(),
        ..old.clone()
    };
    let other_bucket = Window {
        family: "Other family".into(),
        used: 25.0,
        ..old.clone()
    };
    let expired = Window {
        name: "Five hours".into(),
        used: 50.0,
        resets_at: Some(seen.parse().unwrap()),
        not_read_since: Some("2030-03-01T00:30:00Z".parse().unwrap()),
        ..Window::default()
    };
    store.observe(
        "",
        observed("antigravity", vec![old, family, other_bucket, expired]),
        now,
    );
    let cards = store.cards(now);
    assert_eq!(cards.len(), 1);
    let windows = &cards[0].1.windows;
    for window in &windows[..2] {
        assert_eq!(window.used, 12.0);
        assert_eq!(window.resets_at.unwrap().to_string(), reset);
    }
    assert_eq!(windows[2].used, 25.0);
    assert_eq!(
        windows[3].not_read_since.unwrap().to_string(),
        "2030-03-01T00:30:00Z"
    );
    let since = "2030-02-01T00:00:00Z".parse().unwrap();
    let lines = store.history(since, "antigravity", "North", now);
    assert_eq!(lines[0]["lines"][0]["points"], json!([current]));
    store.shutdown().await.unwrap();
}
