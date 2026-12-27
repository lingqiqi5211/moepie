use super::*;
use moepie_core::{
    catalog::{Fetcher, Metadata, Outbound},
    providers::{ProviderFile, ProviderStore, probe::Probe, vertex::VertexClient},
};
use moepie_server::{
    outbound::Clients,
    tls::{Admitted, Files, Tls},
};
use reqwest::{Method, Request, Url};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

fn opt_in(p: &mut ProviderSettings) {
    p.transport.insert(
        "insecureTLS".into(),
        serde_json::value::to_raw_value(&true).unwrap(),
    );
}

#[test]
fn only_explicit_custom_https_bases_can_grant_an_exception() {
    let mut p = ProviderSettings::new("relay");
    p.endpoints.chat = Some("https://EXAMPLE.test./v1".into());
    p.endpoints.responses = Some("https://responses.test:444/v1".into());
    p.endpoints.gemini = Some("http://plain.test".into());
    p.endpoints.anthropic = Some("https://messages.test".into());
    p.decide = Some("https://decide.test".into());
    p.discovery = serde_json::from_value(json!({"modelsURL":"https://other.test/models"})).unwrap();
    let allowed =
        |p: &ProviderSettings, s: &str| p.tls_policy().skips_verification(&Url::parse(s).unwrap());
    for raw in [
        "{}",
        r#"{"insecureTLS":false}"#,
        r#"{"insecureTLS":"true"}"#,
        r#"{"insecureTls":true}"#,
    ] {
        p.transport = serde_json::from_str(raw).unwrap();
        assert!(!allowed(&p, "https://example.test"));
    }
    opt_in(&mut p);
    for url in [
        "https://example.test:443/other",
        "https://responses.test:444",
        "https://messages.test",
        "https://decide.test",
    ] {
        assert!(allowed(&p, url));
    }
    for url in [
        "https://sub.example.test",
        "https://example.test:446",
        "http://example.test:443",
        "https://responses.test",
        "https://plain.test",
        // Hold the effective port constant to isolate the base scheme check.
        "https://plain.test:80",
        "https://other.test/models",
    ] {
        assert!(!allowed(&p, url));
    }
    for id in ["codex", "claude", "cursor"] {
        let mut sub = p.clone();
        sub.id = id.into();
        assert!(!allowed(&sub, "https://example.test"));
    }
    let mut plugin = p.clone();
    plugin.account_only = true;
    assert!(!allowed(&plugin, "https://example.test"));
    for preset in ["ollama", "google-vertex"] {
        p.preset = Some(preset.into());
        assert!(!allowed(&p, "https://example.test"));
    }
}

#[test]
fn private_file_preserves_the_legacy_flag_but_refuses_ineligible_saves() {
    let home = TestSandbox::new();
    let path = home.path("v2/providers.json");
    let store = ProviderFile::create(&path).unwrap();
    let mut p = ProviderSettings::new("relay");
    p.endpoints.chat = Some("https://relay.test/v1".into());
    p.add_key("fixture", None).unwrap();
    opt_in(&mut p);
    store.insert(p.clone()).unwrap();
    let set = ProviderFile::open(&path).unwrap().snapshot();
    let saved = set.get("relay").unwrap();
    assert!(
        saved
            .tls_policy()
            .skips_verification(&"https://relay.test".parse().unwrap())
    );
    assert!(
        store
            .update("relay", &saved.revision(), |p| {
                p.preset = Some("ollama".into());
                Ok(())
            })
            .is_err()
    );
    p.id = "codex".into();
    assert!(store.insert(p).is_err());
}

// The fixture keeps connections open. Count accepted sockets as well as HTTP
// requests so a strict caller reusing the first session cannot pass the test.
struct Vendor {
    base: String,
    accepts: Arc<AtomicUsize>,
    requests: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}
