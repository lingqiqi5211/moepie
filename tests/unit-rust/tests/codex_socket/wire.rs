use axum::http::{HeaderMap, Method};
use futures_util::{SinkExt, StreamExt};
use moepie_gateway::codex::{Failure, Reply, Sent, Transport, Turn};
use moepie_server::outbound::Clients;
use reqwest::{Request, Url};

use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{advance, timeout},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::derive_accept_key,
        protocol::{CloseFrame, Role, frame::coding::CloseCode},
    },
};

#[path = "wire/edges.rs"]
mod edges;
#[path = "wire/lifecycle.rs"]
mod lifecycle;
#[path = "wire/review.rs"]
mod review;
#[path = "wire/tls.rs"]
mod tls;
const DONE: &str = r#"{"type":"response.completed","response":{"id":"r1"}}"#;
const ITEM: &str = r#"{"type":"response.output_item.done","item":{"text":"reply"}}"#;
const DELTA: &str = r#"{"type":"response.output_text.delta","delta":"你好"}"#;
const FIRST: &str = r#"{"stream":true,"input":[{"q":"x"}]}"#;
const SECOND: &str = r#"{"stream":true,"input":[{"q":"x"},{"text":"reply"},{"q":"y"}]}"#;
struct Site {
    listener: TcpListener,
    url: Url,
    transport: Transport,
    clients: Arc<Clients>,
}
struct Peer(WebSocketStream<TcpStream>);
impl Peer {
    async fn recv(&mut self) -> String {
        self.0
            .next()
            .await
            .unwrap()
            .unwrap()
            .into_text()
            .unwrap()
            .to_string()
    }
    async fn send(&mut self, s: &str) {
        self.0.send(Message::text(s.to_owned())).await.unwrap();
    }
    async fn close(&mut self, code: CloseCode) {
        self.0
            .close(Some(CloseFrame {
                code,
                reason: "private-peer-detail".into(),
            }))
            .await
            .unwrap();
    }
    async fn gone(&mut self) {
        assert!(matches!(
            self.0.next().await,
            None | Some(Err(_) | Ok(Message::Close(_)))
        ));
    }
}
impl Site {
    async fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        assert!(!matches!(
            listener.local_addr().unwrap().port(),
            3425 | 3430
        ));
        let url = format!(
            "http://{}/backend-api/codex/responses",
            listener.local_addr().unwrap()
        )
        .parse()
        .unwrap();
        let clients = Arc::new(Clients::default());
        Self {
            listener,
            url,
            transport: Transport::new(clients.clone()),
            clients,
        }
    }
    fn turn(&self, body: &str) -> Turn<'_> {
        let mut request = Request::new(Method::POST, self.url.clone());
        *request.body_mut() = Some(body.to_owned().into());
        let h = request.headers_mut();
        h.insert("authorization", "Bearer fake-credential".parse().unwrap());
        h.insert("chatgpt-account-id", "fake-seat".parse().unwrap());
        h.insert("session-id", "s".parse().unwrap());
        Turn {
            request,
            endpoint: &self.url,
            proxy: None,
            account: "account",
            gateway_key: "caller",
            translated: false,
            plain_zstd: None,
        }
    }
    async fn send(&self, t: Turn<'_>) -> Reply {
        self.transport
            .send(t, |r| async move {
                self.clients
                    .send(r, None)
                    .await
                    .map_err(|_| Failure::Network)
            })
            .await
            .unwrap()
    }
    async fn accept(&self) -> (TcpStream, String, HeaderMap) {
        let (mut sock, _) = self.listener.accept().await.unwrap();
        sock.set_nodelay(true).unwrap();
        let mut b = Vec::new();
        while !b.ends_with(b"\r\n\r\n") {
            assert!(b.len() < 16384);
            b.push(sock.read_u8().await.unwrap());
        }
        let text = String::from_utf8(b).unwrap();
        let mut lines = text.lines();
        let line = lines.next().unwrap().to_owned();
        let mut h = HeaderMap::new();
        for l in lines.filter(|l| !l.is_empty()) {
            let (key, value) = l.split_once(':').unwrap();
            h.append(
                axum::http::HeaderName::try_from(key).unwrap(),
                value.trim().parse().unwrap(),
            );
        }
        (sock, line, h)
    }
    async fn upgrade(&self) -> (Peer, HeaderMap) {
        self.upgrade_at("/backend-api/codex/responses").await
    }
    async fn upgrade_at(&self, target: &str) -> (Peer, HeaderMap) {
        let (mut sock, line, h) = self.accept().await;
        assert_eq!(line, format!("GET {target} HTTP/1.1"));
        assert_eq!(h["sec-websocket-version"], "13");
        assert_eq!(h["upgrade"], "websocket");
        let key = derive_accept_key(h["sec-websocket-key"].as_bytes());
        sock.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {key}\r\nX-Source: handshake\r\n\r\n").as_bytes()).await.unwrap();
        (
            Peer(WebSocketStream::from_raw_socket(sock, Role::Server, None).await),
            h,
        )
    }
    async fn post(&self, expected: &str) {
        let (mut sock, line, h) = self.accept().await;
        assert_eq!(line, "POST /backend-api/codex/responses HTTP/1.1");
        assert_eq!(h["authorization"], "Bearer fake-credential");
        assert!(!h.contains_key("upgrade"));
        assert_eq!(h["content-length"], expected.len().to_string());
        let mut b = vec![0; expected.len()];
        sock.read_exact(&mut b).await.unwrap();
        assert_eq!(b, expected.as_bytes());
        sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\npost")
            .await
            .unwrap();
    }
    async fn both<T, U>(
        &self,
        client: impl Future<Output = T>,
        peer: impl Future<Output = U>,
    ) -> (T, U) {
        timeout(Duration::from_secs(5), async { tokio::join!(client, peer) })
            .await
            .expect("loopback deadline")
    }
}

