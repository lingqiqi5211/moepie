//! Isolated 0.1.17 comparison. Give MOEPIE_BASELINE an executable, never an
//! address. Only the transport peer is real. Proxy values are inert fixtures.
use super::*;
use reqwest::{Client, Response};
use std::{collections::BTreeMap, fs};
use tokio::net::TcpListener;

const HOSTS: [&str; 5] = [
    "localhost",
    "127.0.0.1:80",
    "[::1]",
    "desk.example",
    "localhost.",
];
const ORIGINS: [&str; 10] = [
    "file://",
    "https://app.example.",
    "",
    APP,
    "null",
    "http://localhost:1234",
    "https://elsewhere.example",
    "app://desktop",
    "http://bad.localhost",
    "https://desk.example",
];
const PATHS: [&str; 4] = ["/", "/v1/models", "/missing", "/me"];
const METHODS: [&str; 4] = ["GET", "HEAD", "POST", "OPTIONS"];
const PROXY: [&str; 4] = ["", "x-forwarded-for", "forwarded", "x-magpie-page-port"];

struct Sample {
    host: usize,
    origin: usize,
    path: usize,
    method: usize,
    proxy: usize,
    key: usize,
}
fn shuffled<const N: usize>(seed: &mut u64) -> [usize; N] {
    let mut values = std::array::from_fn(|i| i);
    for i in (1..N).rev() {
        *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        values.swap(i, (*seed >> 32) as usize % (i + 1));
    }
    values
}
fn matrix(seed: &mut u64) -> Vec<Sample> {
    let [hosts, origins, paths, methods, auth] = std::array::from_fn(|_| shuffled::<160>(seed));
    (0..160)
        .map(|i| Sample {
            host: hosts[i] % HOSTS.len(),
            origin: origins[i] % ORIGINS.len(),
            path: paths[i] % PATHS.len(),
            method: methods[i] % METHODS.len(),
            proxy: auth[i] / 5 % PROXY.len(),
            key: auth[i] % 5,
        })
        .collect()
}
impl Sample {
    async fn send(&self, client: &Client, addr: SocketAddr) -> Response {
        let url = format!("http://{addr}{}", PATHS[self.path]);
        let mut r = client
            .request(METHODS[self.method].parse().unwrap(), url)
            .header("host", HOSTS[self.host]);
        if !ORIGINS[self.origin].is_empty() {
            r = r.header("origin", ORIGINS[self.origin]);
        }
        if self.proxy != 0 {
            r = r.header(
                PROXY[self.proxy],
                ["", HERE, "for=192.0.2.7", "1"][self.proxy],
            );
        }
        if METHODS[self.method] == "OPTIONS" {
            r = r
                .header("access-control-request-method", "GET")
                .header("access-control-request-headers", "authorization, x-api-key")
                .header("access-control-request-private-network", "true");
        }
        match self.key {
            0 => r,
            1 => r.bearer_auth("fixture-bad"),
            2 => r.bearer_auth(GOOD),
            3 => r.header("x-api-key", GOOD),
            _ => r.bearer_auth("fixture-bad").header("x-goog-api-key", GOOD),
        }
        .send()
        .await
        .unwrap()
    }
}
fn observed(r: &Response) -> (u16, BTreeMap<String, Vec<u8>>) {
    let headers = r
        .headers()
        .iter()
        .filter(|(k, _)| {
            k.as_str().starts_with("access-control-")
                || matches!(k.as_str(), "vary" | "retry-after")
        })
        .map(|(k, v)| (k.to_string(), v.as_bytes().to_vec()))
        .collect();
    (r.status().as_u16(), headers)
}
async fn baseline(
    home: &TestSandbox,
    client: &Client,
    allow: &str,
) -> (moepie_core::proc::Child, SocketAddr) {
    let program = home.path(if cfg!(windows) { "old.exe" } else { "old" });
    fs::copy(std::env::var_os("MOEPIE_BASELINE").unwrap(), &program).unwrap();
    let dir = home.path(".config/moepie");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("providers.json"), r#"{"providers":[]}"#).unwrap();
    fs::write(
        dir.join("settings.json"),
        serde_json::json!({"lan":true,"corsOrigins":[APP]}).to_string(),
    )
    .unwrap();
    fs::write(
        dir.join("caller-keys.json"),
        serde_json::json!([{"id":"test","name":"test","lan":true,"secret":GOOD}]).to_string(),
    )
    .unwrap();
    let addr = TcpListener::bind((HERE, 0))
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    let child = home
        .command(program)
        .arg("serve")
        .env("PATH", home.path("tmp"))
        .env("MAGPIE_ADDR", addr.to_string())
        .env("MAGPIE_ALLOW_IPS", allow)
        .env("MAGPIE_NO_STATS", "1")
        .env("MAGPIE_NO_ACCOUNTS", "1")
        .env("DO_NOT_TRACK", "1")
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(r) = client.get(format!("http://{addr}/")).send().await {
                let info: serde_json::Value =
                    serde_json::from_slice(&r.bytes().await.unwrap()).unwrap();
                assert_eq!(info["pid"], child.id().unwrap());
                assert_eq!(info["version"], "0.1.17");
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    (child, addr)
}

#[tokio::test]
#[ignore = "requires an isolated 0.1.17 binary in MOEPIE_BASELINE"]
async fn compare() {
    let mut seed = std::env::var("GUARD_SEED").map_or(72, |s| s.parse().unwrap());
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let mut counts = BTreeMap::new();
    let mut mismatches = 0;
    for allow in ["", "198.51.100.5"].repeat(4) {
        // At most 48 unkeyed remote failures per fresh bucket.
        let home = TestSandbox::new();
        let (mut child, old) = baseline(&home, &client, allow).await;
        let (_keys, mut guard) = setup();
        policy(&mut guard).allow = Allow::new(Some(&[]), allow);
        let routes = Router::new().fallback(|req: Request| async move {
            if req.uri().path() != "/missing" && matches!(*req.method(), Method::GET | Method::HEAD)
            {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            }
        });
        let socket = TcpListener::bind((HERE, 0)).await.unwrap();
        let new = socket.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(
                socket,
                guard
                    .wrap(routes)
                    .into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        for s in matrix(&mut seed) {
            let before = observed(&s.send(&client, old).await);
            let after = observed(&s.send(&client, new).await);
            *counts.entry((before.0, after.0)).or_insert(0) += 1;
            if before != after
                && s.proxy != 0
                && PATHS[s.path] == "/me"
                && matches!(METHODS[s.method], "GET" | "HEAD")
                && s.key >= 2
                && matches!(ORIGINS[s.origin], "null" | APP | "http://bad.localhost")
            {
                // Remote page requests always get the anonymous CORS decision.
                let anonymous = Sample { key: 0, ..s };
                assert_eq!(after, observed(&anonymous.send(&client, old).await));
                eprintln!("anonymous page CORS {} -> {}", before.0, after.0);
            } else if before != after {
                eprintln!(
                    "{} {} {} {} proxy={} credential={} {} -> {} headers_equal={}",
                    METHODS[s.method],
                    PATHS[s.path],
                    HOSTS[s.host],
                    ORIGINS[s.origin],
                    s.proxy,
                    s.key,
                    before.0,
                    after.0,
                    before.1 == after.1
                );
                mismatches += 1;
            }
        }
        task.abort();
        child.kill().await.unwrap();
    }
    eprintln!("status pairs {counts:?}");
    assert_eq!(mismatches, 0);
}

// Replay the 0.1.17 fromWSL/asFromLoopback, local and allowedIn table
// with injected socket addresses. No host network configuration is involved.
#[tokio::test]
async fn wsl_replay() {
    let (home, mut g) = setup();
    let dir = home.path("guest");
    let key = WslKey::provision(&dir).unwrap();
    policy(&mut g).wsl = Some(Wsl::new(
        WslKey::load(&dir).unwrap().unwrap(),
        &["172.17.32.1/20"],
        vec![ip("::ffff:192.0.2.7")],
    ));
    let mut statuses = std::collections::BTreeMap::new();
    for list in ["", "198.51.100.5"] {
        policy(&mut g).allow = Allow::new(Some(&[]), list);
        for shared in [false, true] {
            policy(&mut g).shared = shared;
            for (peer, dest, matched) in [
                ("172.17.38.240", "172.17.32.1", true),
                ("172.17.38.240", LAN, true),
                (LAN, LAN, true),
                (LAN, "172.17.32.1", false),
                ("172.17.38.240", HERE, false),
                ("192.0.2.8", LAN, false),
            ] {
                for (value, guest) in [(key.as_str(), true), ("bad", false), (GOOD, false)] {
                    let mut r = request(peer, "/v1/models", &[("x-api-key", value)]);
                    r.extensions_mut().insert(Destination(ip(dest)));
                    let expected = if matched && guest {
                        200
                    } else if !list.is_empty() || !shared {
                        403
                    } else if value == GOOD {
                        200
                    } else {
                        401
                    };
                    let actual = status(&g, &mut r).await;
                    assert_eq!(
                        actual, expected,
                        "{peer} -> {dest} shared={shared} list={list}"
                    );
                    if actual == 200 {
                        assert_eq!(caller(&r).local, matched && guest);
                    }
                    *statuses.entry(actual).or_insert(0) += 1;
                }
            }
        }
    }
    eprintln!("WSL {statuses:?}");
}

const TEXT: &str = "/v1/chat/completions";
async fn text_server(guard: Guard) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let reader = body::Reader::new(body::room::Room::for_memory(0), 1024);
    let routes = Router::new().route(
        TEXT,
        axum::routing::post(|payload: axum::body::Bytes| async move {
            assert_eq!(payload, "{");
            StatusCode::BAD_REQUEST
        }),
    );
    let socket = TcpListener::bind((HERE, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(
            socket,
            guard
                .wrap(reader.wrap(routes))
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (addr, task)
}

async fn plain(client: &Client, addr: SocketAddr, origin: &str, keyed: bool) -> Response {
    let mut r = client
        .post(format!("http://{addr}{TEXT}"))
        .header("content-type", "text/plain;charset=UTF-8")
        .header("sec-fetch-site", "cross-site")
        .body("{");
    if !origin.is_empty() {
        r = r.header("origin", origin);
    }
    if keyed {
        r = r.bearer_auth(GOOD);
    }
    r.send().await.unwrap()
}
const PAGES: [(&str, u16, u16); 10] = [
    ("", 400, 400),
    ("http://localhost:8070", 400, 400),
    ("https://127.0.0.1", 400, 400),
    ("app://.", 400, 400),
    ("app://desktop_ui", 400, 400),
    ("file://", 400, 400),
    ("null", 403, 400),
    ("http://bad.localhost", 403, 400),
    (APP, 401, 400),
    ("https://foreign.example", 403, 403),
];
async fn text_cases(old: Option<SocketAddr>) {
    let (_keys, g) = setup();
    let (new, server) = text_server(g).await;
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let mut failures = 0;
    for (page, without, with) in PAGES {
        for (keyed, status) in [(false, without), (true, with)] {
            let after = observed(&plain(&client, new, page, keyed).await);
            let before = if let Some(old) = old {
                let before = observed(&plain(&client, old, page, keyed).await);
                eprintln!(
                    "origin={page} keyed={keyed} old={} new={}",
                    before.0, after.0
                );
                before
            } else {
                (status, after.1.clone())
            };
            if before != after || before.0 != status {
                failures += 1;
                eprintln!("origin={page} keyed={keyed} want={status} got={after:?}");
            }
        }
    }
    server.abort();
    assert_eq!(failures, 0);
}

#[tokio::test]
async fn text_origins() {
    text_cases(None).await;
}

#[tokio::test]
#[ignore = "requires an isolated 0.1.17 binary in MOEPIE_BASELINE"]
async fn compare_text() {
    let home = TestSandbox::new();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let (mut child, old) = baseline(&home, &client, "198.51.100.5").await;
    let checks = tokio::spawn(text_cases(Some(old))).await;
    child.kill().await.unwrap();
    checks.unwrap();
}

#[tokio::test]
#[ignore = "requires an isolated 0.1.17 binary in MOEPIE_BASELINE"]
async fn compare_absent() {
    let home = TestSandbox::new();
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let (mut child, old) = baseline(&home, &client, "").await;
    let file = home.path(".config/moepie/caller-keys.json");
    fs::remove_file(&file).unwrap();
    let response = client
        .get(format!("http://{old}/v1/models"))
        .bearer_auth("magpie")
        .send()
        .await
        .unwrap();
    let missing = !file.exists();
    child.kill().await.unwrap();
    assert!(missing);
    assert_eq!(response.status(), 200);
}
