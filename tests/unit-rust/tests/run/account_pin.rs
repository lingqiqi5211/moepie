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