#[tokio::test]
async fn wire_turn() {
    let site = Site::new().await;
    let mut turn = site.turn("compressed");
    turn.plain_zstd = Some(FIRST.as_bytes());
    let h = turn.request.headers_mut();
    h.insert("content-encoding", "zstd".parse().unwrap());
    h.insert("x-codex-turn-state", "state".parse().unwrap());
    for k in [
        "content-type",
        "openai-beta",
        "sec-websocket-extensions",
        "idempotency-key",
        "x-idempotency-key",
        "accept",
        "accept-encoding",
        "host",
        "proxy-authorization",
    ] {
        h.insert(k, "drop-me".parse().unwrap());
    }
    let quota = r#"{"type":"codex.rate_limits","plan_type":"pro","rate_limits":{"primary":{"used_percent":99,"window_minutes":300}},"credits":{"balance":"1.25","has_credits":true,"unlimited":false}}"#;
    let meta = r#"{"type":"codex.response.metadata","headers":{"x-models-etag":"tag","x-source":"override","content-length":"9","bad\n":"x"}}"#;
    let client = async {
        let r = site.send(turn).await;
        let h = r.response.headers();
        assert_eq!(h["x-source"], "handshake");
        assert_eq!(h["x-models-etag"], "tag");
        assert_eq!(h["content-type"], "text/event-stream");
        for k in [
            "connection",
            "upgrade",
            "sec-websocket-accept",
            "content-length",
        ] {
            assert!(!h.contains_key(k));
        }
        for (k, v) in [
            ("plan-type", "pro"),
            ("primary-used-percent", "99"),
            ("credits-balance", "1.25"),
            ("credits-has-credits", "True"),
            ("credits-unlimited", "False"),
        ] {
            assert_eq!(h[format!("x-codex-{k}")], v);
        }
        assert_eq!(
            r.response.text().await.unwrap(),
            format!(
                "event: codex.rate_limits\ndata: {quota}\n\nevent: codex.response.metadata\ndata: {meta}\n\nevent: response.output_text.delta\ndata: {DELTA}\n\nevent: response.completed\ndata: {DONE}\n\n"
            )
        );
        site.transport.shutdown().await;
    };
    let server = async {
        let (mut peer, h) = site.upgrade().await;
        assert_eq!(h["authorization"], "Bearer fake-credential");
        assert_eq!(h["chatgpt-account-id"], "fake-seat");
        assert_eq!(h["openai-beta"], "responses_websockets=2026-02-06");
        assert!(!h.values().any(|v| v == "drop-me"));
        for k in [
            "x-codex-turn-state",
            "content-encoding",
            "sec-websocket-extensions",
        ] {
            assert!(!h.contains_key(k));
        }
        assert_eq!(
            peer.recv().await,
            r#"{"type":"response.create","stream":true,"input":[{"q":"x"}],"client_metadata":{"x-codex-turn-state":"state"}}"#
        );
        peer.0.send(Message::binary(vec![1, 2])).await.unwrap();
        for frame in [
            r#"{"type":"responsesapi.websocket_timing"}"#,
            quota,
            meta,
            DELTA,
            DONE,
        ] {
            peer.send(frame).await;
        }
        peer.gone().await;
    };
    site.both(client, server).await;
}

