use super::accounts::executable;
use moepie_core::{
    accounts::claude,
    logins::{
        Error,
        proxy::{Choice, Route},
    },
};
use moepie_server::{
    outbound::{Clients, Proxies},
    signin::child_proxy::ChildProxy,
};
use moepie_unit_tests::TestSandbox;
use reqwest::Url;
use std::{
    net::{Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

async fn proxy_address(home: &TestSandbox, proxy: &ChildProxy) -> (SocketAddr, String) {
    // Capture the child's environment in memory. Never print the handoff.
    let bin = executable(
        home.home(),
        "check-proxy",
        r#"
[ "$HTTP_PROXY" = "$HTTPS_PROXY" ] && [ "$https_proxy" = "$HTTP_PROXY" ] || exit 2
[ -z "${ALL_PROXY:-}${all_proxy:-}" ] && [ "$NO_PROXY" = localhost,127.0.0.1,::1 ] || exit 3
printf '%s' "$HTTPS_PROXY""#,
    );
    let out = proxy
        .apply(home.command(bin))
        .output(Duration::from_secs(5))
        .await
        .unwrap();
    assert!(out.status.success());
    let url = Url::parse(std::str::from_utf8(&out.stdout).unwrap()).unwrap();
    assert!(
        url.scheme() == "http" && url.host_str() == Some("127.0.0.1") && url.username() == "child"
    );
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, url.port().unwrap()));
    let header = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get("http://example.invalid/")
        .basic_auth(url.username(), url.password())
        .build()
        .unwrap()
        .headers()["Authorization"]
        .to_str()
        .unwrap()
        .to_owned();
    (addr, header)
}

async fn connect(addr: SocketAddr, auth: &str, target: &str) -> (TcpStream, bool) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!("CONNECT {target} HTTP/1.1\r\nProxy-Authorization: {auth}\r\n\r\n");
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    while !response.ends_with(b"\r\n\r\n") && response.len() < 1024 {
        response.push(stream.read_u8().await.unwrap());
    }
    let ok = response.starts_with(b"HTTP/1.1 200 ");
    assert!(ok || response.starts_with(b"HTTP/1.1 502 "));
    (stream, ok)
}

async fn socks(listener: &TcpListener) {
    let (mut peer, remote) = listener.accept().await.unwrap();
    assert!(remote.ip().is_loopback());
    let mut intro = [0; 4];
    peer.read_exact(&mut intro).await.unwrap();
    assert_eq!(intro, [5, 2, 0, 2]);
    peer.write_all(&[5, 2]).await.unwrap();
    let mut auth = [0; 9];
    peer.read_exact(&mut auth).await.unwrap();
    assert!(&auth == b"\x01\x03abc\x03a:b");
    peer.write_all(&[1, 0]).await.unwrap();
    let mut head = [0; 5];
    peer.read_exact(&mut head).await.unwrap();
    assert_eq!(head, [5, 1, 0, 3, 15]);
    let mut name = [0; 15];
    peer.read_exact(&mut name).await.unwrap();
    assert_eq!(&name, b"example.invalid");
    assert_eq!(peer.read_u16().await.unwrap(), 443);
    peer.write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 1])
        .await
        .unwrap();
    assert_eq!(peer.read_u8().await.unwrap(), 42);
    peer.write_u8(43).await.unwrap();
}

#[tokio::test]
async fn bridge_requires_child_token_rejects_loopback_and_dies_with_child() {
    let home = TestSandbox::new();
    let fake = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let address = format!("socks5://abc:a%3Ab@{}", fake.local_addr().unwrap());
    let clients = Clients::with_proxies("direct", Proxies::default());
    let route = Route::choose(&claude::provider(), None, Some(Choice::Custom(address))).unwrap();
    let target = Url::parse("https://example.invalid/").unwrap();
    assert!(matches!(
        ChildProxy::resolve(&clients, &target, &route, false).await,
        Err(Error::Proxy)
    ));
    let proxy = ChildProxy::resolve(&clients, &target, &route, true)
        .await
        .unwrap();
    let (addr, auth) = proxy_address(&home, &proxy).await;
    timeout(Duration::from_secs(5), async {
        assert!(!connect(addr, "Basic bad", "example.invalid:443").await.1);
        assert!(!connect(addr, &auth, "127.0.0.1:1234").await.1);
        assert!(futures_util::poll!(Box::pin(fake.accept())).is_pending());
        tokio::join!(socks(&fake), async {
            let (mut tunnel, ok) = connect(addr, &auth, "example.invalid:443").await;
            assert!(ok);
            tunnel.write_u8(42).await.unwrap();
            assert_eq!(tunnel.read_u8().await.unwrap(), 43);
        });
        proxy.close().await;
        assert!(TcpStream::connect(addr).await.is_err());
        assert!(futures_util::poll!(Box::pin(fake.accept())).is_pending());
    })
    .await
    .unwrap();
}
