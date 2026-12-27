use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const OIDC: &str = "/v1/magpie/keys/oidc";
const TOKEN: &str = "Bearer fixture.oidc.token";

#[tokio::test]
async fn exchange_only() {
    let (_h, mut g) = setup();
    for peer in [LAN, HERE] {
        let mut r = request(peer, OIDC, &[("authorization", TOKEN)]);
        *r.method_mut() = Method::POST;
        assert_eq!(status(&g, &mut r).await, 200);
        assert_eq!(r.headers()["authorization"], TOKEN);
        assert!(caller(&r).who.is_none());
        assert_eq!(caller(&r).local, peer == HERE);
    }
    for (path, method, expected) in [
        (OIDC, Method::GET, 401),
        (OIDC, Method::OPTIONS, 401),
        ("/v1/magpie/keys/oidc/", Method::POST, 401),
        ("/v1/magpie/keys/%6fidc", Method::POST, 401),
        ("/v1/magpie/keys", Method::POST, 401),
        ("/mcp/magpie/image/files/a?token=x", Method::GET, 401),
        (OIDC, Method::POST, 401),
    ] {
        let mut r = request(LAN, path, &[]);
        *r.method_mut() = method;
        assert_eq!(status(&g, &mut r).await, expected, "{path}");
    }
    for (name, v, expected) in [
        ("origin", "https://foreign.example", 403),
        ("origin", "null", 403),
        ("x-api-key", "sk-magpie-revoked", 401),
        ("x-api-key", GOOD, 200),
    ] {
        let mut r = request(LAN, OIDC, &[("authorization", TOKEN), (name, v)]);
        *r.method_mut() = Method::POST;
        assert_eq!(status(&g, &mut r).await, expected);
        if expected == 200 {
            assert_eq!(r.headers()["authorization"], "Bearer magpie");
            assert_eq!(r.headers()["x-api-key"], "magpie");
        }
    }
    for restricted in [false, true] {
        policy(&mut g).shared = restricted;
        policy(&mut g).allow = Allow::new(Some(&[]), if restricted { "198.51.100.1" } else { "" });
        let mut r = request(LAN, OIDC, &[("authorization", TOKEN)]);
        *r.method_mut() = Method::POST;
        assert_eq!(status(&g, &mut r).await, 403);
    }
}

fn post_exchange(peer: &str, headers: &[(&str, &str)]) -> Request {
    let mut r = request(peer, OIDC, headers);
    *r.method_mut() = Method::POST;
    r
}

#[tokio::test]
async fn exchange_consumes_only_verified_guest_proof_or_a_local_placeholder() {
    let (home, mut g) = setup();
    let key = WslKey::provision(home.home()).unwrap();
    let guest = "172.17.38.240";
    policy(&mut g).wsl = Some(Wsl::new(
        WslKey::load(home.home()).unwrap().unwrap(),
        &["172.17.32.1/20"],
        vec![],
    ));
    policy(&mut g).shared = false;
    for (peer, proof) in [(HERE, "magpie"), (guest, &key[..])] {
        let mut r = post_exchange(peer, &[("authorization", TOKEN), ("x-api-key", proof)]);
        r.extensions_mut().insert(Destination(ip("172.17.32.1")));
        assert_eq!(status(&g, &mut r).await, 200, "{peer}");
        assert!(caller(&r).local && caller(&r).who.is_none());
        assert_eq!(r.headers()["authorization"], TOKEN);
        assert_eq!(r.headers()["x-api-key"], "magpie");
    }
    let mut r = post_exchange(
        guest,
        &[
            ("authorization", TOKEN),
            ("x-api-key", &key),
            ("x-goog-api-key", "sk-magpie-off"),
        ],
    );
    r.extensions_mut().insert(Destination(ip("172.17.32.1")));
    assert_eq!(status(&g, &mut r).await, 401);
    let mut r = post_exchange(guest, &[("authorization", TOKEN)]);
    r.extensions_mut().insert(Destination(ip("172.17.32.1")));
    assert_eq!(status(&g, &mut r).await, 403);
    policy(&mut g).shared = true;
    for (peer, proof) in [
        (HERE, &key[..]),
        (LAN, &key[..]),
        (LAN, "magpie"),
        (HERE, "other"),
    ] {
        let mut r = post_exchange(peer, &[("authorization", TOKEN), ("x-api-key", proof)]);
        assert_eq!(status(&g, &mut r).await, 401);
    }
}

