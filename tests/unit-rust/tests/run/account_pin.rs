use super::*;
use moepie_core::access::Edit;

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
