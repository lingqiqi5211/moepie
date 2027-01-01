use super::*;
use std::{cell::Cell, net::SocketAddr};
use tokio::time::advance;

#[path = "../../src/private/stalled.rs"]
mod stalled;

#[tokio::test]
async fn fixed_catalog_endpoints_reject_even_same_origin_moves() {
    use moepie_core::{
        catalog::{Fetcher, Metadata},
        clock::Timestamp,
        providers::ProviderSettings,
    };
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let mut provider = ProviderSettings::new("configured");
    provider.endpoints.chat = Some(format!("http://{address}/v1"));
    let app = axum::Router::new()
        .route(
            "/v1/models",
            axum::routing::get(|| async { axum::response::Redirect::temporary("/other") }),
        )
        .route(
            "/other",
            axum::routing::get(|| async { r#"{"data":[{"id":"other"}]}"# }),
        );
    let server = tokio::spawn(async move { axum::serve(socket, app).await });
    let result = Fetcher::new(&Clients::fixed_endpoints())
        .fetch(&provider, &Metadata::default(), None, Timestamp::UNIX_EPOCH)
        .await;
    server.abort();
    let _ = server.await;
    assert_eq!(result.err(), Some(FetchError::Status(307)));
}

#[test]
fn plugin_global_policy_uses_only_the_highest_source() {
    let env = Proxies {
        https: "https://env.invalid:443".into(),
        no_proxy: "local.invalid, *.test.invalid".into(),
        system: "http://system.invalid:81".into(),
        bypass: vec!["<local>".into()],
        ..Default::default()
    };
    let source = Clients::with_proxies("", env);
    let policy = source.plugin_proxy_policy();
    assert_eq!(policy.http, "");
    assert_eq!(policy.https, "https://env.invalid:443");
    assert_eq!(policy.bypass, ["local.invalid", "*.test.invalid"]);
    assert!(!policy.system);

    let source = Clients::with_proxies("direct", source.proxies);
    let policy = source.plugin_proxy_policy();
    assert_eq!((&*policy.http, &*policy.https), ("direct", "direct"));
    assert!(policy.bypass.is_empty());

    let source = Clients::with_proxies(
        "",
        Proxies {
            system: "http://system.invalid:81".into(),
            bypass: vec!["<local>".into()],
            ..Default::default()
        },
    );
    let policy = source.plugin_proxy_policy();
    assert_eq!(policy.http, "http://system.invalid:81");
    assert_eq!(policy.https, policy.http);
    assert_eq!(policy.bypass, ["<local>"]);
    assert!(policy.system);
}

#[tokio::test(start_paused = true)]
async fn connection_timeouts_follow_the_selected_route() {
    use stalled::Stage;
    let clients = Clients::default();
    for stage in stalled::STAGES {
        let expected = match stage {
            Stage::Headers | Stage::FirstToken => SendError::Timeout,
            Stage::Tunnel => SendError::Proxy,
            Stage::Handshake => SendError::Connect,
        };
        let error = stalled::stalled(stage, async |req, proxy, deadline| {
            clients.send_until(req, proxy.as_deref(), deadline).await
        })
        .await;
        assert_eq!(error, expected);
    }
}

#[tokio::test(start_paused = true)]
async fn connection_timeouts_before_tcp_respect_the_first_token_deadline() {
    struct Pending;
    impl reqwest::dns::Resolve for Pending {
        fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
            assert_eq!(name.as_str(), "dial.invalid");
            Box::pin(std::future::pending())
        }
    }
    let clients = Clients::default();
    let url: Url = "https://dial.invalid/".parse().unwrap();
    for (limit, elapsed, expected) in [(2, 2, SendError::Timeout), (20, 10, SendError::Connect)] {
        clients
            .cached_with(clients.route(&url, None).unwrap(), |route| {
                DirectClient::build(route.builder()?.dns_resolver(Arc::new(Pending)))
            })
            .unwrap();
        let request = Request::new(Method::GET, url.clone());
        let start = Instant::now();
        let error = clients
            .send_until(request, None, start + Duration::from_secs(limit))
            .await
            .unwrap_err();
        assert_eq!(start.elapsed().as_secs(), elapsed);
        assert_eq!(error, expected);
    }
}

#[tokio::test(start_paused = true)]
async fn lan_ttl_capacity_and_deadline() {
    let clients = Clients::new("http://proxy.invalid:8080");
    let calls = Cell::new(0usize);
    let lookup = || async {
        calls.set(calls.get() + 1);
        Ok(["127.0.0.1:0".parse::<SocketAddr>().unwrap()].into_iter())
    };
    assert!(clients.on_lan("test", lookup()).await);
    advance(Duration::from_millis(59999)).await;
    assert!(clients.on_lan("test", lookup()).await);
    assert_eq!(calls.get(), 1);
    advance(Duration::from_millis(1)).await;
    assert!(clients.on_lan("test", lookup()).await);
    assert_eq!(calls.get(), 2);
    for i in 0..255 {
        assert!(clients.on_lan(&i.to_string(), lookup()).await);
    }
    assert_eq!(clients.local.lock().unwrap().len(), 256);
    assert!(clients.on_lan("overflow", lookup()).await);
    assert_eq!(clients.local.lock().unwrap().len(), 1);
    assert!(clients.on_lan("test", lookup()).await);
    assert_eq!(calls.get(), 259);
    let before = Instant::now();
    let pending = std::future::pending::<std::io::Result<std::vec::IntoIter<SocketAddr>>>();
    assert!(!clients.on_lan("hung", pending).await);
    assert_eq!(before.elapsed(), Duration::from_millis(400));
}

#[tokio::test]
async fn dns_lan_bypass_precedes_inherited_proxy_validation() {
    let url = "https://nas.corp/".parse().unwrap();
    let bad = "ftp://bad.invalid";
    for proxies in [
        Proxies {
            https: bad.into(),
            ..Default::default()
        },
        Proxies {
            system: bad.into(),
            ..Default::default()
        },
    ] {
        let clients = Clients::with_proxies("", proxies);
        let route = clients
            .resolve_with(&url, None, async {
                Ok(["10.0.0.1:0".parse().unwrap()].into_iter())
            })
            .await
            .unwrap();
        assert!(route.proxy.is_none());
    }
    for (global, choice, answers, polls, bypass) in [
        (bad, None, vec!["192.168.0.2:0", "[fd00::1]:0"], 1, true),
        (bad, None, vec!["192.168.0.2:0", "203.0.113.1:0"], 1, false),
        (bad, None, vec![], 1, false),
        ("http://[", None, vec!["10.0.0.1:0"], 0, false),
        ("http://a\nb", None, vec!["10.0.0.1:0"], 0, false),
        ("socks5h:///no-host", None, vec!["10.0.0.1:0"], 0, false),
        ("", Some(bad), vec!["10.0.0.1:0"], 0, false),
    ] {
        let clients = Clients::with_proxies(global, Proxies::default());
        let calls = Cell::new(0);
        let route = clients
            .resolve_with(&url, choice, async {
                calls.set(calls.get() + 1);
                Ok(answers.into_iter().map(|a| a.parse().unwrap()))
            })
            .await;
        if bypass {
            assert!(route.is_ok_and(|r| r.proxy.is_none()));
        } else {
            assert!(matches!(route, Err(FetchError::Invalid)));
        }
        assert_eq!(calls.get(), polls);
    }
}

#[tokio::test]
async fn inherited_socks_does_not_poll_the_resolver() {
    let calls = Cell::new(0usize);
    let url = "https://test.invalid/".parse().unwrap();
    for scheme in ["socks5", "socks5h", "http"] {
        let clients = Clients::with_proxies(
            "",
            Proxies {
                https: format!("{scheme}://proxy.invalid:1080"),
                ..Default::default()
            },
        );
        let route = clients
            .resolve_with(&url, None, async {
                calls.set(calls.get() + 1);
                Ok(["127.0.0.1:0".parse().unwrap()].into_iter())
            })
            .await
            .unwrap();
        if scheme == "http" {
            assert_eq!(calls.get(), 1);
            assert!(route.proxy.is_none());
        } else {
            assert_eq!(calls.get(), 0);
            assert_eq!(route.proxy.unwrap().scheme(), "socks5h");
        }
    }
}

#[tokio::test]
async fn upgrades_keep_the_resolved_proxy_and_separate_http_version() {
    let clients = Clients::default();
    let url: Url = "https://relay.invalid:8443/responses".parse().unwrap();
    let proxy = Some("http://proxy.invalid:8080");
    clients.for_request(&url, proxy).await.unwrap();
    clients.for_upgrade(&url, proxy).await.unwrap();
    clients.for_upgrade(&url, proxy).await.unwrap();
    let pool = clients.pool.lock().unwrap();
    assert_eq!(pool.len(), 2);
    assert!(pool[0].0.health == Health::Normal);
    assert!(pool[1].0.health == Health::Http1);
    assert_eq!(pool[1].0.proxy, pool[0].0.proxy);
    assert_eq!(pool[1].0.proxy.as_ref().unwrap().port(), Some(8080));
}

#[test]
fn recent_hit_skips_build_and_a_concurrent_winner_keeps_its_handle() {
    let clients = Clients::new("direct");
    let url: Url = "https://test.invalid/".parse().unwrap();
    let route = || clients.route(&url, None).unwrap();
    let mut winner = None;
    let handle = clients
        .cached_with(route(), |key| {
            winner = Some(clients.cached(route())?);
            DirectClient::build(key.builder()?)
        })
        .unwrap();
    assert!(Arc::ptr_eq(&handle, &winner.unwrap()));
    let hit = clients
        .cached_with(route(), |_| panic!("rebuilt a hot client"))
        .unwrap();
    assert!(Arc::ptr_eq(&hit, &handle));
    assert_eq!(clients.pool.lock().unwrap().len(), 1);
}

#[test]
fn unchecked_route_never_disables_https_proxy_verification() {
    let mut p = moepie_core::providers::ProviderSettings::new("relay");
    p.endpoints.chat = Some("https://relay.test".into());
    p.transport = serde_json::from_str(r#"{"insecureTLS":true}"#).unwrap();
    let target = Url::parse("https://relay.test/v1").unwrap();
    let clients = Clients::default();
    for raw in [
        "https://proxy.test",
        "http://proxy.test",
        "socks5://proxy.test:1080",
        "direct",
    ] {
        let route = clients.route(&target, Some(raw)).unwrap();
        assert!(route.builder().is_ok());
        let unchecked = route.with_tls(&target, p.tls_policy());
        assert!(unchecked.unchecked);
        assert_eq!(
            matches!(unchecked.builder(), Err(FetchError::Denied)),
            raw.starts_with("https:")
        );
    }
}

#[test]
fn health_policy_covers_coding_contexts_and_exact_upload_boundary() {
    let pool = Clients::new("direct");
    for (length, upload) in [(65536, false), (512 * 1024 - 1, false), (512 * 1024, true)] {
        let mut req = Request::new(Method::POST, "https://test.invalid/".parse().unwrap());
        *req.body_mut() = Some(vec![0u8; length].into());
        let route = pool.route(req.url(), None).unwrap().for_body(&req);
        assert_eq!(route.health == Health::Upload, upload);
    }
}

#[tokio::test(start_paused = true)]
async fn only_the_failed_handle_is_retired_before_headers() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    let url: Url = format!("http://{addr}/").parse().unwrap();
    let clients = Arc::new(Clients::new("direct"));
    // Keep Tokio from jumping to the deadline before loopback I/O completes.
    let real = std::time::Instant::now();
    let active = async {
        while real.elapsed() < Duration::from_secs(5) {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        () = active => panic!("loopback request failed to progress"),
        () = check_retirement(&clients, &listener, &url) => (),
    }
    let polled = Cell::new(false);
    let late = before_headers(Some(Instant::now()), async { polled.set(true) }).await;
    assert_eq!(late, Err(SendError::Timeout));
    assert!(!polled.get());
    let request = Request::new(Method::GET, url);
    assert_eq!(
        clients
            .send_until(request, None, Instant::now())
            .await
            .unwrap_err(),
        SendError::Timeout
    );
}

async fn check_retirement(clients: &Arc<Clients>, listener: &tokio::net::TcpListener, url: &Url) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let origin = || clients.cached(clients.route(url, None).unwrap()).unwrap();
    for mode in ["timeout", "network", "replaced"] {
        let original = origin();
        let request = Request::new(Method::GET, url.clone());
        let (response, mut streaming) = tokio::join!(clients.send(request, None), async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0; 1024];
            let n = socket.read(&mut buf).await.unwrap();
            assert!(buf[..n].starts_with(b"GET "));
            socket
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\nstart",
                )
                .await
                .unwrap();
            socket
        });
        let mut in_flight = response.unwrap();
        assert_eq!(in_flight.chunk().await.unwrap().unwrap().as_ref(), b"start");
        assert!(Arc::ptr_eq(&original, &origin()));
        let owner = clients.clone();
        let req = Request::new(Method::GET, url.clone());
        let until = Instant::now() + Duration::from_secs(5);
        let mut op = tokio::spawn(async move {
            if mode == "network" {
                owner.send(req, None).await
            } else {
                owner.send_until(req, None, until).await
            }
        });
        let (stream, _) = tokio::select! {
            result = listener.accept() => result.unwrap(),
            result = &mut op => panic!("request ended before accept: {result:?}"),
        };
        let mut byte = [0];
        assert_eq!(stream.peek(&mut byte).await.unwrap(), 1);
        assert_eq!(byte, *b"G");
        if mode == "replaced" {
            clients.retire(url, None).unwrap();
        }
        let current = origin();
        if mode == "network" {
            drop(stream);
        } else {
            advance(Duration::from_secs(5)).await;
        }
        let failure = op.await.unwrap().unwrap_err();
        assert_eq!(
            failure,
            if mode == "network" {
                SendError::Network
            } else {
                SendError::Timeout
            }
        );
        assert!(!Arc::ptr_eq(&original, &origin()));
        assert_eq!(Arc::ptr_eq(&current, &origin()), mode == "replaced");
        drop((original, current));
        streaming.write_all(b"-done").await.unwrap();
        assert_eq!(in_flight.bytes().await.unwrap().as_ref(), b"-done");
    }
}
