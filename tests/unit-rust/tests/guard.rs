pub use moepie_gateway::{body, guard};
#[path = "guard/differential.rs"]
mod differential;
#[path = "guard/cases.rs"]
mod guard_cases;
#[path = "guard/review.rs"]
mod review;
use axum::{
    Router,
    body::Body,
    extract::{ConnectInfo, Extension, Request},
    http::{Method, StatusCode},
    response::IntoResponse,
    routing::get,
};
use guard::{
    Caller, Guard, Policy,
    allow::{Allow, Destination, Interfaces, Wsl, WslKey},
    caller::client_path,
};
use moepie_core::{
    access::{Edit, Issue, KeyStore, MIN_TTL, NewKey},
    clock::{Clock, Timestamp},
    gateway_settings::GatewaySettings,
};
use moepie_unit_tests::TestSandbox;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use tokio::time::Instant;
const HERE: &str = "127.0.0.1";
const LAN: &str = "192.0.2.7";
const GOOD: &str = "fixture-valid-1";
const APP: &str = "https://app.example";
const NOW: Timestamp = Timestamp::UNIX_EPOCH;
struct Fixed(Timestamp);
impl Clock for Fixed {
    fn now(&self) -> Timestamp {
        self.0
    }
}
fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}
fn setup() -> (TestSandbox, Guard) {
    let home = TestSandbox::new();
    let keys = KeyStore::create(&home.path("keys.json")).unwrap();
    keys.add("test", NewKey::Custom(GOOD)).unwrap();
    let settings = GatewaySettings {
        lan: true,
        cors_origins: vec![
            "https://APP.example:443/".into(),
            "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
        ],
        ..Default::default()
    };
    let mut policy = Policy::new(Some(&settings), "");
    policy.agents.ids.push(("cli".into(), "codex".into()));
    (
        home,
        Guard {
            policy: Arc::new(policy),
            clock: Arc::new(Fixed(NOW)),
            keys,
            throttle: Arc::default(),
        },
    )
}
fn policy(g: &mut Guard) -> &mut Policy {
    Arc::get_mut(&mut g.policy).unwrap()
}
fn request(peer: &str, path: &str, headers: &[(&str, &str)]) -> Request {
    let mut builder = Request::builder()
        .uri(path)
        .extension(ConnectInfo(SocketAddr::new(ip(peer), 12345)));
    if !headers.iter().any(|(k, _)| *k == "host") {
        builder = builder.header("host", "localhost");
    }
    for &(k, v) in headers {
        builder = builder.header(k, v);
    }
    builder.body(Body::empty()).unwrap()
}
async fn status(g: &Guard, req: &mut Request) -> u16 {
    match g.authorize(req).await {
        Ok(cors) if cors.preflight => 204,
        Ok(cors) if cors.needs_key => 401,
        Ok(_) => 200,
        Err(e) => e.into_response().status().as_u16(),
    }
}
async fn code(g: &Guard, peer: &str, h: &[(&str, &str)]) -> u16 {
    status(g, &mut request(peer, "/v1/models", h)).await
}
fn caller(req: &Request) -> &Caller {
    req.extensions().get::<Caller>().unwrap()
}

