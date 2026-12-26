//! Both HTTP paths use reqwest. Stall a real connection at a known boundary
//! before advancing Tokio time, so we can distinguish overlapping timeouts.
use std::time::Duration;
use tokio::{io::AsyncReadExt, net::TcpListener, time::Instant};

#[derive(Clone, Copy)]
pub enum Stage {
    Handshake,
    Tunnel,
    Headers,
    FirstToken,
}

pub const STAGES: [Stage; 4] = [
    Stage::Headers,
    Stage::FirstToken,
    Stage::Tunnel,
    Stage::Handshake,
];

pub async fn stalled<E: std::fmt::Debug>(
    stage: Stage,
    send: impl AsyncFnOnce(reqwest::Request, Option<String>, Instant) -> Result<reqwest::Response, E>,
) -> E {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    let (url, proxy, first, limit) = match stage {
        Stage::Tunnel => (
            "https://upstream.invalid/".into(),
            Some(format!("http://{addr}")),
            b'C',
            30,
        ),
        Stage::Headers => (format!("http://{addr}/"), None, b'G', 15),
        Stage::Handshake => (format!("https://{addr}/"), None, 0x16, 30),
        Stage::FirstToken => (format!("https://{addr}/"), None, 0x16, 2),
    };
    let request = reqwest::Request::new(reqwest::Method::GET, url.parse().unwrap());
    let start = Instant::now();
    let op = send(request, proxy, start + Duration::from_secs(limit));
    tokio::pin!(op);
    // Prevent automatic clock jumps until CONNECT, GET or a TLS ClientHello.
    let real = std::time::Instant::now();
    let active = async {
        while real.elapsed() < Duration::from_secs(5) {
            tokio::task::yield_now().await;
        }
    };
    let wait = async {
        let (mut peer, _) = listener.accept().await.unwrap();
        assert_eq!(peer.read_u8().await.unwrap(), first);
        peer
    };
    let _peer = tokio::select! {
        peer = wait => peer,
        reply = &mut op => panic!("no bytes sent: {reply:?}"),
        () = active => panic!("loopback stalled"),
    };
    let failure = op.await.unwrap_err();
    let seconds = match stage {
        Stage::Handshake | Stage::Tunnel => 10,
        Stage::Headers | Stage::FirstToken => limit,
    };
    assert_eq!(start.elapsed().as_secs(), seconds);
    failure
}
