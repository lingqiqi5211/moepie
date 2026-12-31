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

#[tokio::test]
async fn f1c_asked_copilot_route_keeps_model_discovery_and_suppresses_usage() {
    let (fixture, _home, _runtime, server) = asked().await;
    let turn = server.turn("copilot/auto").send().await.unwrap();
    let status = turn.status();
    assert!(turn.text().await.unwrap().contains("copilot answer"));
    server.close().await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fixture.vendor.auto.load(Relaxed), 1);
    assert_eq!(fixture.vendor.trades.load(Relaxed), 1);
    assert!(fixture.vendor.usages.lock().unwrap().is_empty());
}

#[tokio::test]
async fn f1c_asked_copilot_live_and_kept_are_cached_but_refresh_reads() {
    let (fixture, _home, _runtime, server) = asked().await;
    let base = format!("http://{}/v1/magpie/quotas", server.addr);
    for suffix in ["?kept=1", "/cards", "/history", ""] {
        read(server.client.get(format!("{base}{suffix}"))).await;
    }
    let cold = fixture.vendor.usages.lock().unwrap().clone();
    let refresh = read(server.client.post(format!(
        "{base}/refresh?provider=copilot&user=one%40acme.ghe.com"
    )))
    .await;
    let live = read(server.client.get(&base)).await;
    server.close().await;
    assert!(cold.is_empty(), "unexpected outgoing quota reads: {cold:?}");
    assert_eq!(
        *fixture.vendor.usages.lock().unwrap(),
        ["token room-github"]
    );
    for reading in [refresh, live] {
        assert_eq!(reading["data"][0]["pin"], "copilot/room");
        assert_eq!(reading["data"][0]["windows"][0]["used"], 20.0);
    }
}

#[tokio::test]
async fn f1c_asked_copilot_refusal_replaces_the_inflight_observation_once() {
    let (fixture, _home, _runtime, server) = asked().await;
    let base = format!("http://{}/v1/magpie/quotas", server.addr);
    let (entered, pending) = oneshot::channel();
    let (finish, proceed) = oneshot::channel();
    let (next_entered, next_pending) = oneshot::channel();
    let (finish_next, next_proceed) = oneshot::channel();
    *fixture.vendor.usage_pause.lock().unwrap() = Some(TradePause { entered, proceed });
    let refresh = read(server.client.post(format!(
        "{base}/refresh?provider=copilot&user=one%40acme.ghe.com"
    )));
    let refuse = async {
        timeout(Duration::from_secs(1), pending)
            .await
            .unwrap()
            .unwrap();
        fixture.vendor.quota_turn.store(true, Relaxed);
        let turn = server
            .turn("copilot/gemini-fixture")
            .header("x-magpie-account", "copilot@room")
            .send()
            .await
            .unwrap();
        assert_eq!(
            turn.status(),
            StatusCode::PAYMENT_REQUIRED,
            "{}",
            turn.text().await.unwrap()
        );
        assert_eq!(
            *fixture.vendor.usages.lock().unwrap(),
            ["token room-github"]
        );
        // The refused read would report 20% used. Only the follow-up may
        // publish a reading and it must be distinguishable from that 20%.
        *fixture.vendor.next_remaining.lock().unwrap() = Some(10);
        *fixture.vendor.usage_pause.lock().unwrap() = Some(TradePause {
            entered: next_entered,
            proceed: next_proceed,
        });
        finish.send(()).unwrap();
    };
    let (older, ()) = tokio::join!(refresh, refuse);
    timeout(Duration::from_secs(4), next_pending)
        .await
        .expect("an older usage request must not consume the quota refusal exception")
        .unwrap();
    let kept = read(server.client.get(format!("{base}?kept=1"))).await;
    let cards = read(server.client.get(format!("{base}/cards"))).await;
    finish_next.send(()).unwrap();
    assert_eq!(older["data"], json!([]));
    assert_eq!(kept["data"], json!([]));
    assert_eq!(cards["data"], json!([]));
    timeout(Duration::from_secs(4), async {
        loop {
            let kept = read(server.client.get(format!("{base}?kept=1"))).await;
            if kept["data"] != json!([]) {
                assert_eq!(kept["data"][0]["pin"], "copilot/room");
                assert_eq!(kept["data"][0]["windows"][0]["used"], 90.0);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the fresh reading never reached the report");
    server.close().await;
    assert_eq!(
        *fixture.vendor.usages.lock().unwrap(),
        ["token room-github", "token room-github"]
    );
}

#[tokio::test]
async fn f1c_asked_copilot_refusal_does_not_follow_a_replaced_login() {
    let (fixture, home, runtime, server) = asked().await;
    let base = format!("http://{}/v1/magpie/quotas", server.addr);
    let (entered, pending) = oneshot::channel();
    let (finish, proceed) = oneshot::channel();
    *fixture.vendor.usage_pause.lock().unwrap() = Some(TradePause { entered, proceed });
    let refresh = read(server.client.post(format!(
        "{base}/refresh?provider=copilot&user=one%40acme.ghe.com"
    )));
    let replace = async {
        timeout(Duration::from_secs(1), pending)
            .await
            .unwrap()
            .unwrap();
        fixture.vendor.quota_turn.store(true, Relaxed);
        let refused = server
            .turn("copilot/gemini-fixture")
            .header("x-magpie-account", "copilot@room")
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::PAYMENT_REQUIRED);
        assert!(refused.text().await.unwrap().contains("quota exhausted"));
        write_logins(
            home.path(),
            json!([
                row(
                    "room",
                    "one@acme.ghe.com",
                    "replacement-github",
                    "acme.ghe.com"
                ),
                row("other", "two@acme.ghe.com", "other-github", "acme.ghe.com"),
            ]),
        );
        assert!(runtime.reload().unwrap());
        finish.send(()).unwrap();
    };
    let (retired, ()) = tokio::join!(refresh, replace);
    let cached = read(server.client.get(format!("{base}?kept=1"))).await;
    server.close().await;
    assert_eq!(retired["data"], json!([]));
    assert_eq!(cached["data"], json!([]));
    assert_eq!(
        *fixture.vendor.usages.lock().unwrap(),
        ["token room-github"]
    );
}

async fn asked() -> (Fixture, tempfile::TempDir, Arc<Runtime>, Serving) {
    let fixture = vendor().await;
    let home = tempfile::tempdir().unwrap();
    set_up(
        home.path(),
        json!([
            row("room", "one@acme.ghe.com", "room-github", "acme.ghe.com"),
            row("other", "two@acme.ghe.com", "other-github", "acme.ghe.com"),
        ]),
    );
    fs::write(
        home.path().join("settings.json"),
        r#"{"quotaReads":"asked"}"#,
    )
    .unwrap();
    let runtime = runtime(home.path(), fixture.local);
    let server = Serving::open(runtime.clone()).await;
    (fixture, home, runtime, server)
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