#[tokio::test]
async fn handshake_statuses() {
    for code in [
        200, 302, 400, 401, 402, 403, 404, 426, 429, 499, 500, 502, 503, 599,
    ] {
        let site = Site::new().await;
        let bypass = !matches!(code, 401 | 402 | 429 | 500..);
        for n in 0..2 {
            let skip = bypass && n == 1;
            let server = async {
                if !skip {
                    let (mut sock, line, _) = site.accept().await;
                    assert!(line.starts_with("GET "));
                    sock.write_all(format!("HTTP/1.1 {code} refused\r\nLocation: /other\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").as_bytes()).await.unwrap();
                }
                site.post(FIRST).await;
            };
            let (r, ()) = site.both(site.send(site.turn(FIRST)), server).await;
            assert_eq!(
                r.sent,
                Sent::Http(if skip {
                    Failure::Bypass
                } else {
                    Failure::Handshake(code)
                })
            );
            assert_eq!(r.response.text().await.unwrap(), "post");
        }
        site.transport.shutdown().await;
    }
}

#[tokio::test]
async fn error_status() {
    let site = Site::new().await;
    for (raw, status, expected) in [
        (
            r#"{"type":"error","status":429,"headers":{"retry-after":"1"},"error":{"headers":{"retry-after":"9"},"code":"limit"}}"#,
            429,
            r#"{"error":{"headers":{"retry-after":"9"},"code":"limit"}}"#,
        ),
        (
            r#"{"type":"error","status_code":"400"}"#,
            400,
            r#"{"type":"error","status_code":"400"}"#,
        ),
        (
            r#"{"type":"error","status":599,"error":{}}"#,
            599,
            r#"{"error":{}}"#,
        ),
        (
            r#"{"type":"error","status":399}"#,
            200,
            "event: error\ndata: {\"type\":\"error\",\"status\":399}\n\n",
        ),
    ] {
        let (r, ()) = site
            .both(site.send(site.turn(FIRST)), async {
                let (mut peer, _) = site.upgrade().await;
                peer.recv().await;
                peer.send(raw).await;
                peer.gone().await;
            })
            .await;
        assert_eq!(r.response.status(), status);
        if status == 429 {
            assert_eq!(r.response.headers()["retry-after"], "9");
        }
        if status != 200 {
            assert_eq!(r.response.headers()["content-type"], "application/json");
        }
        assert_eq!(r.response.text().await.unwrap(), expected);
        assert_eq!(site.transport.idle(), 0);
    }
}

#[tokio::test]
async fn early_end() {
    let site = Site::new().await;
    for n in 0..5 {
        let server = async {
            let (mut peer, _) = site.upgrade().await;
            peer.recv().await;
            match n {
                0=>peer.close(CloseCode::Normal).await,
                1=>peer.send(r#"{"type":"codex.response.metadata"}"#).await,
                2=>peer.0.get_mut().write_all(b"\x81\x10{\"type\"").await.unwrap(),
                3=>peer.send(r#"{"type":"error","status":429,"error":{"code":"websocket_connection_limit_reached"}}"#).await,
                _=>peer.send("invalid").await,
            }
            drop(peer);
            site.post(FIRST).await;
        };
        let (r, ()) = site.both(site.send(site.turn(FIRST)), server).await;
        assert_eq!(
            r.sent,
            Sent::Http(match n {
                3 => Failure::ConnectionLimit,
                4 => Failure::Protocol,
                _ => Failure::Cut,
            })
        );
        assert_eq!(r.response.text().await.unwrap(), "post");
    }
}

#[tokio::test]
async fn cut_after_reply() {
    let site = Site::new().await;
    for n in 0..3 {
        site.both(
            async {
                let mut r = site.send(site.turn(FIRST)).await.response;
                assert_eq!(
                    r.chunk().await.unwrap().unwrap(),
                    format!("event: response.output_text.delta\ndata: {DELTA}\n\n")
                );
                let error = r.chunk().await.unwrap_err();
                for secret in [
                    "private-peer-detail",
                    "fake-seat",
                    "fake-credential",
                    site.url.as_str(),
                ] {
                    assert!(!format!("{error:?}").contains(secret));
                }
                assert_eq!(site.transport.idle(), 0);
            },
            async {
                let (mut peer, _) = site.upgrade().await;
                peer.recv().await;
                peer.send(DELTA).await;
                match n {
                    0 => peer.close(CloseCode::Normal).await,
                    1 => peer.close(CloseCode::Size).await,
                    _ => peer
                        .0
                        .get_mut()
                        .write_all(b"\x81\x10{\"type\"")
                        .await
                        .unwrap(),
                }
            },
        )
        .await;
    }
    site.transport.shutdown().await;
}