#[tokio::test(start_paused = true)]
async fn token_only_bypasses_lookup() {
    let (home, mut g) = setup();
    let lookups = Arc::new(AtomicUsize::new(0));
    g.clock = Arc::new(Count(lookups.clone()));
    let shadow = g
        .keys
        .add("three parts", NewKey::Custom("fixture.oidc.token"))
        .unwrap();
    g.keys
        .edit(
            &shadow.key.id,
            &g.keys.list().unwrap().revision,
            Edit::Enabled(false),
            NOW,
        )
        .unwrap();
    let mut r = post_exchange(LAN, &[("authorization", TOKEN)]);
    assert_eq!(status(&g, &mut r).await, 200);
    assert!(caller(&r).who.is_none());
    std::fs::write(home.path("keys.json"), b"broken").unwrap();
    for token in [TOKEN, "bEaReR a_B.c-0.D"] {
        for (origin, expected) in [(None, 200), (Some("null"), 403), (Some(APP), 401)] {
            let mut r = post_exchange(LAN, &[("authorization", token)]);
            if let Some(value) = origin {
                r.headers_mut().insert("origin", value.parse().unwrap());
            }
            assert_eq!(status(&g, &mut r).await, expected);
            assert_eq!(r.headers()["authorization"], token);
        }
    }
    assert_eq!(lookups.load(Ordering::SeqCst), 0);
    for token in [
        "a.b.c",
        "Basic a.b.c",
        "Bearer a.b",
        "Bearer .b.c",
        "Bearer a..c",
        "Bearer a.b.",
        "Bearer a.b.c.d",
        "Bearer a.b.c=",
        "Bearer a. b.c",
        "Bearer sk-magpie-a.b.c",
    ] {
        let mut r = post_exchange(LAN, &[("authorization", token)]);
        assert_eq!(status(&g, &mut r).await, 401, "{token}");
    }
    for extra in ["x-api-key", "x-goog-api-key"] {
        for value in ["", "bad"] {
            let mut r = post_exchange(LAN, &[("authorization", TOKEN), (extra, value)]);
            assert_eq!(status(&g, &mut r).await, 401);
        }
    }
    for suffix in ["?key=", "?k%65y=bad"] {
        let mut r = post_exchange(LAN, &[("authorization", TOKEN)]);
        *r.uri_mut() = format!("{OIDC}{suffix}").parse().unwrap();
        assert_eq!(status(&g, &mut r).await, 401);
    }
    assert_eq!(lookups.load(Ordering::SeqCst), 16);
}

#[tokio::test(start_paused = true)]
async fn gateway_exchange_is_metered_and_scrubbed() {
    let (_home, g) = setup();
    let off = g
        .keys
        .add("off", NewKey::Custom("disabled-fixture"))
        .unwrap();
    g.keys
        .edit(
            &off.key.id,
            &g.keys.list().unwrap().revision,
            Edit::Enabled(false),
            NOW,
        )
        .unwrap();
    let valid = g.keys.add("generated", NewKey::Generated).unwrap();
    for i in 0..60 {
        let secret = ["bad", off.secret(), "sk-magpie-revoked"][i % 3];
        let mut r = post_exchange(LAN, &[("authorization", &format!("Bearer {secret}"))]);
        if i % 2 == 0 {
            r.headers_mut().insert("origin", "null".parse().unwrap());
        }
        assert_eq!(status(&g, &mut r).await, if i < 50 { 401 } else { 429 });
    }
    assert_eq!(code(&g, LAN, &[("x-api-key", "bad")]).await, 429);
    for peer in [LAN, HERE] {
        for secret in [GOOD, valid.secret()] {
            for origin in [None, Some("null")] {
                let mut r = post_exchange(peer, &[("authorization", &format!("Bearer {secret}"))]);
                if let Some(v) = origin {
                    r.headers_mut().insert("origin", v.parse().unwrap());
                }
                assert_eq!(status(&g, &mut r).await, 200);
                assert!(caller(&r).who.is_some());
                assert_eq!(r.headers()["authorization"], "Bearer magpie");
            }
        }
    }
    for headers in [vec![], vec![("authorization", "Bearer other")]] {
        assert_eq!(status(&g, &mut post_exchange(HERE, &headers)).await, 401);
    }
}

