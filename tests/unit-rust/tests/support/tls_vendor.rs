use moepie_core::providers::ProviderSettings;
use moepie_server::tls::{Admitted, Files, Tls};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
};

pub(super) fn opt_in(p: &mut ProviderSettings) {
    p.transport.insert(
        "insecureTLS".into(),
        serde_json::value::to_raw_value(&true).unwrap(),
    );
}

// The fixture keeps connections open. Count accepted sockets as well as HTTP
// requests so a strict caller reusing the first session cannot pass the test.
pub(super) struct Vendor {
    pub(super) base: String,
    pub(super) accepts: Arc<AtomicUsize>,
    pub(super) requests: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}
impl Vendor {
    pub(super) async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        assert!(!matches!(address.port(), 3425 | 3430));
        let files = Files::given(
            concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/tls/first.pem"),
            concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/tls/first.key"),
        )
        .unwrap()
        .unwrap();
        let tls = Arc::new(Tls::load(files).unwrap());
        let accepts = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(AtomicUsize::new(0));
        let count = accepts.clone();
        let seen = requests.clone();
        let task = tokio::spawn(async move {
            let mut peers = tokio::task::JoinSet::new();
            for _ in 0..32 {
                let (stream, _) = listener.accept().await.unwrap();
                count.fetch_add(1, Ordering::SeqCst);
                let tls = tls.clone();
                let seen = seen.clone();
                peers.spawn(async move {
                    if let Some(Admitted::Secure(socket)) = tls.admit(stream, true).await {
                        respond(socket, &seen, address.port()).await;
                    }
                });
            }
        });
        Self {
            base: format!("https://{address}/v1"),
            accepts,
            requests,
            task,
        }
    }
    pub(super) async fn finish(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

async fn respond(
    socket: impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    seen: &AtomicUsize,
    port: u16,
) {
    let mut input = BufReader::new(socket);
    for _ in 0..24 {
        let mut start = String::new();
        if input.read_line(&mut start).await.unwrap_or(0) == 0 {
            return;
        }
        let mut len = 0;
        loop {
            let mut line = String::new();
            if input.read_line(&mut line).await.unwrap_or(0) == 0 {
                return;
            }
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                len = value.trim().parse::<usize>().unwrap();
            }
        }
        assert!(len < 1024 * 1024);
        input.read_exact(&mut vec![0; len]).await.unwrap();
        seen.fetch_add(1, Ordering::SeqCst);
        let reply = if start.contains("/redirect ") {
            format!(
                "HTTP/1.1 302 Found\r\nLocation: https://localhost:{port}/never\r\nContent-Length: 0\r\n\r\n"
            )
        } else if start.contains(":streamGenerateContent") {
            let body = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"yes\"}]},\"finishReason\":\"STOP\"}]}\n\n";
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
        } else {
            let body = if start.starts_with("GET ") {
                r#"{"data":[{"id":"m"}]}"#
            } else if start.contains("/count_tokens") {
                r#"{"input_tokens":3}"#
            } else if start.contains("/messages") {
                r#"{"id":"msg_1","type":"message","role":"assistant","model":"m","content":[{"type":"text","text":"yes"}],"stop_reason":"end_turn","usage":{"input_tokens":3,"output_tokens":1}}"#
            } else if start.contains("/responses") {
                r#"{"id":"resp_1","object":"response","status":"completed","model":"m","output":[{"type":"message","id":"msg_1","role":"assistant","status":"completed","content":[{"type":"output_text","text":"yes"}]}]}"#
            } else if start.contains(":generateContent") {
                r#"{"candidates":[{"content":{"role":"model","parts":[{"text":"yes"}]},"finishReason":"STOP"}]}"#
            } else {
                r#"{"id":"fixture","choices":[{"index":0,"message":{"role":"assistant","content":"yes"},"finish_reason":"stop"}]}"#
            };
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
        };
        input.write_all(reply.as_bytes()).await.unwrap();
        input.flush().await.unwrap();
    }
}
