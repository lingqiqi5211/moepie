#[path = "live_outbound/http2.rs"]
mod http2;
#[path = "live_outbound/keepalive.rs"]
mod keepalive;
#[path = "live_outbound/redirect.rs"]
mod redirect;
#[path = "live_outbound/socks.rs"]
mod socks;

use axum::{
    Router,
    extract::{ConnectInfo, Request},
    http::{StatusCode, header},
    response::IntoResponse,
};
use moepie_core::{catalog::FetchError, providers::ProviderSettings};
use moepie_server::outbound::{Clients, Proxies};
use reqwest::{Method, Url};
use std::{
    collections::HashSet,
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::{net::TcpListener, sync::Notify, task::JoinHandle};

#[derive(Clone, Default)]
struct Seen {
    peers: Arc<Mutex<HashSet<SocketAddr>>>,
    requests: Arc<Mutex<Vec<String>>>,
    started: Arc<Notify>,
    release: Arc<Notify>,
}
struct Server {
    base: String,
    seen: Seen,
    task: JoinHandle<()>,
}
impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        assert!(!matches!(addr.port(), 3425 | 3430));
        let seen = Seen::default();
        let record = seen.clone();
        let app = Router::new().fallback(
            move |ConnectInfo(peer): ConnectInfo<SocketAddr>, req: Request| {
                let record = record.clone();
                async move {
                    let path = req.uri().path();
                    record.peers.lock().unwrap().insert(peer);
                    record.requests.lock().unwrap().push(path.to_string());
                    if path == "/wait" {
                        record.started.notify_one();
                        record.release.notified().await;
                    }
                    if path == "/redirect" {
                        return (
                            StatusCode::TEMPORARY_REDIRECT,
                            [(header::LOCATION, "/never")],
                            "stay",
                        )
                            .into_response();
                    }
                    "answer".into_response()
                }
            },
        );
        let task = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            base: format!("http://{addr}"),
            seen,
            task,
        }
    }
    fn count(&self) -> usize {
        self.seen.peers.lock().unwrap().len()
    }
    async fn stop(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

#[tokio::test]
async fn peer_deadline_returns_the_original_redirect() {
    let server = Server::start().await;
    let pool = Clients::new("direct");
    let url = format!("{}/redirect", server.base).parse().unwrap();
    let mut req = reqwest::Request::new(Method::POST, url);
    req.headers_mut()
        .insert("x-moepie-trail", "here".parse().unwrap());
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let response = pool.send_until(req, None, deadline).await.unwrap();
    assert_eq!(response.status(), 307);
    assert_eq!(response.headers()[header::LOCATION], "/never");
    assert_eq!(response.text().await.unwrap(), "stay");
    assert_eq!(server.seen.requests.lock().unwrap().len(), 1);
    server.stop().await;
}

#[tokio::test]
async fn remote_calls_reuse_tcp_do_not_follow_and_retire_after_region_failure() {
    let s = Server::start().await;
    let mut provider = ProviderSettings::from_preset("remote-magpie", None).unwrap();
    provider.endpoints.chat = Some(format!("{}/v1", s.base));
    provider.add_key("sample-peer", None).unwrap();
    let pool = Clients::new("direct");
    for path in ["/v1/models", "/v1/chat/completions", "/redirect"] {
        let url = format!("{}{path}", s.base).parse().unwrap();
        let req = reqwest::Request::new(Method::POST, url);
        let reply = provider
            .send_remote(&pool, provider.keys.first(), req, Default::default())
            .await
            .unwrap();
        if path == "/redirect" {
            assert_eq!(reply.status(), 307);
            assert_eq!(reply.text().await.unwrap(), "stay");
        } else {
            assert_eq!(reply.text().await.unwrap(), "answer");
        }
    }
    assert_eq!(s.count(), 1);
    assert_eq!(s.seen.requests.lock().unwrap().len(), 3);
    let url: Url = s.base.parse().unwrap();
    pool.retire(&url, None).unwrap();
    let client = pool.get(&url, None).unwrap();
    assert_eq!(
        client.get(url).send().await.unwrap().text().await.unwrap(),
        "answer"
    );
    assert_eq!(s.count(), 2);
    s.stop().await;
}

#[tokio::test]
async fn changing_proxy_keeps_an_inflight_response_and_the_cache_is_bounded() {
    let a = Server::start().await;
    let b = Server::start().await;
    let pool = Clients::new("direct");
    let url: Url = "http://upstream.invalid/wait".parse().unwrap();
    let old = pool.get(&url, Some(&a.base)).unwrap();
    let pending = tokio::spawn(old.get(url.clone()).send());
    a.seen.started.notified().await;
    let url = url.join("/next").unwrap();
    let next = || {
        pool.get(&url, Some(&b.base))
            .unwrap()
            .get(url.clone())
            .send()
    };
    for _ in 0..2 {
        assert_eq!(next().await.unwrap().text().await.unwrap(), "answer");
    }
    assert_eq!(b.count(), 1);
    for i in 0..128 {
        let target = format!("https://test-{i}.invalid/").parse().unwrap();
        pool.get(&target, None).unwrap();
    }
    assert_eq!(next().await.unwrap().text().await.unwrap(), "answer");
    assert_eq!(b.count(), 2);
    a.seen.release.notify_one();
    assert_eq!(
        pending.await.unwrap().unwrap().text().await.unwrap(),
        "answer"
    );
    assert_eq!(a.count(), 1);
    a.stop().await;
    b.stop().await;
}

#[tokio::test]
async fn recent_hit_survives_a_full_pool_but_an_idle_origin_is_evicted() {
    let hot = Server::start().await;
    let cold = Server::start().await;
    let pool = Clients::new("direct");
    let hit = |s: &Server| {
        let url: Url = s.base.parse().unwrap();
        pool.get(&url, None).unwrap().get(url).send()
    };
    for s in [&hot, &cold] {
        assert_eq!(hit(s).await.unwrap().text().await.unwrap(), "answer");
    }
    for i in 0..127 {
        if i == 126 {
            assert_eq!(hit(&hot).await.unwrap().text().await.unwrap(), "answer");
            assert_eq!(hot.count(), 1);
        }
        let target = format!("https://test-{i}.invalid/").parse().unwrap();
        pool.get(&target, None).unwrap();
    }
    for s in [&hot, &cold] {
        assert_eq!(hit(s).await.unwrap().text().await.unwrap(), "answer");
    }
    assert_eq!(hot.count(), 1);
    assert_eq!(cold.count(), 2);
    hot.stop().await;
    cold.stop().await;
}

#[test]
fn no_proxy_cidr_boundaries_on_both_address_families() {
    for (network, inside, outside, bad) in [
        (
            "2001:db8:1234::/48",
            "[2001:db8:1234:ffff::1]",
            "[2001:db8:1235::1]",
            "2001:db8:1234:ffff::1/129",
        ),
        (
            "192.0.2.128/25",
            "192.0.2.128",
            "192.0.2.127",
            "192.0.2.128/33",
        ),
    ] {
        for (rule, host, expected) in [
            (network, inside, None),
            (network, outside, Some(8901)),
            (bad, inside, Some(8901)),
        ] {
            let pool = Clients::with_proxies(
                "",
                Proxies {
                    https: "proxy.invalid:8901".into(),
                    no_proxy: rule.into(),
                    ..Default::default()
                },
            );
            let url = format!("https://{host}/").parse().unwrap();
            let actual = pool.proxy(&url, None, &[]).unwrap().and_then(|p| p.port());
            assert_eq!(actual, expected, "{rule} for {host}");
        }
    }
}

#[test]
fn lan_bypasses_only_parseable_inherited_proxies() {
    let lan = "https://192.168.1.2/".parse().unwrap();
    let public = "https://192.0.2.1/".parse().unwrap();
    for raw in ["ftp://bad.invalid", "socks5h:///missing-host"] {
        let pool = Clients::with_proxies(raw, Proxies::default());
        assert_eq!(pool.proxy(&lan, None, &[]), Ok(None));
        assert_eq!(pool.proxy(&lan, Some(raw), &[]), Err(FetchError::Invalid));
        assert_eq!(pool.proxy(&public, None, &[]), Err(FetchError::Invalid));
    }
    for raw in ["http://bad host", "http://bad\thost"] {
        let pool = Clients::with_proxies(raw, Proxies::default());
        assert_eq!(pool.proxy(&lan, None, &[]), Err(FetchError::Invalid));
    }
}

#[test]
fn precedence_loopback_lan_and_bypass() {
    let env = Proxies {
        https: "env.invalid:8901".into(),
        all: "all.invalid:8902".into(),
        no_proxy: "*.skip.invalid,192.0.2.0/24".into(),
        system: "system.invalid:8903".into(),
        bypass: vec![".skip.invalid".into()],
        ..Default::default()
    };
    let pool = Clients::with_proxies("", env);
    let port = |address: &str, proxy| {
        pool.proxy(&address.parse().unwrap(), proxy, &[])
            .unwrap()
            .and_then(|v| v.port())
    };
    assert_eq!(port("https://api.invalid", None), Some(8901));
    assert_eq!(port("http://api.invalid", None), Some(8902));
    assert_eq!(port("https://a.skip.invalid", None), None);
    assert_eq!(port("https://api.invalid", Some("direct")), None);
    for address in [
        "http://x.localhost",
        "http://127.1.2.3",
        "http://[::1]",
        "http://[::ffff:127.0.0.1]",
    ] {
        assert_eq!(port(address, Some("own.invalid:8888")), None);
    }
    for address in [
        "http://nas.local",
        "http://172.16.5.8",
        "https://100.64.10.1",
        "https://[fe80::1]",
    ] {
        assert_eq!(port(address, None), None);
        assert_eq!(port(address, Some("own.invalid:8888")), Some(8888));
    }
    let url = "https://private.invalid".parse().unwrap();
    assert!(
        pool.proxy(&url, None, &["10.0.0.1".parse().unwrap()])
            .unwrap()
            .is_none()
    );
    assert!(
        pool.proxy(
            &url,
            None,
            &["10.0.0.1".parse().unwrap(), "192.0.2.1".parse().unwrap()]
        )
        .unwrap()
        .is_some()
    );
    for invalid in [
        "file:///tmp/a",
        "http://user@api.invalid",
        "https://api.invalid/#fragment",
    ] {
        assert!(matches!(
            pool.get(&invalid.parse().unwrap(), None),
            Err(FetchError::Denied)
        ));
    }
    assert!(matches!(
        pool.get(&url, Some("ftp://bad.invalid")),
        Err(FetchError::Invalid)
    ));
}

#[tokio::test]
async fn compare_legacy_transport_decisions() {
    let rows: Vec<serde_json::Value> = match std::env::var_os("MOEPIE_LIVE_REFERENCE") {
        Some(path) => {
            let data: Vec<serde_json::Value> =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            assert_eq!(data.len(), 146);
            data
        }
        None => vec![
            serde_json::json!({"url":"https://api.invalid/models","global":"global.invalid:8081","own":"","proxy":"http://global.invalid:8081","status":307}),
        ],
    };
    let server = Server::start().await;
    let target: Url = format!("{}/redirect", server.base).parse().unwrap();
    for row in rows {
        if let Some(rules) = row["cidr"].as_str() {
            let pool = Clients::with_proxies(
                "",
                Proxies {
                    http: "http://proxy.invalid:8901".into(),
                    no_proxy: rules.into(),
                    ..Default::default()
                },
            );
            let url = row["url"].as_str().unwrap().parse().unwrap();
            let proxy = pool.proxy(&url, None, &[]).unwrap();
            assert_eq!(
                proxy
                    .as_ref()
                    .map_or("", |p| p.as_str().trim_end_matches('/')),
                row["proxy"]
            );
            continue;
        }
        if row.get("first").is_some() {
            redirect::compare_chain(&row).await;
            continue;
        }
        if let Some(raw) = row["setting"].as_str() {
            use moepie_core::gateway_settings::{Error, GatewayFile, GatewaySettings};
            let dir = tempfile::tempdir().unwrap();
            let result = GatewayFile::create(
                dir.path(),
                GatewaySettings {
                    proxy: raw.into(),
                    ..Default::default()
                },
            );
            if row["accepted"] == true {
                assert_eq!(result.unwrap().snapshot().settings.proxy, raw);
            } else {
                assert!(matches!(result, Err(Error::Invalid)));
            }
            continue;
        }
        let value = |name: &str| row[name].as_str().unwrap();
        let pool = Clients::with_proxies(value("global"), Proxies::default());
        let url = value("url").parse().unwrap();
        let proxy = pool.proxy(&url, Some(value("own")), &[]).unwrap();
        let actual = proxy
            .as_ref()
            .map_or("", |p| p.as_str().trim_end_matches('/'));
        assert_eq!(actual, value("proxy"), "{row}");
        let result = pool
            .get(&target, Some(value("own")))
            .unwrap()
            .get(target.clone())
            .send()
            .await
            .unwrap();
        assert_eq!(row["status"], result.status().as_u16());
    }
    server.stop().await;
}