#[tokio::test]
async fn exchange_router() {
    let (_home, g) = setup();
    let routes = Router::new().route(
        OIDC,
        axum::routing::post(
            |Extension(c): Extension<Caller>, h: axum::http::HeaderMap| async move {
                assert!(!c.local && c.who.is_none());
                assert_eq!(h["authorization"], TOKEN);
                StatusCode::ACCEPTED
            },
        ),
    );
    let socket = tokio::net::TcpListener::bind((HERE, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            socket,
            g.wrap(routes)
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let response = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap()
        .post(format!("http://{addr}{OIDC}"))
        .header("x-forwarded-for", LAN)
        .header("authorization", TOKEN)
        .send()
        .await
        .unwrap();
    server.abort();
    assert_eq!(response.status(), 202);
}

#[tokio::test]
async fn listed_indirect() {
    let (_home, mut g) = setup();
    policy(&mut g).allow = Allow::new(Some(&[]), "198.51.100.5");
    for name in [
        "x-forwarded-for",
        "forwarded",
        "cf-connecting-ip",
        "x-magpie-page-port",
    ] {
        for (value, expected) in [("", 401), ("bad", 401), (GOOD, 200)] {
            let mut r = request(HERE, "/v1/models", &[(name, HERE), ("x-api-key", value)]);
            assert_eq!(status(&g, &mut r).await, expected, "{name}");
            if expected == 200 {
                assert!(!caller(&r).local);
            }
        }
    }
    policy(&mut g).trust_proxy = true;
    for header in ["x-forwarded-for", "x-magpie-page-port"] {
        assert_eq!(code(&g, HERE, &[(header, LAN)]).await, 401);
    }
    for peer in ["0.0.0.0", "ff02::1"] {
        assert_eq!(code(&g, peer, &[("x-api-key", GOOD)]).await, 403);
    }
    assert_eq!(
        code(&g, LAN, &[("x-forwarded-for", HERE), ("x-api-key", GOOD)]).await,
        403
    );
}

#[tokio::test]
async fn wsl_list_and_via() {
    let (home, mut g) = setup();
    let dir = home.path("wsl");
    let key = WslKey::provision(&dir).unwrap();
    policy(&mut g).shared = false;
    policy(&mut g).wsl = Some(Wsl::new(
        WslKey::load(&dir).unwrap().unwrap(),
        &["172.17.32.1/20"],
        vec![ip("::ffff:192.0.2.7")],
    ));
    for list in ["", "198.51.100.5"] {
        policy(&mut g).allow = Allow::new(Some(&[]), list);
        for dest in ["172.17.32.1", LAN, "::ffff:192.0.2.7"] {
            let mut r = request("172.17.38.240", "/", &[("x-api-key", &key)]);
            r.extensions_mut().insert(Destination(ip(dest)));
            assert_eq!(status(&g, &mut r).await, 200, "list={list} dest={dest}");
            assert!(caller(&r).local);
        }
    }
    for mark in ["x-forwarded-for", "x-magpie-page-port"] {
        let mut r = request("172.17.38.240", "/", &[("x-api-key", &key), (mark, HERE)]);
        r.extensions_mut().insert(Destination(ip(LAN)));
        assert_eq!(status(&g, &mut r).await, 403);
    }
}

#[test]
fn encoded_paths() {
    for path in [
        "/v1beta/models/gemini-2.5-pro%3AgenerateContent",
        "/v1%2Fmodels",
        "/mcp/a%2fb",
        "/%76%31/models",
        "/v1/a+b",
    ] {
        assert!(client_path(path), "{path}");
    }
    for path in [
        "/v1%2f..%2fapi",
        "/v1/%2e./api",
        "/v1/a%2f%2fb",
        "/v1/%252e%252e/api",
        "/v1/%5c",
        "/v1/%3f",
        "/v1/%23",
        "/v1/%00",
        "/v1/%7f",
        "/v1/%ff",
        "/v1/%",
        "/v1/%4",
        "/v1/%xz",
        "/%61pi",
    ] {
        assert!(!client_path(path), "{path}");
    }
}

#[tokio::test]
async fn app_authorities() {
    let (_home, g) = setup();
    for origin in [
        "app://.",
        "app://local_ui",
        "custom+ui://_my_app:80",
        "vscode-webview://pane_1",
    ] {
        assert_eq!(code(&g, HERE, &[("origin", origin)]).await, 200, "{origin}");
    }
    for origin in [
        "http://.",
        "https://desk_app",
        "HTTP://_app",
        "https://a_b:443",
        "app://a,https://x",
        "app://a b",
        "app://user@host",
        "app://a/path",
        "app://",
        "app://local_ui:bad",
        "app://local_ui:65536",
    ] {
        assert_eq!(code(&g, HERE, &[("origin", origin)]).await, 403, "{origin}");
    }
}

struct Count(Arc<AtomicUsize>);
impl Clock for Count {
    fn now(&self) -> Timestamp {
        self.0.fetch_add(1, Ordering::SeqCst);
        NOW
    }
}

#[tokio::test(start_paused = true)]
async fn throttle_before_lookup() {
    let (_home, mut g) = setup();
    let lookups = Arc::new(AtomicUsize::new(0));
    g.clock = Arc::new(Count(lookups.clone()));
    for i in 0..52 {
        let mut r = request(
            LAN,
            "/?key=four",
            &[
                ("authorization", &format!("Bearer unknown-{i}")),
                ("x-api-key", "two"),
                ("x-goog-api-key", "three"),
            ],
        );
        assert_eq!(status(&g, &mut r).await, if i < 50 { 401 } else { 429 });
    }
    assert_eq!(lookups.load(Ordering::SeqCst), 50);
    assert_eq!(code(&g, LAN, &[("x-api-key", GOOD)]).await, 200);
    let listing = g.keys.list().unwrap();
    g.keys
        .edit(
            &listing.keys[0].id,
            &listing.revision,
            Edit::Enabled(false),
            NOW,
        )
        .unwrap();
    assert_eq!(code(&g, LAN, &[("x-api-key", GOOD)]).await, 429);
    let fresh = g.keys.add("fresh", NewKey::Generated).unwrap();
    assert_eq!(code(&g, LAN, &[("x-api-key", fresh.secret())]).await, 200);
    assert_eq!(code(&g, LAN, &[("x-api-key", "wrong-again")]).await, 429);
    assert_eq!(
        code(
            &g,
            LAN,
            &[("x-api-key", fresh.secret()), ("authorization", "wrong")]
        )
        .await,
        200
    );
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(code(&g, LAN, &[("x-api-key", "other")]).await, 401);
}

fn single_worker() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .max_blocking_threads(1)
        .build()
        .unwrap()
}

fn block_worker() -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>) {
    let (release, blocked) = std::sync::mpsc::channel();
    let gate = tokio::task::spawn_blocking(move || {
        let _ = blocked.recv();
    });
    (release, gate)
}

