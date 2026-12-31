//! Exercise the assembled service on real loopback sockets. The page-port
//! marker can demote a request, never designate a peer or promote a caller.
use moepie_core::{
    access::{self, KeyStore, NewKey},
    clock::SystemClock,
    gateway_settings::{GatewayFile, GatewaySettings, Inputs},
};
use moepie_server::{
    assembly::{Control, Environment, GatewayServer},
    handover::RESTART,
    listen::Problem,
    live::Runtime,
};
use moepie_unit_tests::TestSandbox;
use reqwest::{Client, Method, RequestBuilder};
use std::{net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle, time::timeout};

#[path = "assembly/account_tls.rs"]
mod account_tls;
#[path = "assembly/accounts.rs"]
mod accounts;
#[path = "assembly/boundary.rs"]
mod boundary;
#[path = "assembly/caller.rs"]
mod caller;
#[path = "assembly/checkins.rs"]
mod checkins;
#[path = "assembly/codex_catalog.rs"]
mod codex_catalog;
#[path = "assembly/drain.rs"]
mod drain;
#[path = "serving/support.rs"]
pub mod listener_support;
#[path = "assembly/moving.rs"]
mod moving;
#[path = "assembly/own.rs"]
mod own;

const CHAT: &str = "/v1/chat/completions";
const PAGE: &str = "x-magpie-page-port";
const KEY: &str = "fixture-access-76";
async fn socket() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}
fn address(listener: &TcpListener) -> SocketAddr {
    let at = listener.local_addr().unwrap();
    assert!(!matches!(at.port(), 3425 | 3430));
    at
}
fn environment() -> Environment {
    Environment {
        addr: "127.0.0.1:0".into(),
        metadata: Some("http://127.0.0.1:0/disabled".into()),
        wsl: Some(Arc::new(|| Ok(Default::default()))),
        ..Default::default()
    }
}
fn home(settings: GatewaySettings) -> TestSandbox {
    let h = TestSandbox::new();
    Inputs::initialize(h.home(), settings).unwrap();
    KeyStore::create(&h.home().join("v2").join(access::FILE_NAME)).unwrap();
    h
}
fn shared() -> TestSandbox {
    home(GatewaySettings {
        lan: true,
        ..Default::default()
    })
}
fn client() -> Client {
    Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}
struct TestServer {
    runtime: Arc<Runtime>,
    trace: moepie_gateway::trace::Trace,
    control: Control,
    http: Client,
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}
impl TestServer {
    async fn start(home: &TestSandbox, env: Environment) -> Self {
        let runtime = Arc::new(Runtime::open(home.home(), Arc::new(SystemClock)).unwrap());
        Self::start_runtime(runtime, env).await
    }
    async fn start_runtime(runtime: Arc<Runtime>, env: Environment) -> Self {
        let serving = GatewayServer::open(runtime.clone(), env).await.unwrap();
        let control = serving.control();
        let trace = serving.trace().clone();
        let (stop, rx) = oneshot::channel();
        let task = tokio::spawn(serving.run(async {
            let _ = rx.await;
        }));
        Self {
            trace,
            runtime,
            control,
            http: client(),
            stop,
            task,
        }
    }
    fn at(&self) -> SocketAddr {
        let at = self.control.address().unwrap();
        assert!(at.ip().is_loopback() && !matches!(at.port(), 3425 | 3430));
        at
    }
    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, format!("http://{}{path}", self.at()))
    }
    fn remote(&self, path: &str) -> RequestBuilder {
        self.request(Method::GET, path).header(PAGE, "1")
    }
    async fn change(
        &self,
        h: &TestSandbox,
        edit: impl FnOnce(&mut GatewaySettings),
    ) -> Result<SocketAddr, Problem> {
        let file = GatewayFile::open(h.home()).unwrap();
        let old = file.snapshot();
        let mut next = old.settings.clone();
        edit(&mut next);
        let mut applied = self.control.changes();
        file.replace(&old.revision(), next).unwrap();
        self.runtime.reload().unwrap();
        timeout(Duration::from_secs(10), applied.changed())
            .await
            .unwrap()
            .unwrap();
        applied.borrow_and_update().clone()
    }
    async fn end(self) {
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(10), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(self.control.address().is_none());
    }
}
async fn expect(r: RequestBuilder, code: u16) {
    let response = r.send().await.unwrap();
    assert_eq!(response.status(), code, "{}", response.url());
}