#[test]
fn allowed_peers() {
    let list = [
        "::ffff:192.0.2.2/120",
        "2001:db8::8/61",
        "[fd00::1]",
        "bad",
        "203.0.113.4",
    ]
    .map(String::from);
    let allowed = Allow::new(Some(&list), "");
    for peer in [
        LAN,
        "::ffff:192.0.2.0",
        "192.0.2.255",
        "::1",
        "127.1.2.3",
        "2001:db8:0:7::1",
        "fd00::1",
        "203.0.113.4",
    ] {
        assert!(allowed.permits(ip(peer), &[]), "{peer}");
    }
    for peer in ["192.0.3.0", "2001:db8:0:8::1", "fd00::2", "203.0.113.5"] {
        assert!(!allowed.permits(ip(peer), &[]));
    }
    let env = Allow::new(
        Some(&list),
        "198.51.100.2; ::ffff:198.51.100.3,\tfd01::2\n10.0.0.0/8",
    );
    assert!(!env.permits(ip(LAN), &[]));
    for peer in ["198.51.100.2", "198.51.100.3", "fd01::2", "10.20.30.1"] {
        assert!(env.permits(ip(peer), &[]));
    }
    for bad in [
        "foo",
        "192.0.2.2/33",
        "::ffff:192.0.2.2/95",
        "192.0.2.2/+0",
        "fe80::1%2",
        ";;",
    ] {
        assert!(!Allow::new(Some(&[]), bad).permits(ip(LAN), &[]));
    }
    for allow in [Allow::new(None, ""), Allow::new(Some(&["bad".into()]), "")] {
        assert!(!allow.permits(ip(LAN), &[]));
        assert!(allow.permits(ip(HERE), &[]));
        assert!(allow.permits(ip(LAN), &[ip(LAN)]));
    }
    for peer in ["0.0.0.0", "::", "ff00::1", "224.0.0.1"] {
        assert!(!Allow::new(Some(&[]), "").permits(ip(peer), &[]));
    }
}
#[test]
fn interface_cache() {
    let mut cache = Interfaces::default();
    let t = Instant::now();
    assert_eq!(
        cache.refresh(t, || Ok(vec![ip("::ffff:192.0.2.7")])),
        [ip(LAN)]
    );
    assert_eq!(
        cache.refresh(t + Duration::from_millis(999), || panic!()),
        [ip(LAN)]
    );
    assert!(
        cache
            .refresh(t + Duration::from_secs(1), || Err(
                std::io::ErrorKind::PermissionDenied.into()
            ))
            .is_empty()
    );
    assert!(!cache.contains(ip(LAN)));
    assert!(
        cache
            .refresh(t + Duration::from_millis(1999), || panic!())
            .is_empty()
    );
    assert!(
        cache
            .refresh(t + Duration::from_secs(2), || Ok(vec![]))
            .is_empty()
    );
    assert_eq!(cache.refresh(t, || Ok(vec![ip(LAN); 257])).len(), 256);
    assert!(cache.contains(ip(LAN)));
    assert!(cache.clone().outbound().is_empty());
    cache.refresh(t + Duration::from_secs(1), || Ok(vec![ip(LAN); 256]));
    assert_eq!(cache.outbound().len(), 256);
}
#[tokio::test]
async fn allow_before_auth() {
    let (_h, mut g) = setup();
    policy(&mut g).allow = Allow::new(Some(&[]), "192.0.2.7");
    for _ in 0..55 {
        assert_eq!(
            code(
                &g,
                "192.0.2.8",
                &[("x-forwarded-for", LAN), ("x-api-key", GOOD)]
            )
            .await,
            403
        );
    }
    assert_eq!(code(&g, LAN, &[]).await, 401);
    assert_eq!(
        code(&g, LAN, &[("x-forwarded-for", HERE), ("x-api-key", GOOD)]).await,
        200
    );
    assert_eq!(
        code(&g, HERE, &[("x-forwarded-for", LAN), ("x-api-key", GOOD)]).await,
        200
    );
    policy(&mut g).allow = Allow::new(None, "");
    assert_eq!(code(&g, LAN, &[("x-api-key", GOOD)]).await, 403);
    let mut r = request(HERE, "/", &[]);
    r.extensions_mut().remove::<ConnectInfo<SocketAddr>>();
    assert_eq!(status(&g, &mut r).await, 403);
}
#[tokio::test]
async fn proxy_and_page() {
    let (_h, mut g) = setup();
    for name in [
        "forwarded",
        "x-forwarded-for",
        "x-forwarded-host",
        "x-forwarded-proto",
        "x-real-ip",
        "cf-connecting-ip",
        "true-client-ip",
        "tailscale-user-login",
        "x-magpie-page-port",
    ] {
        assert_eq!(code(&g, HERE, &[(name, "")]).await, 401, "{name}");
        let mut r = request(
            "::ffff:127.0.0.1",
            "/",
            &[(name, HERE), ("x-api-key", GOOD)],
        );
        assert_eq!(status(&g, &mut r).await, 200);
        assert!(!caller(&r).local);
        assert!(!r.headers().contains_key("x-magpie-page-port"));
    }
    policy(&mut g).shared = false;
    assert_eq!(code(&g, HERE, &[("forwarded", HERE)]).await, 403);
    policy(&mut g).trust_proxy = true;
    assert_eq!(code(&g, HERE, &[("forwarded", LAN)]).await, 200);
    assert_eq!(
        code(&g, LAN, &[("forwarded", HERE), ("x-api-key", GOOD)]).await,
        403
    );
    assert_eq!(code(&g, HERE, &[("x-magpie-page-port", "1")]).await, 403);
    policy(&mut g).shared = true;
    assert_eq!(
        code(&g, "::ffff:192.0.2.7", &[("forwarded", HERE)]).await,
        401
    );
}
#[tokio::test]
async fn keys_and_routes() {
    let (_home, g) = setup();
    for path in [
        "/v1/models",
        "/wrong",
        "/mcp/a",
        "/me/",
        "/v1/magpie/me",
        "/v1/messages/count_tokens",
        "/v1beta/models",
        "/backend-api/codex/responses",
    ] {
        assert_eq!(status(&g, &mut request(LAN, path, &[])).await, 401);
    }
    for method in [Method::GET, Method::HEAD, Method::POST] {
        let mut r = request(LAN, "/me", &[]);
        *r.method_mut() = method.clone();
        assert_eq!(
            status(&g, &mut r).await,
            if method == Method::POST { 401 } else { 200 }
        );
    }
    for path in ["/me?key=fake", "/v1/magpie/me?%6Bey=fake", "/?key=x&key=y"] {
        assert_eq!(status(&g, &mut request(HERE, path, &[])).await, 400);
    }
    for key in ["x-api-key", "x-goog-api-key"] {
        let mut r = request(
            LAN,
            "/",
            &[("authorization", "Bearer not-this-one"), (key, GOOD)],
        );
        assert_eq!(status(&g, &mut r).await, 200);
        assert_eq!(caller(&r).who.as_ref().unwrap().key_name, "test");
        assert_eq!(r.headers()[key], "magpie");
        assert_eq!(r.headers()["authorization"], "Bearer magpie");
    }
    let mut r = request(LAN, "/?key=fixture-valid-1", &[("authorization", "Bearer")]);
    assert_eq!(status(&g, &mut r).await, 200);
    assert_eq!(r.uri(), "/");
    assert_eq!(caller(&r).who.as_ref().unwrap().key_name, "test");
    for path in ["/?key=", "/?key=++", "/?%6Bey="] {
        let mut r = request(
            HERE,
            path,
            &[("x-api-key", " "), ("authorization", "Bearer")],
        );
        assert_eq!(status(&g, &mut r).await, 200);
        assert_eq!(r.uri(), "/");
        assert!(caller(&r).who.is_none());
    }
    let mut r = request(LAN, "/a?q=%2f&%6bey=fixture-valid-1&z=+", &[]);
    assert_eq!(status(&g, &mut r).await, 200);
    assert_eq!(r.uri(), "/a?q=%2f&z=+");
    for v in [GOOD, "bEaReR   fixture-valid-1"] {
        assert_eq!(code(&g, LAN, &[("authorization", v)]).await, 200);
    }
    assert_eq!(code(&g, HERE, &[("authorization", "anything")]).await, 200);
    assert_eq!(
        code(&g, HERE, &[("x-api-key", "sk-magpie-revoked")]).await,
        401
    );
}