#[tokio::test]
async fn deny_peer_before_query_errors() {
    let (_home, mut g) = setup();
    for path in ["/me?key=x", "/v1/magpie/me?key=x", "/?key=x&key=y"] {
        policy(&mut g).shared = false;
        assert_eq!(status(&g, &mut request(LAN, path, &[])).await, 403);
        policy(&mut g).shared = true;
        policy(&mut g).allow = Allow::new(None, "192.0.2.10");
        assert_eq!(status(&g, &mut request(LAN, path, &[])).await, 403);
        policy(&mut g).allow = Allow::new(Some(&[]), "");
        assert_eq!(status(&g, &mut request(LAN, path, &[])).await, 400);
    }
}

#[tokio::test]
async fn consume_every_guest_proof_but_keep_other_keys() {
    let (home, mut g) = setup();
    let key = WslKey::provision(home.home()).unwrap();
    policy(&mut g).shared = false;
    policy(&mut g).wsl = Some(Wsl::new(
        WslKey::load(home.home()).unwrap().unwrap(),
        &["172.17.32.1/20"],
        vec![],
    ));
    let guest = |extra: &str| {
        let mut r = request(
            "172.17.38.240",
            "/",
            &[
                ("authorization", &format!("Bearer {key}-cli")),
                ("x-api-key", &key),
                ("x-goog-api-key", extra),
            ],
        );
        r.extensions_mut().insert(Destination(ip("172.17.32.1")));
        r
    };
    let mut r = guest(GOOD);
    assert_eq!(status(&g, &mut r).await, 200);
    assert_eq!(caller(&r).who.as_ref().unwrap().key_name, "test");
    std::fs::write(home.path("keys.json"), b"broken").unwrap();
    let mut r = guest(&key);
    assert_eq!(status(&g, &mut r).await, 200);
    assert_eq!(caller(&r).agent, "codex");
    assert_eq!(status(&g, &mut guest("other")).await, 503);
}

