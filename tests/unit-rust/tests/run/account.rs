//! Signed account turns through the router, admission, hold and the real ledger.
use super::*;
use futures_util::future::BoxFuture;
use moepie_core::{
    access::{FILE_NAME, KeyStore, NewKey},
    clock::Timestamp,
};
use moepie_gateway::{
    codex::host::{Login, Refresh},
    live::{Accounts, Generation, Network, NetworkError},
    plan::{Account, Candidate, Credential, Readings},
};

#[path = "backend.rs"]
mod backend;
#[path = "account_http.rs"]
mod http;
#[path = "account_last.rs"]
mod last;
#[path = "account_outage.rs"]
mod outage;
#[path = "account_pin.rs"]
mod pin_scope;
#[path = "account_retry.rs"]
mod retry;
#[path = "account_review.rs"]
mod review;
#[path = "vertex_native.rs"]
mod vertex_native;
const CHATGPT: &str = "chatgpt";
const API: &str = "api";
const VERTEX: &str = "vertex";
const BACKENDS: [&str; 5] = [CHATGPT, API, "gemini", "antigravity", VERTEX];
const ANSWER: &str = concat!(
    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_x\",\"model\":\"m\"}}\n\n",
    "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"ok\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_x\",\"status\":\"completed\",\"model\":\"m\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}],\"usage\":{\"input_tokens\":8,\"output_tokens\":2}}}\n\n"
);
fn success(kind: &str, scenario: &str) -> String {
    let mut v = json!({"candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"ok"}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":8,"candidatesTokenCount":2,"totalTokenCount":10}});
    match kind {
        CHATGPT | API => return ANSWER.into(),
        VERTEX => (),
        _ => {
            if scenario == "google-named-reply" {
                v["modelVersion"] = "gemini-actual-001".into();
            }
            v = json!({"response":v});
        }
    }
    format!("data: {v}\n\n")
}
#[derive(Default)]
struct Host {
    kind: &'static str,
    failure: &'static str,
    refreshed: Mutex<Vec<String>>,
    checkpoints: Mutex<Vec<(String, DigestKey, Writer)>>,
    observations: Mutex<Vec<(String, u32)>>,
    logged: Mutex<Option<(String, String, String)>>,
    fail_next_read: std::sync::atomic::AtomicBool,
    week_resets: Mutex<Vec<String>>,
}
use moepie_gateway::codex::seals::{DigestKey, Writer};
impl moepie_gateway::codex::host::Evidence for Host {
    fn answers(&self, key: &str, session: &moepie_gateway::session::Session) -> Vec<String> {
        let logged = self.logged.lock().unwrap();
        if let Some((owner, scope, parent)) = logged.as_ref()
            && owner == key
            && session.seal_scope() == Some(scope.as_str())
            && session.seal_parent_id() == Some(parent.as_str())
        {
            assert!(session.subagent_parent.is_none());
            return vec!["b".into()];
        }
        Vec::new()
    }
    fn writer(&self, scope: &str, digest: DigestKey) -> Option<Writer> {
        self.checkpoints
            .lock()
            .unwrap()
            .iter()
            .find(|(s, d, _)| s == scope && *d == digest)
            .map(|(_, _, w)| w.clone())
    }
    fn wrote(&self, scope: &str, digest: DigestKey, writer: Writer) {
        self.checkpoints
            .lock()
            .unwrap()
            .push((scope.into(), digest, writer));
    }
}
impl Accounts for Host {
    fn provider(&self, c: &Candidate) -> Option<moepie_core::providers::Provider> {
        let Credential::Account { id, .. } = &c.credential else {
            return None;
        };
        if !self.failure.starts_with("http-") {
            return None;
        }
        let key = c.provider.keys.get(usize::from(id == "next"))?;
        moepie_core::providers::Provider::selected(&c.provider, Some(key), None)
    }
    fn catalog(&self, _: &str, _: &HeaderMap, _: &str) -> moepie_gateway::codex::host::Catalog {
        moepie_gateway::codex::host::Catalog {
            options: moepie_gateway::codex::models::Options {
                tag: "fixture".into(),
                ..Default::default()
            },
            cached: vec![
                json!({"slug":"cached"}),
                json!({"slug":"internal","visibility":"hide"}),
            ],
            ..Default::default()
        }
    }
    fn evidence(&self) -> Option<&dyn moepie_gateway::codex::host::Evidence> {
        Some(self)
    }
    fn readings<'a>(&'a self, _: &'a Generation, _: Timestamp) -> BoxFuture<'a, Option<Readings>> {
        Box::pin(async move {
            if self
                .fail_next_read
                .swap(false, std::sync::atomic::Ordering::Relaxed)
            {
                return None;
            }
            let mut readings = Readings::default();
            let agent = match self.kind {
                CHATGPT | API => "codex",
                a => a,
            };
            if self.kind != VERTEX {
                readings.accounts.insert(
                    match self.failure {
                        "pool" | "legacy" | "fallback" | "pool-writer" | "prefer"
                        | "capped-reader" | "held-reader" | "relay-isolation" => "codex",
                        "levels" => "b",
                        _ => "a",
                    }
                    .into(),
                    ["first", "next"]
                        .map(|id| Account {
                            id: id.into(),
                            agent: if matches!(self.failure, "mixed" | "pool-writer")
                                && id == "first"
                            {
                                "gemini"
                            } else {
                                agent
                            }
                            .into(),
                            user: if self.failure == "pin-off" && id == "next" {
                                "北冥"
                            } else {
                                id
                            }
                            .into(),
                            ..review::account(self.failure, id)
                        })
                        .into(),
                );
            }
            review::deferred(self.failure, &mut readings);
            if self.failure == "relay-isolation" {
                readings.codex_week_resets.insert("codex@first".into());
            }
            Some(readings)
        })
    }
    fn levels(&self, c: &Candidate, model: &str) -> Option<Vec<String>> {
        if self.failure == "listed" && c.row.key == "a@first" && model == "m" {
            return Some(vec!["low".into()]);
        }
        None
    }
    fn login<'a>(
        &'a self,
        c: &'a Candidate,
        _: Timestamp,
    ) -> BoxFuture<'a, Result<Login, Refresh>> {
        Box::pin(async move {
            let id = match &c.credential {
                Credential::Account { id, .. } => id.clone(),
                _ => c.provider.id.clone(),
            };
            let call = {
                let mut calls = self.refreshed.lock().unwrap();
                calls.push(id.clone());
                calls.len()
            };
            if self.failure == "no_route" {
                self.fail_next_read
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
            if matches!(id.as_str(), "a" | "first") {
                match self.failure {
                    "renew_revoked" | "continue_revoked" if call == 2 => {
                        return Err(Refresh::Revoked);
                    }
                    "revoked" => return Err(Refresh::Revoked),
                    "timeout" => return Err(Refresh::Timeout),
                    "unavailable" => return Err(Refresh::Unavailable),
                    _ => (),
                }
            }
            let token = if matches!(self.failure, "rewrite" | "continue") && call > 1 {
                format!("sk-rotated-{id}")
            } else if !id.is_ascii() {
                // Login IDs can be Unicode, but the fixture's bearer token must be ASCII.
                "sk-fake-unicode".into()
            } else {
                format!("sk-fake-{id}")
            };
            Ok(match self.kind {
                CHATGPT => Login::ChatGpt {
                    token,
                    account: id.clone(),
                    id,
                    version: "1.2.3".into(),
                    platform: "test".into(),
                    prompt: "identify".into(),
                },
                API => Login::OpenAi { id, token },
                VERTEX => Login::Vertex { token },
                _ => Login::Google {
                    id,
                    token,
                    project: "fixture".into(),
                    user_agent: "test".into(),
                    unified: self.failure == "gemini-unified"
                        || self.failure == "gemini-api-change" && call > 1,
                    variant: String::new(),
                    wire: if self.failure == "gemini-wire-change" && call > 1 {
                        "gemini-other".into()
                    } else {
                        String::new()
                    },
                    tier: None,
                    prompt_as_written: false,
                    proxy: None,
                    loopback: None,
                },
            })
        })
    }
    fn codex_reset_week<'a>(
        &'a self,
        _: &'a Frame,
        c: &'a Candidate,
        _: tokio::time::Instant,
    ) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            self.week_resets.lock().unwrap().push(c.row.key.clone());
            false
        })
    }
    fn limits(&self, key: &str, v: Vec<moepie_core::allowance::Limit>) {
        self.observations
            .lock()
            .unwrap()
            .extend(v.into_iter().map(|x| (key.into(), x.used as u32)));
    }
}
struct Loopback {
    case: &'static str,
    sent: Mutex<Vec<HeaderMap>>,
    base: String,
    client: reqwest::Client,
    urls: Mutex<Vec<String>>,
    seats: Mutex<Vec<String>>,
    proxies: Mutex<Vec<Option<String>>>,
}
impl Network for Loopback {
    fn has_interface(&self) -> BoxFuture<'_, bool> {
        Box::pin(async { self.case != "net-offline" })
    }
    fn upgrades(&self) -> Option<(&dyn moepie_core::catalog::Outbound, &str)> {
        Some((self, "pinned"))
    }
    fn send_until<'a>(
        &'a self,
        mut request: reqwest::Request,
        proxy: Option<&'a str>,
        deadline: tokio::time::Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>> {
        Box::pin(async move {
            self.seats.lock().unwrap().push(
                request
                    .headers()
                    .get("chatgpt-account-id")
                    .map_or("", |s| s.to_str().unwrap())
                    .into(),
            );
            self.proxies.lock().unwrap().push(proxy.map(str::to_owned));
            self.urls.lock().unwrap().push(request.url().to_string());
            self.sent.lock().unwrap().push(request.headers().clone());
            if request
                .headers()
                .get("chatgpt-account-id")
                .is_some_and(|id| id == "first")
            {
                match self.case {
                    "net-proxy" => return Err(NetworkError::Proxy),
                    "net-offline" => return Err(NetworkError::Connect),
                    _ => (),
                }
            }
            *request.url_mut() = self.base.parse().unwrap();
            tokio::time::timeout_at(deadline, self.client.execute(request))
                .await
                .map_err(|_| NetworkError::Timeout)?
                .map_err(|_| NetworkError::Unreachable)
        })
    }
    fn send_fixed<'a>(
        &'a self,
        request: reqwest::Request,
        proxy: Option<&'a str>,
        deadline: tokio::time::Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>> {
        self.send_until(request, proxy, deadline)
    }
    fn retire(&self, _: &reqwest::Url, _: Option<&str>) {}
}
struct AccountRig {
    rig: Rig,
    host: Arc<Host>,
    network: Arc<Loopback>,
}
fn upstream_reply(kind: &str, failure: &str, first: bool) -> Response {
    if let Some(reply) = http::fixture(failure, first) {
        return reply;
    }
    if let Some(reply) = vertex_native::fixture(failure, first) {
        return reply;
    }
    if let Some(reply) = review::fixture(failure) {
        return reply;
    }
    if let Some(reply) = outage::fixture(failure, first) {
        return reply;
    }
    if let Some(reply) = retry::fixture(failure, first) {
        return reply;
    }
    if let Some(reply) = backend::fixture(failure, first) {
        return reply;
    }
    if first && failure == "quota" {
        return reply(QUOTA);
    }
    (
        [
            ("content-type", "text/event-stream"),
            ("x-codex-primary-used-percent", "36"),
            ("x-codex-primary-window-minutes", "300"),
        ],
        success(kind, failure),
    )
        .into_response()
}
fn account_upstream(kind: &'static str, failure: &'static str, sink: RecordedRequests) -> Router {
    Router::new().fallback(
        move |method: axum::http::Method, h: HeaderMap, bytes: Bytes| {
            let sink = sink.clone();
            async move {
                if method == axum::http::Method::CONNECT {
                    return reply((502, "proxy unavailable"));
                }
                assert!(!h.contains_key("x-magpie-private"));
                assert!(!h.contains_key("x-magpie-account"));
                let auth = h
                    .get("authorization")
                    .map_or("", |v| v.to_str().unwrap())
                    .strip_prefix("Bearer ")
                    .unwrap_or_default();
                let bytes = if h.get("content-encoding").is_some_and(|v| v == "zstd") {
                    zstd::bulk::decompress(&bytes, 1 << 20).unwrap()
                } else {
                    bytes.to_vec()
                };
                let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                let attempt = {
                    let mut lock = sink.lock().unwrap();
                    lock.push((auth.to_owned(), body));
                    lock.len()
                };
                last::fixture(failure, attempt)
                    .unwrap_or_else(|| upstream_reply(kind, failure, attempt == 1))
            }
        },
    )
}