#[tokio::test]
async fn managed_credentials() {
    let (home, mut g) = setup();
    let custom = g
        .keys
        .add("custom", NewKey::Custom("magpie-private"))
        .unwrap();
    let mut r = request(HERE, "/", &[("x-api-key", custom.secret())]);
    assert_eq!(status(&g, &mut r).await, 200);
    assert_eq!(caller(&r).agent, "other");
    assert_eq!(caller(&r).who.as_ref().unwrap().key_name, "custom");
    let browser = g.keys.add("browser", NewKey::Browser).unwrap();
    let h = [("x-api-key", browser.secret())];
    assert_eq!(code(&g, HERE, &h).await, 403);
    let mut r = request(LAN, "/v1/magpie/browser/extension", &h);
    assert_eq!(status(&g, &mut r).await, 200);
    *r.method_mut() = Method::POST;
    r.headers_mut()
        .insert("x-api-key", browser.secret().parse().unwrap());
    assert_eq!(status(&g, &mut r).await, 403);
    let parent = g.keys.add("issuer", NewKey::Generated).unwrap();
    let edit = |e| {
        g.keys
            .edit(&parent.key.id, &g.keys.list().unwrap().revision, e, NOW)
            .unwrap()
    };
    edit(Edit::Issues(true));
    let child = g
        .keys
        .issue(
            Some(&g.keys.check(parent.secret(), NOW).unwrap()),
            Issue {
                ttl: MIN_TTL,
                ..Default::default()
            },
            NOW,
        )
        .unwrap();
    let h = [("x-api-key", child.secret())];
    assert_eq!(code(&g, HERE, &h).await, 200);
    g.clock = Arc::new(Fixed(NOW.checked_add(MIN_TTL).unwrap()));
    assert_eq!(code(&g, HERE, &h).await, 401);
    g.clock = Arc::new(Fixed(NOW));
    edit(Edit::Enabled(false));
    assert_eq!(code(&g, HERE, &h).await, 401);
    assert_eq!(
        code(
            &g,
            LAN,
            &[("authorization", child.secret()), ("x-api-key", GOOD)]
        )
        .await,
        200
    );
    std::fs::write(home.path("keys.json"), b"broken").unwrap();
    assert_eq!(code(&g, HERE, &[("x-api-key", GOOD)]).await, 503);
    assert_eq!(code(&g, LAN, &[("x-api-key", GOOD)]).await, 401);
}

