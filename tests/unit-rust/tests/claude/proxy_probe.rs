use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::timeout,
};

const REQUEST: &[u8] = b"GET http://proxy.invalid/sample HTTP/1.1\r\nHost: proxy.invalid\r\n\r\n";
const RESPONSE: &[u8] = b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";
const LIMIT: Duration = Duration::from_secs(10);

pub fn command() -> String {
    let test = std::env::current_exe().unwrap();
    let test = test.to_str().unwrap().replace('\'', "'\\''");
    format!("D1_CLAUDE_PROXY_PROBE=1 '{test}' --exact proxy_probe::request >/dev/null")
}

#[test]
fn request() {
    if std::env::var_os("D1_CLAUDE_PROXY_PROBE").is_none() {
        return;
    }
    let proxy = std::env::var("HTTPS_PROXY").unwrap();
    let addr: SocketAddr = proxy
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix('/')
        .unwrap()
        .parse()
        .unwrap();
    assert!(addr.ip().is_loopback());
    let mut stream = TcpStream::connect_timeout(&addr, LIMIT).unwrap();
    stream.set_read_timeout(Some(LIMIT)).unwrap();
    stream.set_write_timeout(Some(LIMIT)).unwrap();
    stream.write_all(REQUEST).unwrap();
    let mut response = [0; RESPONSE.len()];
    stream.read_exact(&mut response).unwrap();
    assert_eq!(response, RESPONSE);
}

pub async fn respond(listener: &TcpListener) {
    timeout(LIMIT, async {
        let (mut child, _) = listener.accept().await.unwrap();
        let mut request = [0; REQUEST.len()];
        child.read_exact(&mut request).await.unwrap();
        assert_eq!(request, REQUEST);
        child.write_all(RESPONSE).await.unwrap();
    })
    .await
    .unwrap();
}