fn account_frame(base: &str, kind: &str, failure: &str) -> Arc<Frame> {
    let mut frame = Rig::frame_with(
        base,
        |ps| {
            review::providers(failure, ps);
            last::providers(failure, ps, base);
            for p in ps {
                if matches!(failure, "pool" | "relay-isolation") && p.id == "a" {
                    p.id = "codex".into();
                }
                p.options.native_compaction =
                    matches!(failure, "native" | "cut" | "drop") || failure.starts_with("native_");
                if failure == "timeout" {
                    p.options.first_token_seconds = 1;
                }
                if failure == "http-thread" {
                    p.endpoints.responses = p.endpoints.chat.take();
                }
                if matches!(failure, "thread" | "http-thread") {
                    p.models.push("gpt-6".into());
                }
                if failure.starts_with("gemini-") {
                    p.models.push("gemini-3-flash".into());
                }
                if matches!(failure, "continue" | "continue_revoked") || failure.starts_with("vn-")
                {
                    p.models.push("claude-test".into());
                }
                if failure.starts_with("vn-") {
                    p.models.push("partner/test".into());
                }
                if kind == VERTEX {
                    p.keys.clear();
                    p.endpoints = Default::default();
                    p.preset = Some("google-vertex".into());
                    p.discovery.insert(
                        "vertex".into(),
                        serde_json::value::to_raw_value(&json!({"project":"fixture"})).unwrap(),
                    );
                }
                p.billing.insert(
                    "budgets".into(),
                    serde_json::value::to_raw_value(&json!([{"period":"day","usd":1000}])).unwrap(),
                );
            }
        },
        |prefs| review::preferences(failure, prefs),
    );
    review::listing_frame(failure, &mut frame);
    frame
}