#[tokio::test]
async fn bare_guest_proof_keeps_the_bearer_agent() {
    let (home, mut g) = setup();
    let key = WslKey::provision(home.home()).unwrap();
    policy(&mut g).shared = false;
    policy(&mut g).wsl = Some(Wsl::new(
        WslKey::load(home.home()).unwrap().unwrap(),
        &["172.17.32.1/20"],
        vec![],
    ));
    let mut r = request(
        "172.17.38.240",
        "/",
        &[
            ("authorization", "Bearer magpie-codex"),
            ("x-api-key", &key),
        ],
    );
    r.extensions_mut().insert(Destination(ip("172.17.32.1")));
    assert_eq!(status(&g, &mut r).await, 200);
    assert!(caller(&r).local);
    assert_eq!(caller(&r).agent, "codex");
    let mut r = request(
        "172.17.38.240",
        "/",
        &[
            ("authorization", &format!("Bearer {key}")),
            ("x-api-key", &format!("{key}-cli")),
        ],
    );
    r.extensions_mut().insert(Destination(ip("172.17.32.1")));
    assert_eq!(status(&g, &mut r).await, 200);
    assert_eq!(caller(&r).agent, "codex");
}

#[test]
fn concurrent_hits_never_wait_for_an_unpolled_success() {
    single_worker().block_on(async {
        let (_home, mut g) = setup();
        let another = g.keys.add("another", NewKey::Generated).unwrap();
        let count = Arc::new(AtomicUsize::new(0));
        g.clock = Arc::new(Count(count.clone()));
        for _ in 0..50 {
            assert_eq!(code(&g, LAN, &[]).await, 401);
        }
        for invalidate in [false, true] {
            if invalidate {
                g.keys.add("changed", NewKey::Generated).unwrap();
                // Refresh before asserting parallel hits. Missing or stale
                // filters serialize until one failed read publishes a new one.
                assert_eq!(code(&g, LAN, &[("x-api-key", "refresh")]).await, 429);
            }
            let n = count.load(Ordering::SeqCst);
            let h = [("x-api-key", another.secret())];
            let mut first = Box::pin(code(&g, LAN, &[("x-api-key", GOOD)]));
            let mut second = Box::pin(code(&g, LAN, &h));
            // A free worker could finish before the first poll returns.
            let (release, blocked) = block_worker();
            assert!(futures_util::poll!(&mut first).is_pending());
            assert!(futures_util::poll!(&mut second).is_pending());
            release.send(()).unwrap();
            blocked.await.unwrap();
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            assert_eq!(count.load(Ordering::SeqCst) - n, 2);
            assert_eq!(second.await, 200);
            assert_eq!(first.await, 200);
        }
    });
}