#[tokio::test(start_paused = true)]
async fn throttle_and_redaction() {
    let (_h, g) = setup();
    for i in 0..50 {
        assert_eq!(
            code(&g, LAN, &[("x-api-key", "bad-secret-9z7q")]).await,
            401,
            "{i}"
        );
    }
    let mut req = request(HERE, "/", &[("forwarded", "for=127.0.0.1")]);
    let reply = g.authorize(&mut req).await.err().unwrap().into_response();
    assert_eq!(reply.status(), 429);
    assert_eq!(reply.headers()["retry-after"], "2");
    assert_eq!(code(&g, LAN, &[("x-api-key", GOOD)]).await, 200);
    assert_eq!(code(&g, HERE, &[]).await, 200);
    tokio::time::advance(Duration::from_millis(500)).await;
    assert_eq!(code(&g, LAN, &[]).await, 429);
    tokio::time::advance(Duration::from_millis(500)).await;
    assert_eq!(code(&g, LAN, &[]).await, 401);
    assert_eq!(code(&g, LAN, &[]).await, 429);
    tokio::time::advance(Duration::from_secs(80)).await;
    let mut bytes = vec![];
    for secret in ["q", "bad-secret-9z7q"] {
        let mut r = request(LAN, "/", &[("authorization", secret)]);
        let response = g.authorize(&mut r).await.err().unwrap().into_response();
        assert_eq!(response.status(), 401);
        bytes.push(
            axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap(),
        );
    }
    assert_eq!(bytes[0], bytes[1]);
    assert!(!String::from_utf8_lossy(&bytes[1]).contains("9z7q"));
}
