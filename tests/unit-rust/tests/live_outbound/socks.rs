use moepie_server::outbound::{Clients, SendError};
use reqwest::{Method, Request};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

async fn field(socket: &mut TcpStream) -> Vec<u8> {
    let mut bytes = vec![0; usize::from(socket.read_u8().await.unwrap())];
    socket.read_exact(&mut bytes).await.unwrap();
    bytes
}

async fn proxy(listener: TcpListener, reject: bool) {
    let (mut s, peer) = listener.accept().await.unwrap();
    assert!(peer.ip().is_loopback());
    assert_eq!(s.read_u8().await.unwrap(), 5);
    assert!(field(&mut s).await.contains(&2));
    s.write_all(&[5, 2]).await.unwrap();
    assert_eq!(s.read_u8().await.unwrap(), 1);
    assert_eq!(field(&mut s).await, b"example");
    assert_eq!(field(&mut s).await, b"fake-pass");
    s.write_all(&[1, 0]).await.unwrap();
    let mut connect = [0; 4];
    s.read_exact(&mut connect).await.unwrap();
    // ATYP 3 is a domain. No resolver on the client can resolve this name.
    assert_eq!(connect, [5, 1, 0, 3]);
    assert_eq!(field(&mut s).await, b"vendor.invalid");
    assert_eq!(s.read_u16().await.unwrap(), 8080);
    s.write_all(&[5, if reject { 5 } else { 0 }, 0, 1, 127, 0, 0, 1, 0, 0])
        .await
        .unwrap();
    if reject {
        return;
    }
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        assert!(request.len() < 4096);
        request.push(s.read_u8().await.unwrap());
    }
    let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
    assert!(request.starts_with("get /models http/1.1"));
    assert!(!request.contains("proxy-authorization"));
    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
        .await
        .unwrap();
}

#[tokio::test]
async fn both_schemes_resolve_at_the_proxy_and_sanitize_refusals() {
    for scheme in ["socks5", "socks5h"] {
        for reject in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            assert!(!matches!(addr.port(), 3425 | 3430));
            let url = format!("{scheme}://example:fake-pass@{addr}");
            let server = tokio::spawn(proxy(listener, reject));
            let pool = Clients::new(&url);
            let request = Request::new(
                Method::GET,
                "http://vendor.invalid:8080/models".parse().unwrap(),
            );
            let result = pool.send(request, None).await;
            if reject {
                let error = result.unwrap_err();
                assert_eq!(error, SendError::Network);
                assert!(!format!("{error} {error:?}").contains("fake-pass"));
            } else {
                assert_eq!(result.unwrap().text().await.unwrap(), "ok");
            }
            server.await.unwrap();
        }
    }
}