#[test]
fn exhausted_bucket_serializes_missing_and_invalidated_filters() {
    for edited in [false, true] {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .max_blocking_threads(2)
            .build()
            .unwrap()
            .block_on(async {
                let (_home, mut g) = setup();
                for _ in 0..49 {
                    assert_eq!(g.throttle.failed(Instant::now()), None);
                }
                let fresh = if edited {
                    assert_eq!(code(&g, LAN, &[]).await, 401);
                    Some(g.keys.add("fresh", NewKey::Generated).unwrap())
                } else {
                    assert_eq!(g.throttle.failed(Instant::now()), None);
                    None
                };
                let valid = fresh.as_ref().map_or(GOOD, |k| k.secret());
                let count = Arc::new(AtomicUsize::new(0));
                let (release, gate) = std::sync::mpsc::channel();
                let (started, ready) = tokio::sync::oneshot::channel();
                g.clock = Arc::new(HoldFirst {
                    reads: count.clone(),
                    gate: std::sync::Mutex::new(Some((started, gate))),
                });
                let mut first = Box::pin(code(&g, LAN, &[("x-api-key", "first")]));
                assert!(futures_util::poll!(&mut first).is_pending());
                ready.await.unwrap();
                let mut others = Box::pin(futures_util::future::join_all(
                    ["second", valid, "third", "fourth"].map(|secret| {
                        let guard = &g;
                        async move { code(guard, LAN, &[("x-api-key", secret)]).await }
                    }),
                ));
                assert!(futures_util::poll!(&mut others).is_pending());
                // The second blocking thread drains every admitted read before this barrier.
                tokio::task::spawn_blocking(|| ()).await.unwrap();
                assert_eq!(count.load(Ordering::SeqCst), 1, "edited={edited}");
                release.send(()).unwrap();
                assert_eq!(first.await, 429);
                assert_eq!(others.await, [429, 200, 429, 429]);
                assert_eq!(count.load(Ordering::SeqCst), 2);
            });
    }
}

type ReadGate = (
    tokio::sync::oneshot::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);
struct HoldFirst {
    reads: Arc<AtomicUsize>,
    gate: std::sync::Mutex<Option<ReadGate>>,
}
impl Clock for HoldFirst {
    fn now(&self) -> Timestamp {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let gate = self.gate.lock().unwrap().take();
        if let Some((started, wait)) = gate {
            started.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(10));
        }
        NOW
    }
}

#[test]
fn pending_filter_rechecks_before_reading() {
    single_worker().block_on(async {
        let (_home, mut g) = setup();
        let lookups = Arc::new(AtomicUsize::new(0));
        g.clock = Arc::new(Count(lookups.clone()));
        for _ in 0..49 {
            assert_eq!(g.throttle.failed(Instant::now()), None);
        }
        // Poll the first task through admission but stop before its file read.
        let (release, gate) = block_worker();
        let mut first = Box::pin(code(&g, LAN, &[("x-api-key", "first")]));
        let mut next = Box::pin(code(&g, LAN, &[("x-api-key", "second")]));
        assert!(futures_util::poll!(&mut first).is_pending());
        assert!(futures_util::poll!(&mut next).is_pending());
        release.send(()).unwrap();
        gate.await.unwrap();
        // Both requests are pending. Finish the read but poll the waiter first,
        // so a permit released by the blocking worker admits a second read.
        tokio::task::spawn_blocking(|| ()).await.unwrap();
        let results = tokio::join!(biased; next, first);
        assert_eq!(results, (429, 401));
        assert_eq!(lookups.load(Ordering::SeqCst), 1);
    });
}

#[test]
fn cancelled_snapshot_releases_the_waiter() {
    // Cancel after the blocking worker finishes but before the first future
    // publishes. The next request must be able to read a fresh snapshot.
    single_worker().block_on(async {
        let (home, g) = setup();
        for _ in 0..49 {
            assert_eq!(g.throttle.failed(Instant::now()), None);
        }
        let (release, gate) = block_worker();
        let mut first = Box::pin(code(&g, LAN, &[("x-api-key", "old-miss")]));
        assert!(futures_util::poll!(&mut first).is_pending());
        release.send(()).unwrap();
        gate.await.unwrap();
        tokio::task::spawn_blocking(|| ()).await.unwrap();
        let external = KeyStore::new(home.path("keys.json"));
        let fresh = external.add("new", NewKey::Generated).unwrap();
        drop(first);
        assert_eq!(code(&g, LAN, &[("x-api-key", "new-miss")]).await, 401);
        assert_eq!(code(&g, LAN, &[("x-api-key", fresh.secret())]).await, 200);
        assert_eq!(code(&g, LAN, &[("x-api-key", "still-bad")]).await, 429);
    });
}