impl Vendor {
    async fn start() -> Self {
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
    async fn finish(self) {
        self.task.abort();
        let _ = self.task.await;
    }
    async fn gateway(&self, clients: Arc<Clients>) -> Rig {
        Rig::with_network(
            &[],
            |ps| {
                for p in ps.iter_mut() {
                    p.endpoints.chat = Some(self.base.clone());
                    // A rejected certificate must surface immediately, without
                    // waiting for the provider's normal retry window.
                    p.options.patience_seconds = -1;
                }
                opt_in(&mut ps[0]);
            },
            false,
            |_| {},
            Some(clients),
        )
        .await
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

#[tokio::test]
async fn explicit_models_url_uses_only_original_provider_origins() {
    use moepie_core::providers::Protocol;
    let peer = Vendor::start().await;
    let clients = Clients::default();
    let fetcher = Fetcher::new(&clients);
    let mut p = ProviderSettings::new("relay");
    p.endpoints.chat = Some(peer.base.clone());
    p.endpoints.anthropic = Some("https://messages.invalid".into());
    p.add_key("fixture", None).unwrap();
    p.keys[0].protocol = Some(Protocol::Messages);
    assert!(p.endpoints_for(&p.keys[0]).chat.is_none());
    opt_in(&mut p);
    p.discovery =
        serde_json::from_value(json!({"modelsURL": format!("{}/models", peer.base)})).unwrap();
    let db = Metadata::default();
    let rows = fetcher
        .fetch(&p, &db, None, SystemClock.now())
        .await
        .unwrap();
    assert_eq!(rows.live.models[0].id, "m");
    p.endpoints.chat = None;
    assert!(
        fetcher
            .fetch(&p, &db, None, SystemClock.now())
            .await
            .is_err()
    );
    assert_eq!(peer.requests.load(Ordering::SeqCst), 1);
    peer.finish().await;
}

#[tokio::test]
async fn opted_in_provider_reuses_only_its_own_unchecked_connection() {
    let peer = Vendor::start().await;
    let clients = Arc::new(Clients::default());
    let rig = peer.gateway(clients.clone()).await;
    let g = &rig.frame.generation;
    let p = g.providers.get("a").unwrap();
    let refresh = Fetcher::new(&*clients)
        .fetch(p, &Metadata::default(), None, SystemClock.now())
        .await
        .unwrap();
    assert_eq!(refresh.live.models[0].id, "m");
    let vertex = VertexClient::new(clients.clone(), Default::default());
    let probe = Probe {
        http: &*clients,
        vertex: &vertex,
        catalog: &g.catalog,
        groups: &g.groups,
        now: SystemClock.now(),
        client_headers: None,
    };
    let result = probe.test(p, "", &["m".into()]).await;
    assert!(result[0].available);
    let response = rig.post(CHAT, request("a/m")).await;
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "yes");
    assert!(peer.requests.load(Ordering::SeqCst) >= 3);
    assert_eq!(peer.accepts.load(Ordering::SeqCst), 1);
    peer.finish().await;
}

#[tokio::test]
async fn checked_provider_on_same_host_never_reuses_unchecked_connection() {
    let peer = Vendor::start().await;
    let clients = Arc::new(Clients::default());
    let rig = peer.gateway(clients.clone()).await;
    let response = rig.post(CHAT, request("a/m")).await;
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    let response = rig.post(CHAT, request("b/m")).await;
    assert!(response.status().is_server_error());
    let strict = rig.frame.generation.providers.get("b").unwrap();
    assert!(
        Fetcher::new(&*clients)
            .fetch(strict, &Metadata::default(), None, SystemClock.now())
            .await
            .is_err()
    );
    assert!(peer.accepts.load(Ordering::SeqCst) >= 3);
    assert_eq!(peer.requests.load(Ordering::SeqCst), 1);
    peer.finish().await;
}

#[tokio::test]
async fn responses_messages_counts_and_gemini_follow_the_selected_provider() {
    let peer = Vendor::start().await;
    let origin = peer.base.trim_end_matches("/v1");
    for path in [
        "/v1/responses",
        "/v1/messages",
        "/v1/messages/count_tokens",
        "/v1beta/models/{model}:generateContent",
    ] {
        let rig = Rig::configured(
            &[],
            |ps| {
                for p in ps.iter_mut() {
                    p.options.patience_seconds = -1;
                    p.endpoints.chat = None;
                    match path {
                        "/v1/responses" => p.endpoints.responses = Some(peer.base.clone()),
                        pth if pth.starts_with("/v1/messages") => {
                            p.endpoints.anthropic = Some(origin.into());
                        }
                        _ => p.endpoints.gemini = Some(format!("{origin}/v1beta")),
                    }
                }
                opt_in(&mut ps[0]);
            },
            false,
        )
        .await;
        for model in ["a/m", "b/m"] {
            let body = match path {
                "/v1/responses" => json!({"model":model,"input":"hi"}),
                pth if pth.starts_with("/v1/messages") => {
                    json!({"model":model,"max_tokens":10,"messages":[{"role":"user","content":"hi"}]})
                }
                _ => json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
            };
            let before = peer.requests.load(Ordering::SeqCst);
            let res = rig.post(&path.replace("{model}", model), body).await;
            let ok = model == "a/m";
            assert_eq!(res.status() == 200, ok, "{path} {model}: {}", res.status());
            res.bytes().await.unwrap();
            assert_eq!(
                peer.requests.load(Ordering::SeqCst) - before,
                usize::from(ok),
                "{path} {model}"
            );
        }
    }
    peer.finish().await;
}

#[tokio::test]
async fn unchecked_requests_reject_cross_host_redirects_and_check_other_hosts() {
    use moepie_gateway::live::{Network, NetworkError};
    let clients = Clients::default();
    let peer = Vendor::start().await;
    let mut p = ProviderSettings::new("relay");
    p.endpoints.chat = Some(peer.base.clone());
    opt_in(&mut p);
    let req = Request::new(
        Method::GET,
        format!("{}/redirect", peer.base).parse().unwrap(),
    );
    let until = tokio::time::Instant::now() + Duration::from_secs(8);
    assert!(matches!(
        clients.send_for(req, None, p.tls_policy(), until).await,
        Err(NetworkError::Redirect(302))
    ));
    assert_eq!(peer.requests.load(Ordering::SeqCst), 1);
    let elsewhere: Url = peer.base.replace("127.0.0.1", "localhost").parse().unwrap();
    assert!(
        clients
            .execute_for(Request::new(Method::GET, elsewhere), None, p.tls_policy())
            .await
            .is_err()
    );
    assert_eq!(peer.requests.load(Ordering::SeqCst), 1);
    peer.finish().await;
}