impl AccountRig {
    async fn new(kind: &'static str, failure: &'static str) -> Self {
        let host = Arc::new(Host {
            kind,
            failure,
            ..Default::default()
        });
        let seen = Arc::new(Mutex::new(vec![]));
        let app = account_upstream(kind, failure, seen.clone());
        let (base, peer) = listen(app).await;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        let network = Arc::new(Loopback {
            case: failure,
            sent: Mutex::default(),
            base: base.clone(),
            client: client.clone(),
            urls: Mutex::default(),
            seats: Mutex::default(),
            proxies: Mutex::default(),
        });
        let frame = account_frame(&base, kind, failure);
        let frame = Arc::new(Frame::new(frame.generation.clone(), Some(network.clone())));
        let home = TestSandbox::new();
        let mut services = Services::open(home.home(), frame.clone(), Arc::new(SystemClock))
            .await
            .unwrap();
        services.accounts = Some(host.clone());
        if matches!(failure, "denied" | "shutdown" | "net-proxy" | "net-offline") {
            let initial = Arc::new(Loopback {
                case: "initial",
                sent: Mutex::default(),
                base: base.clone(),
                client: client.clone(),
                urls: Mutex::default(),
                seats: Mutex::default(),
                proxies: Mutex::default(),
            });
            services.transport = Some(Arc::new(moepie_gateway::codex::Transport::new(initial)));
        }
        let sockets = moepie_gateway::Sockets::default();
        let fixed = frame.clone();
        let gateway = Gateway::listen(
            move || fixed.clone(),
            sockets.clone(),
            client.clone(),
            services,
        );
        let (url, server) = listen(moepie_gateway::routes(gateway.clone())).await;
        Self {
            rig: Rig {
                url,
                client,
                gateway,
                frame,
                seen,
                sockets,
                tasks: vec![peer, server],
                home,
            },
            host,
            network,
        }
    }
    async fn restrict(&mut self, accounts: &[&str]) -> String {
        use moepie_core::access::{self, AccountRef, Edit};
        use moepie_gateway::{
            body::{Reader, room::Room},
            guard::{Guard, Policy},
        };
        let keys = KeyStore::create(&self.rig.home.path(FILE_NAME)).unwrap();
        let k = keys.add("limited", NewKey::Generated).unwrap();
        let known: Vec<_> = accounts
            .iter()
            .map(|s| {
                let (provider, id) = s.split_once('/').unwrap();
                AccountRef {
                    provider,
                    id,
                    label: id,
                }
            })
            .collect();
        let input: Vec<_> = accounts.iter().map(|s| s.to_string()).collect();
        let scope = access::Accounts::resolve(&input, &known).unwrap();
        keys.edit(
            &k.key.id,
            &keys.list().unwrap().revision,
            Edit::Accounts(scope),
            SystemClock.now(),
        )
        .unwrap();
        let guard = Guard {
            policy: Arc::new(Policy::new(None, "")),
            keys,
            clock: Arc::new(SystemClock),
            throttle: Default::default(),
        };
        let app = moepie_gateway::guarded_routes(
            self.rig.gateway.clone(),
            Reader::new(Room::for_memory(0), 1024),
            Router::new(),
            tokio::sync::watch::channel(guard).1,
        );
        let (url, task) = listen(app).await;
        let mut h = HeaderMap::new();
        h.insert("x-api-key", k.secret().parse().unwrap());
        self.rig.client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .default_headers(h)
            .build()
            .unwrap();
        self.rig.url = url;
        self.rig.tasks.push(task);
        k.secret().into()
    }
    async fn settled(&self) {
        self.rig.idle();
        self.rig.gateway.services().shutdown().await.unwrap();
        let db = SqliteLedger::open(self.rig.home.home()).unwrap();
        let t = db.totals(&Default::default()).unwrap();
        assert_eq!(
            (t.requests, t.input, t.output),
            (1, 8, 2),
            "{} {}",
            self.host.kind,
            self.host.failure
        );
        let limits =
            moepie_core::budget::Limits::read(Ok(br#"[{"period":"day","cost":1000}]"#)).unwrap();
        let l = moepie_core::budget::Limiter::new(&db).unwrap();
        for id in ["a", "b"] {
            let s = l
                .status(
                    moepie_core::budget::Account {
                        scope: moepie_core::budget::Scope::Provider,
                        id,
                        limits: &limits,
                    },
                    SystemClock.now(),
                    &moepie_core::clock::TimeZone::UTC,
                )
                .unwrap();
            assert_eq!((s[0].in_flight, s[0].reserved), (0, 0));
        }
        drop(l);
        db.close().unwrap();
    }
}

#[tokio::test]
async fn wrapped_google_reports_the_vendor_and_bills_once() {
    for kind in ["gemini", "antigravity"] {
        for (stream, restricted) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut a = AccountRig::new(kind, "google-named-reply").await;
            if restricted {
                a.rig
                    .restricted([moepie_core::access::Edit::Models(vec!["a/m".into()])])
                    .await;
            }
            let r = &a.rig;
            let mut body = request("a/m");
            body["stream"] = stream.into();
            let reply = r
                .client
                .post(format!("{}{CHAT}", r.url))
                .header("x-magpie-response-model", "vendor")
                .json(&body)
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status(), 200);
            let text = reply.text().await.unwrap();
            a.settled().await;
            let db = SqliteLedger::open(r.home.home()).unwrap();
            let row = db.request(1).unwrap().unwrap().record;
            db.close().unwrap();
            assert_eq!((row.input, row.output), (8, 2));
            assert_eq!(row.served, "gemini-actual-001", "{kind} {stream} {text}");
            assert_eq!(cases::route(r).result.served, row.served);
            if restricted {
                assert!(!text.contains("gemini-actual-001"), "{text}");
                assert!(text.contains(r#""model":"a/m""#), "{text}");
            } else {
                assert!(text.contains(r#""model":"gemini-actual-001""#), "{text}");
            }
        }
    }
}

async fn turn(kind: &'static str, failure: &'static str) {
    let a = AccountRig::new(kind, failure).await;
    let r = &a.rig;
    let model = if kind == VERTEX { "team" } else { "a/m" };
    let resp = r.post(CHAT, request(model)).await;
    let status = resp.status();
    let v = resp.text().await.unwrap();
    assert_eq!(
        status,
        200,
        "{kind} {failure} {v} {:?} {:?}",
        r.keys(),
        a.host.refreshed.lock().unwrap()
    );
    assert_eq!(
        serde_json::from_str::<Value>(&v).unwrap()["choices"][0]["message"]["content"],
        "ok",
        "{kind} {failure} {v}"
    );
    let ids = if kind == VERTEX {
        ["a", "b"]
    } else {
        ["first", "next"]
    };
    let count = if failure.is_empty() { 1 } else { 2 };
    assert_eq!(*a.host.refreshed.lock().unwrap(), ids[..count]);
    let sent = if failure == "quota" {
        &ids[..]
    } else {
        &ids[count - 1..count]
    };
    assert_eq!(
        r.keys(),
        sent.iter()
            .map(|id| format!("sk-fake-{id}"))
            .collect::<Vec<_>>()
    );
    let url = a.network.urls.lock().unwrap()[0].clone();
    let body = r.seen.lock().unwrap()[0].1.clone();
    assert!(body.to_string().contains("say hi"), "{kind} {body}");
    match kind {
        CHATGPT => {
            assert_eq!(url, "https://chatgpt.com/backend-api/codex/responses");
            assert_eq!(
                *a.host.observations.lock().unwrap(),
                [(format!("a@{}", ids[count - 1]), 36)]
            );
        }
        API => assert_eq!(url, "https://api.openai.com/v1/responses"),
        VERTEX => assert!(
            url.contains("aiplatform.googleapis.com/v1/projects/fixture/locations/global/"),
            "{url}"
        ),
        _ => {
            assert!(url.contains("streamGenerateContent"), "{url}");
            assert_eq!(body["model"], "m");
            assert_eq!(body["project"], "fixture");
        }
    }
    a.settled().await;
}
fn sealed(kind: &str) -> Value {
    json!({"model":"a/m","stream":true,"input":[{"role":"user","content":"say hi"},{"type":"agent_message","content":[{"type":"input_text","text":format!("Message Type: {kind}\n")},{"type":"encrypted_content","encrypted_content":"gAAAAABc-1_=="}]}]})
}
#[tokio::test]
async fn readers_before_pin() {
    let a = AccountRig::new(CHATGPT, "mixed").await;
    let r = &a.rig;
    let path = "/v1/responses";
    let resp = r
        .client
        .post(format!("{}{path}", r.url))
        .header("x-magpie-account", "a@first")
        .json(&sealed("MESSAGE"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    assert!(a.host.refreshed.lock().unwrap().is_empty());
    let resp = r.post(path, sealed("TASK")).await;
    assert_eq!(resp.status(), 200);
    assert!(resp.text().await.unwrap().contains("response.completed"));
    assert_eq!(r.keys(), ["sk-fake-next"]);
    assert!(
        r.seen.lock().unwrap()[0]
            .1
            .to_string()
            .contains("gAAAAABc-1_==")
    );
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}
#[tokio::test]
async fn message_replacement_cannot_open_task() {
    let a = AccountRig::new("gemini", "").await;
    let r = &a.rig;
    let denied = r.post("/v1/responses", sealed("TASK")).await;
    assert_eq!(denied.status(), 400);
    assert!(denied.text().await.unwrap().contains("sealed agent task"));
    assert!(r.keys().is_empty());
    let resp = r.post("/v1/responses", sealed("MESSAGE")).await;
    assert_eq!(resp.status(), 200);
    assert!(resp.text().await.unwrap().contains("response.completed"));
    let sent = r.seen.lock().unwrap()[0].1.to_string();
    assert!(sent.contains("cannot open it"), "{sent}");
    assert!(!sent.contains("gAAAAABc-1_=="));
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}
#[tokio::test]
async fn signed_gemini_records_the_level_inside_the_request_envelope() {
    let a = AccountRig::new("gemini", "gemini-level").await;
    let r = &a.rig;
    let response = r.post(CHAT, request("a/gemini-3-flash:none")).await;
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    let sent = r.seen.lock().unwrap()[0].1.clone();
    assert_eq!(
        sent["request"]["generationConfig"]["thinkingConfig"]["thinkingLevel"], "low",
        "{sent}"
    );
    assert_eq!(cases::route(r).tries[0].lane.effort, "low");
    a.settled().await;
}

#[tokio::test]
async fn signed_success() {
    for kind in BACKENDS {
        turn(kind, "").await;
    }
}
#[tokio::test]
async fn quota_uses_next_login() {
    for kind in BACKENDS {
        turn(kind, "quota").await;
    }
}
#[tokio::test]
async fn revoked_never_sends() {
    for kind in BACKENDS {
        turn(kind, "revoked").await;
    }
}
#[tokio::test]
async fn failed_refresh_does_not_use_stale_token() {
    for f in ["timeout", "unavailable"] {
        turn(CHATGPT, f).await;
    }
}
#[tokio::test]
async fn restricted_account_stays_invisible() {
    let mut a = AccountRig::new(CHATGPT, "").await;
    a.restrict(&["a/next"]).await;
    let r = &a.rig;
    let denied = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .header("x-magpie-account", "a@first")
        .json(&request("a/m"))
        .send()
        .await
        .unwrap();
    assert!(matches!(denied.status().as_u16(), 403 | 404));
    assert!(!denied.text().await.unwrap().contains("first"));
    assert!(a.host.refreshed.lock().unwrap().is_empty());
    let reply = r.post(CHAT, request("a/m")).await;
    assert_eq!(reply.status(), 200);
    let _ = reply.bytes().await.unwrap();
    assert_eq!(r.keys(), ["sk-fake-next"]);
    assert_eq!(*a.host.refreshed.lock().unwrap(), ["next"]);
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}
