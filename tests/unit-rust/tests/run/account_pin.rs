use super::*;
use moepie_core::access::Edit;

const SELECTOR: &str = "x-magpie-account";
const CODEX: &str = "/backend-api/codex/responses";

#[tokio::test]
async fn pin_names_email_can_start_with_a_known_provider() {
    let a = AccountRig::new(API, "pin-names").await;
    let r = &a.rig;
    for (pin, id) in [
        ("a@example.test", "first"),
        ("a%40example.test", "first"),
        ("b@example.test", "next"),
        ("b%40example.test", "next"),
    ] {
        pin::send(r, "a/m", pin, 200).await;
        assert_eq!(std::mem::take(&mut *a.host.refreshed.lock().unwrap()), [id]);
    }
    assert_eq!(
        r.keys(),
        [
            "sk-fake-first",
            "sk-fake-first",
            "sk-fake-next",
            "sk-fake-next"
        ]
    );
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn pin_names_real_internal_key_precedes_slash_and_alias() {
    let mut a = AccountRig::new(API, "pin-names").await;
    for pin in [
        "a@foo/bar",
        "a%40foo%2Fbar",
        "a/foo/bar",
        "a%2Ffoo%2Fbar",
        "a@stopped",
        "a%40stopped",
    ] {
        pin::send(&a.rig, "a/m", pin, 200).await;
        let expected = if pin.ends_with("stopped") {
            "stopped"
        } else {
            "foo/bar"
        };
        assert_eq!(
            std::mem::take(&mut *a.host.refreshed.lock().unwrap()),
            [expected],
            "{pin}"
        );
        assert_eq!(cases::route(&a.rig).order.len(), 1);
    }
    a.restrict(&["a/alias", "a/other"]).await;
    let r = &a.rig;
    let missing = pin::send(r, "a/m", "absent", 404).await;
    for pin in ["a@foo/bar", "a%40foo%2Fbar", "a@stopped", "a%40stopped"] {
        assert_eq!(pin::send(r, "a/m", pin, 404).await, missing);
    }
    assert!(a.host.refreshed.lock().unwrap().is_empty());
    assert_eq!(
        r.keys(),
        [
            "sk-fake-foo/bar",
            "sk-fake-foo/bar",
            "sk-fake-foo/bar",
            "sk-fake-foo/bar",
            "sk-fake-stopped",
            "sk-fake-stopped"
        ]
    );
    assert!(!r.keys().iter().any(|key| key == "sk-fake-alias"));
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn pin_names_expired_internal_key_never_reaches_the_alias() {
    let a = AccountRig::new(API, "pin-expired-name").await;
    let r = &a.rig;
    for pin in ["a@foo/bar", "a%40foo%2Fbar"] {
        pin::send(r, "a/m", pin, 404).await;
    }
    assert!(r.keys().is_empty() && a.host.refreshed.lock().unwrap().is_empty());
    pin::send(r, "a/m", "a/alias", 200).await;
    assert_eq!(r.keys(), ["sk-fake-alias"]);
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn pin_names_blank_codex_header_is_absent_after_validation() {
    let a = AccountRig::new(CHATGPT, "").await;
    let r = &a.rig;
    let post = || {
        r.client
            .post(format!("{}{CODEX}", r.url))
            .bearer_auth("sk-client")
            .json(&json!({"model":"m", "input":"ok", "stream":true}))
    };
    let mut statuses = vec![];
    for q in [
        post(),
        post().header(SELECTOR, ""),
        post().header(SELECTOR, "   "),
        post().header(
            SELECTOR,
            reqwest::header::HeaderValue::from_bytes("　".as_bytes()).unwrap(),
        ),
        post().header(SELECTOR, "").header(SELECTOR, "a/next"),
    ] {
        let response = q.send().await.unwrap();
        statuses.push(response.status().as_u16());
        response.bytes().await.unwrap();
    }
    assert_eq!(statuses, [200, 200, 200, 200, 400]);
    assert_eq!(r.keys(), ["sk-client"; 4]);
    assert!(a.host.refreshed.lock().unwrap().is_empty());
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn pin_wire_listed_ids_round_trip_as_ascii() {
    let a = AccountRig::new(API, "pin-unicode").await;
    let r = &a.rig;
    let body = r
        .client
        .get(format!("{}/v1/magpie/accounts?provider=a", r.url))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    for (id, wire) in [
        ("next", "a/next"),
        ("%6Eext", "a/%256Eext"),
        ("a%2Fb", "a/a%252Fb"),
        ("a+b", "a/a+b"),
        ("Étage", "a/%C3%89tage"),
    ] {
        let listed = body["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap()["pin"]
            .as_str()
            .unwrap();
        pin::send(r, "a/m", listed, 200).await;
        assert_eq!(
            std::mem::take(&mut *a.host.refreshed.lock().unwrap()),
            [id],
            "{listed}"
        );
        assert_eq!(listed, wire);
        assert_eq!(cases::route(r).order.len(), 1);
    }
    assert_eq!(r.keys().len(), 5);
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn pin_wire_decodes_once_including_internal_keys() {
    let a = AccountRig::new(API, "pin-unicode").await;
    let r = &a.rig;
    for (name, id) in [
        ("a@%6eext", "next"),
        ("a%40%256eext", "%6Eext"),
        ("a/%6Eext", "next"),
        ("a/%256Eext", "%6Eext"),
        ("a/a%252Fb", "a%2Fb"),
        ("a/a+b", "a+b"),
        ("a/Étage", "Étage"),
    ] {
        pin::send(r, "a/m", name, 200).await;
        assert_eq!(
            std::mem::take(&mut *a.host.refreshed.lock().unwrap()),
            [id],
            "{name}"
        );
        assert_eq!(cases::route(r).order.len(), 1, "{name}");
    }
    assert_eq!(r.keys().len(), 7);
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn pin_wire_utf8_reaches_codex_and_responses() {
    let a = AccountRig::new(API, "pin-unicode").await;
    let r = &a.rig;
    for path in [CODEX, "/v1/responses"] {
        let resp = r
            .client
            .post(format!("{}{path}", r.url))
            .header(
                SELECTOR,
                reqwest::header::HeaderValue::from_bytes("a/Étage".as_bytes()).unwrap(),
            )
            .json(&json!({"model":"a/m","input":"ping","stream":true}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        assert!(resp.text().await.unwrap().contains("response.completed"));
        assert_eq!(
            std::mem::take(&mut *a.host.refreshed.lock().unwrap()),
            ["Étage"],
            "{path}"
        );
    }
    assert_eq!(r.keys(), ["sk-fake-unicode"; 2]);
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn pin_wire_duplicate_headers_cannot_select_an_account() {
    let a = AccountRig::new(API, "pin-unicode").await;
    let r = &a.rig;
    let post = || {
        r.client
            .post(format!("{}{CHAT}", r.url))
            .json(&request("a/m"))
    };
    for q in [
        post()
            .header(SELECTOR, "a/next")
            .header(SELECTOR, "a/first"),
        post().header(SELECTOR, "a/next").header(SELECTOR, "a/next"),
    ] {
        let resp = q.send().await.unwrap();
        assert_eq!(resp.status(), 400);
        assert!(!resp.text().await.unwrap().contains("next"));
    }
    assert!(r.keys().is_empty() && a.host.refreshed.lock().unwrap().is_empty());
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn pin_wire_invalid_utf8_cannot_start_a_turn() {
    let a = AccountRig::new(API, "pin-unicode").await;
    let r = &a.rig;
    for path in [CHAT, CODEX, "/v1/responses"] {
        let invalid = reqwest::header::HeaderValue::from_bytes(b"secret-\xff").unwrap();
        let body =
            json!({"model":"a/m","input":"ping","messages":[{"role":"user","content":"ping"}]});
        let resp = r
            .client
            .post(format!("{}{path}", r.url))
            .header(SELECTOR, invalid)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 400, "{path}");
        assert!(!resp.text().await.unwrap().contains("secret"));
    }
    assert!(r.keys().is_empty() && a.host.refreshed.lock().unwrap().is_empty());
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn pin_wire_socket_keeps_the_handshake_selector() {
    use futures_util::SinkExt;
    use tokio_tungstenite::{
        connect_async,
        tungstenite::{Message, client::IntoClientRequest},
    };
    for path in [CODEX, "/v1/responses"] {
        let a = AccountRig::new(API, "pin-unicode").await;
        let r = &a.rig;
        let mut req = format!("{}{path}", r.url.replace("http://", "ws://"))
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .append(SELECTOR, "a/first".parse().unwrap());
        req.headers_mut()
            .append(SELECTOR, "a/next".parse().unwrap());
        assert!(
            matches!(connect_async(req.clone()).await, Err(tokio_tungstenite::tungstenite::Error::Http(e)) if e.status() == 400)
        );
        req.headers_mut()
            .insert(SELECTOR, "a/%256Eext".parse().unwrap());
        let (mut socket, _) = connect_async(req).await.unwrap();
        let turn = json!({"type":"response.create","model":"a/m","input":"hello"});
        socket.send(Message::text(turn.to_string())).await.unwrap();
        let mut completed = false;
        for _ in 0..8 {
            let frame = backend::socket_event(&mut socket).await;
            assert_ne!(frame["type"], "error", "{frame}");
            if frame["type"] == "response.completed" {
                completed = true;
                break;
            }
        }
        assert!(completed);
        socket.close(None).await.unwrap();
        assert_eq!(*a.host.refreshed.lock().unwrap(), ["%6Eext"], "{path}");
        assert_eq!(r.keys(), ["sk-fake-%6Eext"]);
        a.settled().await;
    }
}

#[tokio::test]
async fn pin_review_stopped_login_remains_within_the_key_scope() {
    for allowed in [false, true] {
        let mut a = AccountRig::new(API, "pin-off").await;
        if allowed {
            a.restrict(&["a/first", "a/next"]).await;
        } else {
            a.restrict(&["a/first"]).await;
        }
        let missing = pin::send(&a.rig, "a/m", "a/absent", 404).await;
        for pin in ["a/next", "a@next", "%E5%8C%97%E5%86%A5"] {
            let reply = pin::send(&a.rig, "a/m", pin, if allowed { 403 } else { 404 }).await;
            if !allowed {
                assert_eq!(reply, missing);
            }
            for private in ["next", "北冥", "Shared display name"] {
                assert!(!reply.contains(private));
            }
        }
        assert!(a.rig.keys().is_empty() && a.host.refreshed.lock().unwrap().is_empty());
        a.rig.gateway.services().shutdown().await.unwrap();
        a.rig.idle();
    }
}

#[tokio::test]
async fn accounts_subscription_scopes_pin_hints_and_rest_names() {
    use moepie_core::outage::{Reply, Target, classify};
    for quotas in [false, true] {
        let mut a = AccountRig::new(API, "pin-source").await;
        let r = &mut a.rig;
        let g = &r.frame.generation;
        assert!(g.catalog.lookup("a/m").is_none());
        assert!(g.groups.entries().is_empty());
        assert!(g.groups.catalog_of("").any(|e| e.entry.id == "a/m"));
        r.restricted([
            Edit::Accounts(credentials::only("a", "first")),
            Edit::Quotas(quotas),
        ])
        .await;
        let now = r.gateway.services().clock.now();
        r.gateway.services().with(|t, _| {
            let rest = classify(
                Target {
                    key: "a@first",
                    model: "m",
                    ..Default::default()
                },
                Reply {
                    status: 429,
                    headers: &Default::default(),
                    body: b"quota exceeded",
                    now,
                },
                &Default::default(),
                t,
            )
            .unwrap()
            .rest
            .unwrap();
            t.record(rest, now);
        });
        let missing = pin::send(r, "a/m", "absent", 404).await;
        let hidden = pin::send(r, "a/m", "a@next", 404).await;
        let held = pin::send(r, "a/m", "a/first", 429).await;
        for msg in [&missing, &hidden, &held] {
            assert!(
                !msg.contains("next") && !msg.contains("quota exceeded"),
                "{msg}"
            );
            assert_eq!(msg.contains("first"), quotas, "{msg}");
        }
        assert!(held.contains("rests until"));
        if quotas {
            a.host
                .fail_next_read
                .store(true, std::sync::atomic::Ordering::Relaxed);
            assert_eq!(
                r.client
                    .get(format!("{}/v1/magpie/accounts?provider=a", r.url))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                503
            );
        }
        assert!(r.keys().is_empty() && a.host.refreshed.lock().unwrap().is_empty());
        r.gateway.services().shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn accounts_review_custom_failure_only_affects_an_authorized_query() {
    let mut a = AccountRig::new(API, "pin-off").await;
    let r = &mut a.rig;
    r.restricted([
        Edit::Accounts(credentials::only("a", "first")),
        Edit::Quotas(true),
    ])
    .await;
    a.host
        .fail_next_read
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let get = |p: &str| {
        r.client
            .get(format!("{}/v1/magpie/accounts?provider={p}", r.url))
    };
    assert_eq!(get("a").send().await.unwrap().status(), 503);
    let body = get("a")
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(body["data"].as_array().unwrap().len(), 1);
    assert_eq!(body["data"][0]["pin"], "a/first");
    a.host
        .fail_next_read
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let hidden = get("b").send().await.unwrap();
    assert_eq!(hidden.status(), 200);
    assert_eq!(hidden.json::<Value>().await.unwrap()["data"], json!([]));
    r.gateway.services().shutdown().await.unwrap();
}