#[tokio::test]
async fn saved_login_model_limit_reaches_the_default_gateway_without_an_account_host() {
    use moepie_core::providers::{ProviderFile, ProviderSettings, ProviderStore};
    use serde_json::{json, value::to_raw_value};

    let h = home(GatewaySettings::default());
    let mut provider = ProviderSettings::new("pool");
    provider.account_only = true;
    provider.models = vec!["allowed".into(), "excluded".into()];
    provider.accounts.insert(
        "accountModels".into(),
        to_raw_value(&json!({"north":["allowed"]})).unwrap(),
    );
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
    std::fs::write(
        h.path("logins.json"),
        br#"[{"agent":"pool","user":"North","on":true,"auth":{"token":"private-fixture"}}]"#,
    )
    .unwrap();
    let server = TestServer::start(&h, environment()).await;
    let response = server
        .request(Method::POST, CHAT)
        .json(&json!({"model":"pool/excluded","messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    server.end().await;
    assert_eq!(status, 403, "{body}");
    assert!(body.contains("own list of models leaves it out"), "{body}");
    assert!(!body.contains("private-fixture"));
}

#[tokio::test]
async fn every_path_and_both_fallbacks_are_inside_the_guard() {
    let h = shared();
    let paths = [
        "/",
        "/v1",
        "/v1/",
        "/api/hello",
        "/v1/models",
        "/v1/codex/models",
        "/models",
        "/v1/models/{*id}",
        "/v1beta/models",
        "/v1beta/interactions",
        "/v1beta/models/{*call}",
        CHAT,
        "/chat/completions",
        "/v1/responses",
        "/responses",
        "/v1/messages",
        "/messages",
        "/v1/messages/count_tokens",
    ];
    assert_eq!(moepie_gateway::MODEL_PATHS, paths);
    for method in [Method::GET, Method::POST, Method::OPTIONS] {
        let srv = TestServer::start(&h, environment()).await;
        for path in paths.into_iter().chain([RESTART, "/unregistered"]) {
            let path = path
                .replace("{*id}", "test/m")
                .replace("{*call}", "m:generateContent");
            expect(
                srv.request(method.clone(), &path)
                    .header(PAGE, "1")
                    .header("content-encoding", "bad"),
                401,
            )
            .await;
        }
        srv.end().await;
    }
    let srv = TestServer::start(&h, environment()).await;
    // Public paths still run through the guard.
    for method in [Method::GET, Method::HEAD] {
        expect(srv.request(method, "/me").header(PAGE, "1"), 200).await;
    }
    expect(
        srv.request(Method::POST, "/v1/magpie/keys/oidc")
            .header(PAGE, "1")
            .bearer_auth("a.b.c"),
        401,
    )
    .await;
    srv.end().await;
}

#[tokio::test]
async fn local_restart_and_credential_changes_use_the_same_caller() {
    let h = shared();
    let srv = TestServer::start(&h, environment()).await;
    let keys = srv.control.keys();
    keys.add("test", NewKey::Custom(KEY)).unwrap();
    expect(srv.remote("/").bearer_auth(KEY), 200).await;
    expect(
        srv.request(Method::POST, RESTART)
            .bearer_auth(KEY)
            .header(PAGE, "1"),
        403,
    )
    .await;
    expect(
        srv.request(Method::POST, RESTART)
            .header("origin", "http://localhost"),
        403,
    )
    .await;
    let reply: serde_json::Value = srv
        .request(Method::POST, RESTART)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(reply["state"], "unsupported");
    expect(srv.request(Method::GET, "/").header("origin", "null"), 403).await;
    expect(
        srv.request(Method::GET, "/")
            .header("host", "rebound.invalid")
            .header("sec-fetch-site", "same-origin"),
        403,
    )
    .await;
    srv.end().await;
}

#[tokio::test]
async fn model_guard_errors_use_the_callers_protocol() {
    let h = shared();
    let srv = TestServer::start(&h, environment()).await;
    for path in [
        "/messages",
        "/v1/messages",
        "/v1/messages/count_tokens",
        "/v1beta/models",
        "/v1beta/models/m:generateContent",
        "/v1beta/interactions",
    ] {
        let response = srv
            .request(Method::POST, path)
            .header("origin", "null")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 403);
        let json: serde_json::Value = response.json().await.unwrap();
        if path.starts_with("/v1beta/") {
            assert_eq!(
                json["error"]["status"], "PERMISSION_DENIED",
                "{path}: {json}"
            );
            assert_eq!(json["error"]["code"], 403);
        } else {
            assert_eq!(json["type"], "error", "{path}: {json}");
            assert_eq!(json["error"]["type"], "permission_error");
        }
    }
    srv.end().await;
}

#[tokio::test]
async fn trusted_live_pages_reach_json_parsing() {
    let h = shared();
    let srv = TestServer::start(&h, environment()).await;
    let post = |origin| {
        srv.request(Method::POST, CHAT)
            .header("content-type", "text/plain")
            .header("origin", origin)
            .body("{")
    };
    expect(post("http://localhost"), 400).await;
    expect(post("https://foreign.invalid"), 403).await;
    srv.end().await;
}

#[tokio::test]
async fn json_is_decoded_after_authorization() {
    let h = shared();
    let mut env = environment();
    env.agents.ids.push(("stub".into(), "stub".into()));
    let srv = TestServer::start(&h, env).await;
    for path in [
        CHAT,
        "/chat/completions",
        "/responses",
        "/v1/responses",
        "/messages",
        "/v1/messages",
        "/v1/messages/count_tokens",
        "/v1beta/interactions",
        "/v1beta/models/m:generateContent",
    ] {
        expect(
            srv.request(Method::POST, path)
                .header("content-encoding", "unsupported")
                .body("{}"),
            415,
        )
        .await;
    }
    let body = br#"{"model":"missing","messages":[]}"#;
    let bytes = zstd::encode_all(&body[..], 1).unwrap();
    for path in [CHAT, "/agent/stub/chat/completions"] {
        let post = || {
            srv.request(Method::POST, path)
                .header("content-encoding", "zstd")
        };
        expect(post().header(PAGE, "1").body("invalid"), 401).await;
        let value: serde_json::Value = post()
            .body(bytes.clone())
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            value["error"]["message"]
                .as_str()
                .unwrap()
                .contains("missing"),
            "{value}"
        );
        expect(post().body("invalid"), 400).await;
    }
    srv.end().await;
}
