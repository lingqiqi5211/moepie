use super::*;
use moepie_core::access::oidc;

#[test]
fn oidc_policy_75_environment_and_bypass() {
    use moepie_gateway::live::Network;
    use moepie_server::outbound::{Clients, Proxies};
    let clients = |setting| {
        Clients::with_proxies(
            setting,
            Proxies {
                https: "socks5://proxy.invalid:1080".into(),
                no_proxy: "excluded.invalid".into(),
                ..Default::default()
            },
        )
    };
    let route = |setting, url: &str| {
        clients(setting)
            .oidc_proxy(&url.parse().unwrap())
            .ok()
            .unwrap()
    };
    assert_eq!(route("", "https://gitlab").unwrap().scheme(), "socks5h");
    assert_eq!(
        route("configured:80", "https://gitlab").unwrap().host_str(),
        Some("configured")
    );
    assert!(route("direct", "https://gitlab").is_none());
    for url in [
        "https://localhost.",
        "https://sub.localhost.",
        "https://excluded.invalid",
        "https://gitlab.local",
        "https://[::1]",
        "https://10.0.0.1",
    ] {
        assert!(route("", url).is_none());
    }
}

#[tokio::test]
async fn oidc_policy_75_configured_proxy_resolves_target() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let proxy = socket().await;
    let h = home(GatewaySettings {
        proxy: format!("http://{}", address(&proxy)),
        ..Default::default()
    });
    let s = TestServer::start(&h, environment()).await;
    let store = s.control.keys();
    let parent = store.add("owner", NewKey::Generated).unwrap();
    store
        .edit(
            &parent.key.id,
            &store.list().unwrap().revision,
            Edit::Issues(true),
            SystemClock.now(),
        )
        .unwrap();
    oidc::add(
        h.home(),
        oidc::Rule {
            issuer: "https://buildhost".into(),
            key: parent.key.id.clone(),
            claims: [("sub".into(), "project".into())].into(),
            ..Default::default()
        },
    )
    .unwrap();
    // Synthetic unsigned test data. Discovery must precede signature rejection.
    let token = concat!(
        "eyJhbGciOiJSUzI1NiIsImtpZCI6ImZha2UifQ.",
        "eyJpc3MiOiJodHRwczovL2J1aWxkaG9zdCIsImF1ZCI6ImNpIn0.AA"
    );
    let req = s
        .request(Method::POST, "/v1/magpie/keys/oidc")
        .bearer_auth(token);
    let tunnel = async {
        let (mut peer, _) = proxy.accept().await.unwrap();
        let mut bytes = vec![];
        while !bytes.ends_with(b"\r\n\r\n") {
            assert!(bytes.len() < 4096);
            bytes.push(peer.read_u8().await.unwrap());
        }
        let headers = String::from_utf8(bytes).unwrap();
        assert!(headers.starts_with("CONNECT buildhost:443 HTTP/1.1\r\n"));
        assert!(!headers.contains(token));
        peer.write_all(b"HTTP/1.1 502 Test\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    };
    let outcome = timeout(Duration::from_secs(5), async {
        tokio::join!(expect(req, 401), tunnel);
    })
    .await;
    s.end().await;
    outcome.expect("issuer did not use the configured proxy");
}

#[tokio::test]
async fn exchange_fails_closed_before_upload() {
    let h = shared();
    let s = TestServer::start(&h, environment()).await;
    let store = s.control.keys();
    let parent = store.add("owner", NewKey::Generated).unwrap();
    let request = || {
        s.request(Method::POST, "/v1/magpie/keys/oidc")
            .header(PAGE, "1")
            .bearer_auth("fixture.oidc.token")
            .header("content-encoding", "bogus")
    };
    let invalid = reply(request(), 401).await;
    assert_eq!(invalid["error"]["message"], "OIDC authentication failed");
    assert!(!oidc::path(h.home()).exists());
    store
        .edit(
            &parent.key.id,
            &store.list().unwrap().revision,
            Edit::Issues(true),
            SystemClock.now(),
        )
        .unwrap();
    let rule = oidc::add(
        h.home(),
        oidc::Rule {
            issuer: "https://ci.invalid".into(),
            key: parent.key.id.clone(),
            claims: [("sub".into(), "project".into())].into(),
            ..Default::default()
        },
    )
    .unwrap();
    let v = reply(request(), 401).await;
    assert_eq!(v, invalid);
    assert!(!v.to_string().contains(&rule.id));
    let key_file = h.home().join("v2").join(access::FILE_NAME);
    std::fs::write(&key_file, b"broken").unwrap();
    let unavailable = reply(request(), 503).await;
    assert_eq!(
        unavailable["error"]["message"],
        "gateway storage unavailable"
    );
    assert_eq!(std::fs::read(key_file).unwrap(), b"broken");
    s.end().await;
}
