use moepie_server::outbound::Clients;
use reqwest::{Body, Certificate, Client, Method, Request, Version};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::{sync::mpsc, task::yield_now, time::advance};

struct Peer {
    child: Child,
    events: mpsc::UnboundedReceiver<String>,
    _dir: tempfile::TempDir,
    url: String,
    cert: Certificate,
}
impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Peer {
    fn start() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut child = Command::new(if cfg!(windows) { "python" } else { "python3" })
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../support/live_tls.py"
            ))
            .arg(dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap()).lines();
        let Some(Ok(port)) = reader.next() else {
            panic!("TLS fixture startup failed: {:?}", child.wait());
        };
        let port = port.parse::<u16>().unwrap();
        assert!(!matches!(port, 3425 | 3430));
        let (sender, events) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            for event in reader.map_while(Result::ok) {
                if sender.send(event).is_err() {
                    break;
                }
            }
        });
        let cert =
            Certificate::from_pem(&std::fs::read(dir.path().join("cert.pem")).unwrap()).unwrap();
        Self {
            child,
            events,
            _dir: dir,
            url: format!("https://127.0.0.1:{port}/"),
            cert,
        }
    }
    fn consumed(&mut self) {
        self.child.stdin.as_mut().unwrap().write_all(b"!").unwrap();
    }
    async fn expect(&mut self, event: &str) {
        assert_eq!(self.events.recv().await.as_deref(), Some(event));
    }
    async fn client(&self, request: &Request) -> Client {
        Clients::new("direct")
            .builder_for(request, None)
            .await
            .unwrap()
            .add_root_certificate(self.cert.clone())
            .build()
            .unwrap()
    }
    async fn silent(&mut self) {
        let request = Request::new(Method::GET, self.url.parse().unwrap());
        let client = self.client(&request).await;
        let pending = tokio::spawn(client.execute(request));
        self.expect("headers").await;
        advance(Duration::from_secs(301)).await;
        self.expect("ping").await;
        advance(Duration::from_secs(11)).await;
        assert!(pending.await.unwrap().is_err());
        let recovered = client.get(&self.url).send().await.unwrap();
        assert_eq!(recovered.version(), Version::HTTP_2);
        assert_eq!(recovered.status(), 200);
        self.expect("headers").await;
        self.expect("done 0").await;
        self.consumed();
    }
    async fn acknowledged_silence(&mut self) {
        let mut request = Request::new(Method::POST, self.url.parse().unwrap());
        let (tx, rx) = tokio::sync::oneshot::channel::<Vec<u8>>();
        request
            .headers_mut()
            .insert("content-length", "1".parse().unwrap());
        *request.body_mut() = Some(Body::wrap_stream(futures_util::stream::once(rx)));
        let client = self.client(&request).await;
        let quiet = client.execute(request).await.unwrap();
        assert_eq!(quiet.version(), Version::HTTP_2);
        advance(Duration::from_secs(300)).await;
        self.expect("health 1").await;
        self.expect("ack processed").await;
        // Send the one request byte as a wire barrier while the reply stays
        // silent. An early second PING would precede this DATA frame.
        advance(Duration::from_millis(299_999)).await;
        tx.send(vec![b'!']).unwrap();
        self.expect("marker").await;
        assert_eq!(quiet.bytes().await.unwrap().as_ref(), b"still here");
        self.consumed();
    }
    async fn upload(&mut self) {
        let (data, rx) = mpsc::channel(1);
        let stream = futures_util::stream::unfold(rx, |mut rx| async move {
            rx.recv()
                .await
                .map(|chunk| (Ok::<Vec<u8>, std::io::Error>(chunk), rx))
        });
        let mut request = Request::new(Method::POST, self.url.parse().unwrap());
        *request.body_mut() = Some(Body::wrap_stream(stream));
        let client = self.client(&request).await;
        let pending = tokio::spawn(client.execute(request));
        self.expect("headers").await;
        // No inbound frames for more than one full keepalive interval. The
        // sender is still producing data and must not lose its connection.
        for i in 1..=12 {
            data.send(vec![0; 1024]).await.unwrap();
            self.expect(&format!("data {}", i * 1024)).await;
            advance(Duration::from_secs(30)).await;
        }
        drop(data);
        self.expect("done 12288").await;
        let response = pending.await.unwrap().unwrap();
        assert_eq!(response.version(), Version::HTTP_2);
        assert_eq!(response.status(), 200);
        self.consumed();
    }
}

#[tokio::test(start_paused = true)]
async fn alpn_silence_reconnect_and_slow_upload() {
    let mut peer = Peer::start();
    // Keep Tokio from auto-advancing its virtual clock during real loopback I/O.
    let active = tokio::spawn(async {
        loop {
            yield_now().await;
        }
    });
    // Build for the exact Codex origin but only ever dial the local peer.
    let codex = Request::new(
        Method::GET,
        "https://chatgpt.com/backend-api/codex".parse().unwrap(),
    );
    let response = peer
        .client(&codex)
        .await
        .get(&peer.url)
        .send()
        .await
        .unwrap();
    assert_eq!(response.version(), Version::HTTP_11);
    peer.consumed();
    peer.silent().await;
    peer.acknowledged_silence().await;
    peer.upload().await;
    assert!(peer.child.wait().unwrap().success());
    active.abort();
    let _ = active.await;
}
