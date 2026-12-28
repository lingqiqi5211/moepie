//! Real loopback transports. The synthetic SOCKS peer serves the requested
//! origin itself, so no name resolution or connection leaves the test.
use super::*;
use crate::tls::{Admitted, Files, Tls};
use reqwest::{Certificate, Client, Proxy};
use tokio::io::AsyncRead;

const CERT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/unit-rust/fixtures/tls/first.pem"
);
const KEY: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/unit-rust/fixtures/tls/first.key"
);

async fn relay() -> (TcpListener, Url, JoinHandle<()>) {
    let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = peer.local_addr().unwrap();
    assert!(!matches!(at.port(), 3425 | 3430));
    let (address, worker) = for_plugin(format!("socks5h://{at}").parse().unwrap()).unwrap();
    let proxy = Url::parse(&address).unwrap();
    assert!(!matches!(proxy.port(), None | Some(3425 | 3430)));
    (peer, proxy, worker)
}

async fn accept(listener: &TcpListener, port: u16) -> TcpStream {
    let (mut socket, remote) = listener.accept().await.unwrap();
    assert!(remote.ip().is_loopback());
    let mut greeting = [0; 3];
    socket.read_exact(&mut greeting).await.unwrap();
    assert_eq!(greeting, [5, 1, 0]);
    socket.write_all(&[5, 0]).await.unwrap();
    let mut request = [0; 18];
    socket.read_exact(&mut request).await.unwrap();
    assert_eq!(&request, b"\x05\x01\x00\x03\x0drelay.example");
    assert_eq!(socket.read_u16().await.unwrap(), port);
    socket
        .write_all(&[5, 0, 0, 1, 127, 0, 0, 1, 0, 0])
        .await
        .unwrap();
    socket
}

async fn head(socket: &mut (impl AsyncRead + Unpin), path: &str) {
    let mut raw = Vec::new();
    while !raw.ends_with(b"\r\n\r\n") {
        assert!(raw.len() < 8192);
        raw.push(socket.read_u8().await.unwrap());
    }
    let received = String::from_utf8(raw).unwrap().to_lowercase();
    assert!(received.starts_with(&format!("get {path} http/1.1\r\n")));
    assert!(received.contains("\r\nhost: relay.example\r\n"));
    assert!(!received.contains("proxy-authorization"));
}

async fn hold(client: &Client, listener: &TcpListener) -> (reqwest::Response, TcpStream) {
    let peer = async {
        let mut socket = accept(listener, 80).await;
        head(&mut socket, "/stream").await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\na")
            .await
            .unwrap();
        socket
    };
    let (response, socket) = tokio::join!(client.get("http://relay.example/stream").send(), peer);
    let mut response = response.unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(&response.chunk().await.unwrap().unwrap()[..], b"a");
    (response, socket)
}

async fn secure(client: &Client, listener: &TcpListener) {
    let files = Files::given(CERT, KEY).unwrap().unwrap();
    let tls = Arc::new(Tls::load(files).unwrap());
    let peer = async {
        let socket = accept(listener, 443).await;
        let Some(Admitted::Secure(mut socket)) = tls.admit(socket, false).await else {
            panic!("TLS handshake failed");
        };
        head(&mut socket, "/secure").await;
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nsecure")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
    };
    let (reply, ()) = tokio::join!(client.get("https://relay.example/secure").send(), peer);
    let reply = reply.unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.text().await.unwrap(), "secure");
}

#[tokio::test]
async fn a_shared_route_serves_tls_with_32_other_responses_still_open() {
    let (listener, address, worker) = relay().await;
    let client = Client::builder()
        .no_proxy()
        .proxy(Proxy::all(address).unwrap())
        .tls_built_in_root_certs(false)
        .add_root_certificate(Certificate::from_pem(&std::fs::read(CERT).unwrap()).unwrap())
        .build()
        .unwrap();
    let outcome = timeout(Duration::from_secs(20), async {
        // Check the fixture on an empty relay before exercising capacity.
        secure(&client, &listener).await;
        let mut open = Vec::new();
        for _ in 0..32 {
            open.push(hold(&client, &listener).await);
        }
        let admitted = timeout(Duration::from_secs(5), secure(&client, &listener)).await;
        for (response, mut socket) in open {
            socket.write_all(b"b").await.unwrap();
            assert_eq!(response.text().await.unwrap(), "b");
        }
        admitted
    })
    .await;
    worker.abort();
    let _ = worker.await;
    outcome
        .expect("relay setup or stream drain timed out")
        .expect("the 33rd connection waited for an unrelated response to finish");
}

#[tokio::test]
async fn a_full_shared_relay_refuses_new_sockets_without_interrupting_the_first() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    assert!(!matches!(at.port(), 3425 | 3430));
    let upstream = Url::parse(&format!("socks5h://{at}")).unwrap();
    let (address, worker) = ChildProxy::bridge(upstream, Admission::Refuse(1)).unwrap();
    assert!(!matches!(address.port(), None | Some(3425 | 3430)));
    let client = Client::builder()
        .no_proxy()
        .proxy(Proxy::all(address).unwrap())
        .build()
        .unwrap();
    let result = timeout(Duration::from_secs(5), async {
        let (first, mut peer) = hold(&client, &listener).await;
        let second = client.get("http://relay.example/busy").send().await;
        assert!(second.is_err(), "the relay accepted an excess socket");
        peer.write_all(b"b").await.unwrap();
        assert_eq!(first.text().await.unwrap(), "b");
    })
    .await;
    worker.abort();
    let _ = worker.await;
    result.expect("an excess socket remained queued behind an active stream");
}

#[tokio::test]
async fn absolute_http_targets_without_a_path_reach_the_origin_as_root() {
    let (listener, proxy, worker) = relay().await;
    let client = Client::builder().no_proxy().build().unwrap();
    let request = client
        .get("http://relay.example/")
        .basic_auth(proxy.username(), proxy.password())
        .build()
        .unwrap();
    let auth = request.headers()[reqwest::header::AUTHORIZATION]
        .to_str()
        .unwrap();
    let outcome = timeout(Duration::from_secs(5), async {
        for target in ["http://relay.example", "HTTP://relay.example", "HtTp://relay.example/"] {
            let mut sender = TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, proxy.port().unwrap())).await.unwrap();
            let req = format!("GET {target} HTTP/1.1\r\nHost: relay.example\r\nProxy-Authorization: {auth}\r\n\r\n");
            sender.write_all(req.as_bytes()).await.unwrap();
            let mut origin = accept(&listener, 80).await;
            head(&mut origin, "/").await;
            origin.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await.unwrap();
            let mut reply = Vec::new();
            sender.read_to_end(&mut reply).await.unwrap();
            assert!(reply.starts_with(b"HTTP/1.1 200 ") && reply.ends_with(b"\r\n\r\nok"));
        }
    }).await;
    worker.abort();
    let _ = worker.await;
    outcome.unwrap();
}
