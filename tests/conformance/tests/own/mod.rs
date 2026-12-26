//! Run the same isolated listener checks with and without MOEPIE_BASELINE.
mod ollama;
use super::*;

#[tokio::test]
async fn management_contract() {
    let target = Target::selected();
    let mut up = Upstream::start().await;
    let g = target.start(&up.url).await;
    let mut cases = Cases::default();
    discovery(&g, &mut cases).await;
    for (path, field, value) in [
        ("/v1beta/models", "/models/0/name", json!("models/fake/m1")),
        ("/v1/magpie/usage?period=7d", "/period", json!("7d")),
        ("/v1/magpie/usage/requests?period=today", "/rows", json!([])),
        ("/v1/magpie/quotas", "/data", json!([])),
        ("/v1/magpie/quotas/history", "/data", json!([])),
        ("/v1/magpie/quotas/cards", "/data", json!([])),
        ("/v1/magpie/keys", "/keys", json!([])),
        ("/v1/magpie/limit", "/limited", json!(false)),
        ("/v1/magpie/route?session=absent", "/route", Value::Null),
        ("/v1/magpie/trace", "/object", json!("trace")),
        ("/v1/magpie/concurrency", "/requests", json!(0)),
        ("/api/version", "/version", json!("0.12.6")),
        ("/api/tags", "/models/0/name", json!("fake/m1")),
    ] {
        let v = object(g.get(path), 200, path).await;
        assert_eq!(v.pointer(field), Some(&value), "{path}");
        assert!(!v.to_string().contains("provider-test"));
    }
    for (path, code) in [
        ("/v1/magpie/me", 401),
        ("/v1/magpie/me?key=test", 400),
        ("/v1/magpie/route", 400),
    ] {
        let v = object(g.get(path), code, path).await;
        assert!(v["error"]["message"].is_string());
    }
    let page = expect(g.get("/me"), 200, "/me").await;
    assert!(
        page.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(!page.text().await.unwrap().contains("provider-test"));
    for path in ["/v1/magpie/keys", "/v1/magpie/usage/requests"] {
        assert_eq!(
            object(g.post(path, "{}"), 400, path).await["error"]["type"],
            "invalid_request_error"
        );
    }
    for path in ["/api/show", "/api/chat", "/api/generate"] {
        assert_eq!(
            object(g.post(path, "{}"), 400, path).await["error"],
            "model is required"
        );
        let v = object(g.post(path, r#"{"model":"fake/m1"}"#), 200, path).await;
        if path == "/api/show" {
            assert_eq!(v["details"]["family"], "magpie");
        } else {
            assert_eq!(v["done_reason"], "load");
        }
    }
    let v = object(g.post("/v1/magpie/quotas/refresh", "{}"), 200, "refresh").await;
    assert_eq!(v["data"], json!([]));
    up.assert_idle();
    drop(g);
    up.stop().await;
}
