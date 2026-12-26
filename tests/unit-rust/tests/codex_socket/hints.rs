use super::Pool;
use std::time::Duration;
use tokio::time::advance;

#[test]
fn changed_global_proxy_separates_idle_connections() {
    let endpoint = reqwest::Url::parse("https://fixture.invalid/responses").unwrap();
    let mut request = reqwest::Request::new(reqwest::Method::POST, endpoint.clone());
    request
        .headers_mut()
        .insert("session-id", "test".parse().unwrap());
    let turn = super::Turn {
        request,
        endpoint: &endpoint,
        account: "one",
        gateway_key: "client",
        proxy: None,
        translated: true,
        plain_zstd: None,
    };
    let key = |proxy| super::key(&turn, "{}", proxy).unwrap();
    assert_ne!(key("direct"), key("http://proxy.invalid"));
}

#[test]
fn handshake_scope() {
    let direct = super::handshake("a", None);
    assert_eq!(direct, super::handshake("a", Some(" ")));
    assert_ne!(direct, super::handshake("b", None));
    let scoped = super::handshake("a", Some("http://user:private@proxy.invalid"));
    assert!(!scoped.contains("private"));
    assert_ne!(direct, scoped);
    assert_ne!(
        scoped,
        super::handshake("a", Some("http://user:other@proxy.invalid"))
    );
}

#[tokio::test(start_paused = true)]
async fn independent_refusals() {
    let pool = Pool::default();
    pool.refuse("a", Some(9));
    pool.refuse("b", None);
    advance(Duration::from_secs(100)).await;
    // An in-flight larger request reports a later 1009 on the same host.
    // Renew the existing smaller threshold without extending the other host.
    pool.refuse("a", Some(20));
    assert_eq!(pool.hints.lock().unwrap().len(), 2);
    advance(Duration::from_secs(500)).await;
    assert!(pool.blocked("a", Some(9)));
    assert!(!pool.blocked("a", Some(8)));
    assert!(!pool.blocked("b", None));
    pool.refuse("a", Some(5));
    assert!(pool.blocked("a", Some(5)));
    pool.refuse("a", None);
    assert!(pool.blocked("a", None));
    assert_eq!(pool.hints.lock().unwrap().len(), 2);
    advance(Duration::from_secs(600)).await;
    pool.refuse("a", Some(40));
    assert_eq!(pool.hints.lock().unwrap().len(), 1);
    assert!(!pool.blocked("a", Some(9)));
    assert!(pool.blocked("a", Some(40)));
}

#[tokio::test(start_paused = true)]
async fn bounded_origins() {
    let pool = Pool::default();
    for n in 0..257 {
        pool.refuse(&n.to_string(), None);
    }
    assert_eq!(pool.hints.lock().unwrap().len(), 256);
    assert!(!pool.blocked("0", None));
    assert!(pool.blocked("1", None));
    assert!(pool.blocked("256", None));
}
