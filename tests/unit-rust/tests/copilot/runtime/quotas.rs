use super::*;
use moepie_core::access::{Edit, NewKey};

#[tokio::test]
async fn f1a_d3_held_cards_merge_routing_cache_without_asking_the_vendor() {
    const USER: &str = "one@acme.ghe.com";
    const AUTH: &str = "room-github";
    const PATH: &str = "/v1/magpie/quotas";
    let fixture = vendor().await;
    let home = tempfile::tempdir().unwrap();
    set_up(
        home.path(),
        json!([row("room", USER, AUTH, "acme.ghe.com")]),
    );
    let mut wallet = ProviderSettings::new("unrelated");
    wallet.endpoints.chat = Some(format!("http://{}/key/v1", fixture.addr));
    wallet.models.push("wallet-model".into());
    wallet
        .add_keys(&["private-unrelated-fixture"], None)
        .unwrap();
    ProviderFile::open(&home.path().join("v2/providers.json"))
        .unwrap()
        .insert(wallet)
        .unwrap();
    fs::write(home.path().join("quotas.json"), json!({"unrelated/":{"at":SystemClock.now().to_string(),"quota":{"provider":"unrelated","balance":"3 credits","windows":[]}}}).to_string()).unwrap();
    let keys = KeyStore::new(home.path().join("v2").join(access::FILE_NAME));
    let held = keys
        .add("synthetic quota viewer", NewKey::Generated)
        .unwrap();
    for edit in [Edit::Models(vec!["copilot/*".into()]), Edit::Quotas(true)] {
        keys.edit(
            &held.key.id,
            &keys.list().unwrap().revision,
            edit,
            SystemClock.now(),
        )
        .unwrap();
    }
    let denied = keys.add("other viewer", NewKey::Generated).unwrap();
    for edit in [Edit::Models(vec!["different/*".into()]), Edit::Quotas(true)] {
        keys.edit(
            &denied.key.id,
            &keys.list().unwrap().revision,
            edit,
            SystemClock.now(),
        )
        .unwrap();
    }
    let rt = runtime(home.path(), fixture.local);
    let server = Serving::open(rt.clone()).await;
    assert!(
        moepie_server::signin::copilot::read_usage(&rt, &scope("room").target)
            .await
            .is_some()
    );
    let cards = server
        .client
        .get(format!("http://{}{PATH}/cards", server.addr))
        .bearer_auth(held.secret())
        .send()
        .await
        .unwrap();
    let status = cards.status();
    let value: Value = cards.json().await.unwrap();
    for (suffix, key, expected) in [
        ("/", &held, StatusCode::NOT_FOUND),
        (
            "/history?provider=copilot&user=one%40acme.ghe.com",
            &held,
            StatusCode::OK,
        ),
        ("/cards", &denied, StatusCode::FORBIDDEN),
    ] {
        let reply = server
            .client
            .get(format!("http://{}{PATH}{suffix}", server.addr))
            .bearer_auth(key.secret())
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), expected, "{suffix}");
    }
    server.close().await;
    assert_eq!(
        *fixture.vendor.usages.lock().unwrap(),
        ["token room-github"]
    );
    assert_eq!(status, StatusCode::OK, "{value}");
    assert_eq!(value["data"][0]["pin"], "copilot/room");
    assert_eq!(value["data"][0]["windows"][0]["used"], 20.0);
    assert!(!value.to_string().contains(AUTH));
}

#[tokio::test]
async fn f1a_d2_copilot_unlimited_and_live_cards_during_a_pending_refresh() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([row(
            "room",
            "one@acme.ghe.com",
            "unlimited-fixture",
            "acme.ghe.com"
        )]),
    );
    let server = Serving::open(runtime(tmp.path(), fixture.local)).await;
    let at = format!("http://{}/v1/magpie/quotas", server.addr);
    let live = || server.client.get(&at);
    let first = read(live()).await;
    let (entered, pending) = oneshot::channel();
    let (finish, proceed) = oneshot::channel();
    *fixture.vendor.usage_pause.lock().unwrap() = Some(TradePause { entered, proceed });
    let refresh = read(server.client.post(format!("{at}/refresh?provider=copilot")));
    let while_refresh = async {
        timeout(Duration::from_secs(1), pending)
            .await
            .unwrap()
            .unwrap();
        // The sampled request must be able to finish with the warm card
        // before the overlapping vendor operation is released.
        let live = timeout(Duration::from_secs(1), read(live())).await;
        let cached = timeout(
            Duration::from_secs(1),
            read(server.client.get(format!("{at}/cards"))),
        )
        .await;
        finish.send(()).unwrap();
        (live.unwrap(), cached.unwrap())
    };
    let (refreshed, (during, cached)) = tokio::join!(refresh, while_refresh);
    let hits = fixture.vendor.usages.lock().unwrap().clone();
    server.close().await;
    assert_eq!(
        cached["data"][0]["accessSku"],
        "copilot_enterprise_seat_multi_quota"
    );
    for response in [first, during, cached, refreshed] {
        let card = &response["data"][0];
        assert_eq!(card["pin"], "copilot/room");
        let chat = card["windows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|win| win["name"] == "Chat requests")
            .unwrap();
        assert_eq!(chat["unlimited"], true);
        assert_eq!(chat["display"], "Unlimited");
        assert!(!response.to_string().contains("unlimited-fixture"));
    }
    assert_eq!(hits, ["token unlimited-fixture", "token unlimited-fixture"]);
}

async fn read(request: reqwest::RequestBuilder) -> Value {
    request
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}