#[tokio::test(start_paused = true)]
async fn clock_rollback_bounds_retry() {
    let (_home, g) = setup();
    let now = Instant::now();
    for _ in 0..50 {
        assert_eq!(g.throttle.failed(now + Duration::from_secs(600)), None);
    }
    assert_eq!(g.throttle.failed(now), Some(2));
    assert_eq!(g.throttle.failed(now + Duration::from_secs(1)), None);
}

#[tokio::test(start_paused = true)]
async fn empty_burst() {
    let (_home, mut g) = setup();
    let lookups = Arc::new(AtomicUsize::new(0));
    g.clock = Arc::new(Count(lookups.clone()));
    for _ in 0..50 {
        assert_eq!(code(&g, LAN, &[]).await, 401);
    }
    let before = lookups.load(Ordering::SeqCst);
    assert_eq!(code(&g, LAN, &[("x-api-key", "fresh-failure")]).await, 429);
    assert_eq!(lookups.load(Ordering::SeqCst), before);
    assert_eq!(code(&g, HERE, &[("x-api-key", "magpie")]).await, 200);
    assert_eq!(code(&g, LAN, &[("x-api-key", GOOD)]).await, 200);
    assert_eq!(status(&g, &mut request(LAN, "/me", &[])).await, 200);
    let mut post = request(LAN, OIDC, &[("authorization", TOKEN)]);
    *post.method_mut() = Method::POST;
    assert_eq!(status(&g, &mut post).await, 200);
}

#[tokio::test(start_paused = true)]
async fn remote_page_never_checks_keys() {
    let (home, mut g) = setup();
    let lookups = Arc::new(AtomicUsize::new(0));
    g.clock = Arc::new(Count(lookups.clone()));
    let valid = g.keys.add("generated", NewKey::Generated).unwrap();
    let off = g
        .keys
        .add("off", NewKey::Custom("disabled-fixture"))
        .unwrap();
    g.keys
        .edit(
            &off.key.id,
            &g.keys.list().unwrap().revision,
            Edit::Enabled(false),
            NOW,
        )
        .unwrap();
    for method in [Method::GET, Method::HEAD] {
        for (origin, expected) in [(None, 200), (Some("null"), 403), (Some(APP), 401)] {
            for secret in [
                None,
                Some(GOOD),
                Some(valid.secret()),
                Some(off.secret()),
                Some("bad"),
                Some("magpie-cli"),
                Some("sk-magpie-invalid"),
            ] {
                let mut headers = Vec::new();
                if let Some(value) = secret {
                    headers.push(("x-api-key", value));
                }
                if let Some(value) = origin {
                    headers.push(("origin", value));
                }
                let mut r = request(LAN, "/me", &headers);
                *r.method_mut() = method.clone();
                assert_eq!(status(&g, &mut r).await, expected);
                if expected == 200 {
                    assert!(caller(&r).who.is_none());
                    assert_eq!(caller(&r).agent, "other");
                    if secret.is_some() {
                        assert_eq!(r.headers()["x-api-key"], "magpie");
                    }
                }
            }
        }
    }
    std::fs::write(home.path("keys.json"), b"broken").unwrap();
    let mut r = request(
        HERE,
        "/me",
        &[("forwarded", HERE), ("authorization", TOKEN)],
    );
    assert_eq!(status(&g, &mut r).await, 200);
    assert_eq!(r.headers()["authorization"], "Bearer magpie");
    assert_eq!(lookups.load(Ordering::SeqCst), 0);
    assert_eq!(code(&g, LAN, &[("x-api-key", GOOD)]).await, 401);
    assert_eq!(lookups.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn missing_file() {
    let (home, g) = setup();
    std::fs::remove_file(home.path("keys.json")).unwrap();
    assert_eq!(
        code(&g, HERE, &[("authorization", "Bearer magpie")]).await,
        200
    );
    assert_eq!(
        code(&g, HERE, &[("x-api-key", "sk-magpie-removed")]).await,
        401
    );
    assert_eq!(
        code(&g, LAN, &[("authorization", "Bearer magpie")]).await,
        401
    );
    assert!(!home.path("keys.json").exists());
    std::fs::write(home.path("keys.json"), b"broken").unwrap();
    assert_eq!(
        code(&g, HERE, &[("authorization", "Bearer magpie")]).await,
        503
    );
}
