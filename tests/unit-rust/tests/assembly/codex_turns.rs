//! The production host, listener and ledger, with only the vendor addresses replaced.
#[path = "codex_coexistence.rs"]
mod coexistence;
#[path = "codex_maintenance.rs"]
mod maintenance;
#[path = "codex_quota_asked.rs"]
mod quota_asked;
#[path = "codex_rejections.rs"]
mod rejections;
#[path = "codex_relisting.rs"]
mod relisting;
#[path = "codex_tiers.rs"]
mod tier_probe;

use super::{peers::home::TestSandbox, *};
use axum::{
    Json,
    body::Bytes,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use moepie_core::{
    access::{AccountRef, Accounts, Issue, MIN_TTL},
    accounts::{
        Store,
        codex::{self, Codex},
    },
    clock::{Clock, SystemClock},
    gateway_settings::Inputs,
    providers::{ProviderFile, ProviderStore},
    usage::{Ledger, Record, SqliteLedger},
};
use serde_json::{Value, json, value::to_raw_value};
use std::{
    fs,
    future::IntoFuture,
    net::{Ipv4Addr, SocketAddrV4},
    pin::Pin,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle, time::timeout};

const RESPONSES: &str = "/backend-api/codex/responses";
const USAGE: &str = "/backend-api/wham/usage";
const MODELS: &str = "/backend-api/codex/models";
const MODEL: &str = "gpt-5.4";
const MAIL: &str = "a@example.invalid";
const SECOND_USER: &str = "a@example.invalid · ws-two";
const EXPIRED_ACCESS: &str = "x.eyJleHAiOjF9.x";
const TEAM: &str = "x.eyJlbWFpbCI6ImFAZXhhbXBsZS5pbnZhbGlkIiwiaHR0cHM6Ly9hcGkub3BlbmFpLmNvbS9hdXRoIjp7ImNoYXRncHRfcGxhbl90eXBlIjoidGVhbSJ9fQ.x";
const CAPPED: &str = concat!(
    "event: codex.rate_limits\n",
    "data: {\"type\":\"codex.rate_limits\",\"rate_limits\":{\"primary\":{\"used_percent\":80,\"window_minutes\":300}}}\n\n"
);
const ANSWER: &str = concat!(
    "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_fixture\",\"model\":\"gpt-5.4\"}}\n\n",
    "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"ok\"}\n\n",
    "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_fixture\",\"status\":\"completed\",\"model\":\"gpt-5.4\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}],\"usage\":{\"input_tokens\":8,\"output_tokens\":2,\"input_tokens_details\":{\"cached_tokens\":3}}}}\n\n"
);

type TurnOverride = Arc<
    dyn Fn(String, Value) -> std::pin::Pin<Box<dyn Future<Output = Option<Response>> + Send>>
        + Send
        + Sync,
>;

#[derive(Default)]
struct Calls {
    posts: Mutex<Vec<(axum::http::HeaderMap, Bytes)>>,
    usage: Mutex<Vec<(String, String)>>,
    first_usage: Mutex<Option<Value>>,
    reset_cards: Mutex<Vec<String>>,
    reset_card_id: Mutex<Option<&'static str>>,
    reset_card_remaining: Mutex<Option<Duration>>,
    reset_attempts: Mutex<Vec<(String, Value)>>,
    pause_reset: Mutex<Option<RequestPause>>,
    usage_rejection: Mutex<Option<(StatusCode, &'static str)>>,
    second_usage_outage: AtomicBool,
    pause_usage: Mutex<Option<RequestPause>>,
    oauth: Mutex<Vec<Value>>,
    oauth_error: Mutex<Option<(StatusCode, &'static str)>>,
    pause_oauth: Mutex<Option<RequestPause>>,
    models: Mutex<Vec<(String, String)>>,
    pause_models: Mutex<Option<RequestPause>>,
    empty_models: Mutex<bool>,
    tier_offers: Mutex<Option<String>>,
    models_for_token: Mutex<std::collections::BTreeMap<String, Value>>,
    tier_reply: Mutex<TierReply>,
    pause_tier_turn: Mutex<Option<RequestPause>>,
    reject_field: Mutex<Option<&'static str>>,
    hold_turn: AtomicBool,
    reject_second: Mutex<Option<&'static str>>,
    api: Mutex<Vec<(axum::http::HeaderMap, Bytes)>>,
    reject_api_context: AtomicBool,
    quota_refusals: Mutex<[usize; 2]>,
    turn_override: Mutex<Option<TurnOverride>>,
}

#[derive(Clone, Copy, Default)]
enum TierReply {
    #[default]
    Omit,
    Echo,
    Report(&'static str, &'static str),
}

impl TierReply {
    async fn answer(self, mut headers: axum::http::HeaderMap, body: Bytes) -> String {
        let (created, completed) = match self {
            Self::Omit => return ANSWER.to_owned(),
            Self::Echo => {
                let reader =
                    moepie_gateway::body::Reader::new(Room::new(1 << 20, 4 << 20), 1 << 20);
                let bytes = reader
                    .read(&mut headers, axum::body::Body::from(body))
                    .await
                    .unwrap();
                let value: Value = serde_json::from_slice(&bytes).unwrap();
                (
                    String::new(),
                    value["service_tier"]
                        .as_str()
                        .unwrap_or("default")
                        .to_owned(),
                )
            }
            Self::Report(created, completed) => (created.to_owned(), completed.to_owned()),
        };
        let field = |tier: &str| {
            if tier.is_empty() {
                String::new()
            } else {
                format!(",\"service_tier\":{}", json!(tier))
            }
        };
        ANSWER
            .replace(
                "\"model\":\"gpt-5.4\"}}",
                &format!("\"model\":\"gpt-5.4\"{}}}}}", field(&created)),
            )
            .replace(",\"usage\":", &format!("{},\"usage\":", field(&completed)))
    }
}

struct RequestPause {
    entered: oneshot::Sender<()>,
    resume: oneshot::Receiver<()>,
}

impl RequestPause {
    fn arm(slot: &Mutex<Option<Self>>) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, ready) = oneshot::channel();
        let (resume, wait) = oneshot::channel();
        let prior = slot.lock().unwrap().replace(Self {
            entered,
            resume: wait,
        });
        assert!(prior.is_none());
        (ready, resume)
    }

    async fn wait(slot: &Mutex<Option<Self>>) {
        let pause = slot.lock().unwrap().take();
        if let Some(pause) = pause {
            pause.entered.send(()).unwrap();
            pause.resume.await.unwrap();
        }
    }
}

struct OpenStream(Option<Bytes>);
impl hyper::body::Body for OpenStream {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        self.0.take().map_or(Poll::Pending, |bytes| {
            Poll::Ready(Some(Ok(hyper::body::Frame::data(bytes))))
        })
    }
}

#[derive(Clone, Copy)]
enum Expiry {
    None,
    Turn,
    TurnRevoked,
    Usage,
    Proactive,
}

impl Calls {
    async fn usage_reply(
        &self,
        expiry: Expiry,
        usage_percent: u8,
        headers: axum::http::HeaderMap,
    ) -> axum::response::Response {
        let token = headers["authorization"].to_str().unwrap().to_owned();
        let seat = headers["chatgpt-account-id"].to_str().unwrap().to_owned();
        self.usage
            .lock()
            .unwrap()
            .push((seat.clone(), token.clone()));
        if seat == "ws-one" {
            RequestPause::wait(&self.pause_usage).await;
        }
        let failure = *self.usage_rejection.lock().unwrap();
        if seat == "ws-one"
            && let Some((status, code)) = failure
        {
            return (status, Json(json!({"error":{"code":code}}))).into_response();
        }
        if seat == "ws-two" && self.second_usage_outage.load(Ordering::Relaxed) {
            return StatusCode::BAD_GATEWAY.into_response();
        }
        if matches!(expiry, Expiry::Usage) && token == "Bearer stale-one" {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({"error":{"code":"token_expired"}})),
            )
                .into_response();
        }
        if seat == "ws-one"
            && let Some(sample) = self.first_usage.lock().unwrap().clone()
        {
            return Json(sample).into_response();
        }
        let used = if seat == "ws-one" { usage_percent } else { 12 };
        Json(json!({"plan_type":"team","rate_limit":{
            "primary_window":{"used_percent":used,"limit_window_seconds":18000,"reset_after_seconds":3600},
            "secondary_window":{"used_percent":7,"limit_window_seconds":604800,"reset_after_seconds":86400}
        }})).into_response()
    }

    async fn override_turn(&self, headers: axum::http::HeaderMap, body: Bytes) -> Option<Response> {
        let override_turn = self.turn_override.lock().unwrap().clone()?;
        let seat = headers["chatgpt-account-id"].to_str().unwrap().to_owned();
        let body = unpack_turn(headers, body).await;
        override_turn(seat, body).await
    }

    async fn model_list(
        &self,
        headers: axum::http::HeaderMap,
        uri: axum::http::Uri,
    ) -> Json<Value> {
        let seat = headers["chatgpt-account-id"].to_str().unwrap().to_owned();
        let token = headers["authorization"].to_str().unwrap().to_owned();
        assert_eq!(uri.query(), Some("client_version=0.169.1"));
        assert!(!headers.contains_key("x-magpie-account"));
        self.models
            .lock()
            .unwrap()
            .push((seat.clone(), token.clone()));
        if seat == "ws-one" {
            RequestPause::wait(&self.pause_models).await;
        }
        if let Some(value) = self.models_for_token.lock().unwrap().get(&token).cloned() {
            return Json(value);
        }
        if *self.empty_models.lock().unwrap() {
            return Json(json!({"models":[]}));
        }
        let mut model = json!({"slug":MODEL, "base_instructions":"fixture base",
            "model_messages":{"instructions_template":format!("fixture for {seat}")}});
        if let Some(eligible) = self.tier_offers.lock().unwrap().as_ref() {
            let mut tiers = vec![json!({"id":"priority","name":"Fast"})];
            if eligible == &seat {
                tiers.push(json!({"id":"ultrafast","name":"Ultrafast"}));
            }
            model["visibility"] = "list".into();
            model["service_tiers"] = tiers.into();
        }
        Json(json!({"models":[model]}))
    }
}

async fn unpack_turn(mut headers: axum::http::HeaderMap, body: Bytes) -> Value {
    let reader = moepie_gateway::body::Reader::new(Room::new(1 << 20, 4 << 20), 1 << 20);
    let bytes = reader
        .read(&mut headers, axum::body::Body::from(body))
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

struct Vendor {
    addr: SocketAddrV4,
    expiry: Expiry,
    calls: Arc<Calls>,
    task: JoinHandle<io::Result<()>>,
}
impl Vendor {
    async fn start(expiry: Expiry, usage_percent: u8) -> Self {
        Self::with_routes(expiry, usage_percent, Router::new()).await
    }

    async fn with_routes(expiry: Expiry, usage_percent: u8, extra: Router) -> Self {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let SocketAddr::V4(addr) = socket.local_addr().unwrap() else {
            unreachable!()
        };
        assert!(!matches!(addr.port(), 1455 | 3425 | 3430));
        let calls = Arc::new(Calls::default());
        let [turns, quotas, oauth, models, api] = std::array::from_fn(|_| calls.clone());
        let routes = maintenance::reset_routes(&calls)
            .merge(extra)
            .route(RESPONSES, post(move |headers: axum::http::HeaderMap, body: Bytes| async move {
                let rejected = if headers["authorization"] == "Bearer stale-one" {
                    match expiry {
                        Expiry::Turn => Some("token_expired"),
                        Expiry::TurnRevoked => Some("token_revoked"),
                        _ => None,
                    }
                } else if headers["chatgpt-account-id"] == "ws-two" {
                    *turns.reject_second.lock().unwrap()
                } else {
                    None
                };
                let first = headers["chatgpt-account-id"] == "ws-one";
                let field = if first { turns.reject_field.lock().unwrap().take() } else { None };
                let capped = matches!(expiry, Expiry::Usage) && first;
                let reply = *turns.tier_reply.lock().unwrap();
                let echo = (!matches!(reply, TierReply::Omit)).then(|| (headers.clone(), body.clone()));
                turns.posts.lock().unwrap().push((headers.clone(), body.clone()));
                if let Some(response) = turns.override_turn(headers, body).await {
                    return response;
                }
                let quota = {
                    let mut all = turns.quota_refusals.lock().unwrap();
                    let left = &mut all[usize::from(!first)];
                    let quota = *left > 0;
                    *left = left.saturating_sub(1);
                    quota
                };
                if first && field.is_some() {
                    RequestPause::wait(&turns.pause_tier_turn).await;
                }
                if let Some(field) = field {
                    (StatusCode::BAD_REQUEST, Json(json!({"error":{"code":"unsupported_parameter","param":field,"message":format!("Unsupported parameter: '{field}'")}}))).into_response()
                } else if quota {
                    if first && let Some(usage) = turns.first_usage.lock().unwrap().as_mut() {
                        usage["rate_limit"]["secondary_window"]["used_percent"] = 100.into();
                    }
                    (StatusCode::TOO_MANY_REQUESTS, Json(json!({"error":{"type":"usage_limit_reached"}}))).into_response()
                } else if let Some(code) = rejected {
                    (StatusCode::UNAUTHORIZED, Json(json!({"error":{"code":code}}))).into_response()
                } else if turns.hold_turn.load(Ordering::Relaxed) {
                    let initial = ANSWER.split("data: {\"type\":\"response.completed\"").next().unwrap();
                    ([ ("content-type", "text/event-stream") ], axum::body::Body::new(OpenStream(Some(Bytes::from_static(initial.as_bytes()))))).into_response()
                } else if capped {
                    ([("content-type", "text/event-stream")], format!("{CAPPED}{ANSWER}")).into_response()
                } else if let Some((headers, body)) = echo {
                    ([("content-type", "text/event-stream")], reply.answer(headers, body).await).into_response()
                } else {
                    ([("content-type", "text/event-stream")], ANSWER).into_response()
                }
            }))
            .route(USAGE, get(move |headers| async move {
                quotas.usage_reply(expiry, usage_percent, headers).await
            }))
            .route(MODELS, get(move |headers, uri| async move {
                models.model_list(headers, uri).await
            }))
            .route("/v1/chat/completions", post(move |headers: axum::http::HeaderMap, body: Bytes| async move {
                api.api.lock().unwrap().push((headers, body));
                if api.reject_api_context.load(Ordering::Relaxed) {
                    (StatusCode::PAYLOAD_TOO_LARGE, Json(json!({"error":{"code":"context_length_exceeded"}}))).into_response()
                } else {
                    Json(json!({"id":"chatcmpl-fixture","model":MODEL,
                        "choices":[{"index":0,"message":{"role":"assistant","content":"api fixture"},"finish_reason":"stop"}],
                        "usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6}})).into_response()
                }
            }))
            .route("/oauth/token", post(move |Json(body): Json<Value>| async move {
                oauth.oauth.lock().unwrap().push(body);
                RequestPause::wait(&oauth.pause_oauth).await;
                if let Some((status, code)) = *oauth.oauth_error.lock().unwrap() {
                    return (status, Json(json!({"error":code}))).into_response();
                }
                Json(json!({"access_token":"fresh-one","refresh_token":"fresh-rotate-one"})).into_response()
            }));
        let task = tokio::spawn(axum::serve(socket, routes).into_future());
        Self {
            addr,
            expiry,
            calls,
            task,
        }
    }

    fn pause_oauth(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        RequestPause::arm(&self.calls.pause_oauth)
    }
}
impl Drop for Vendor {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Rig {
    home: TestSandbox,
    accounts: Arc<dyn moepie_gateway::live::Accounts>,
    runtime: Arc<Runtime>,
    control: Control,
    trace: moepie_gateway::trace::Trace,
    stop: oneshot::Sender<()>,
    usage_draining: Box<dyn Fn() -> bool + Send + Sync>,
    first_usage: Box<dyn Fn() -> Option<f64> + Send + Sync>,
    task: JoinHandle<io::Result<()>>,
    client: reqwest::Client,
}
impl Rig {
    async fn start(vendor: &Vendor, cap: bool) -> Self {
        Self::with_caps(vendor, [if cap { 80 } else { 0 }, 0]).await
    }

    async fn with_caps(vendor: &Vendor, caps: [u8; 2]) -> Self {
        Self::open(vendor, Self::prepare_home(vendor, caps, &[MODEL])).await
    }

    fn prepare_home(vendor: &Vendor, caps: [u8; 2], models: &[&str]) -> TestSandbox {
        let home = TestSandbox::create();
        Inputs::initialize(
            home.home(),
            GatewaySettings {
                lan: true,
                ..Default::default()
            },
        )
        .unwrap();
        KeyStore::create(&home.path("v2").join(access::FILE_NAME)).unwrap();
        let mut p = codex::provider();
        p.models
            .extend(models.iter().map(|&model| model.to_owned()));
        p.routing
            .insert("routing".into(), to_raw_value("order").unwrap());
        if caps != [0, 0] {
            p.billing.insert(
                "accountCaps".into(),
                to_raw_value(&json!({ (MAIL): caps[0], (SECOND_USER): caps[1] })).unwrap(),
            );
        }
        ProviderFile::open(&home.path("v2/providers.json"))
            .unwrap()
            .insert(p)
            .unwrap();
        let auth = |workspace, token| {
            json!({"auth_mode":"chatgpt","tokens":{
                "id_token":TEAM,"account_id":workspace,"access_token":token,"refresh_token":format!("rotate-{token}")
            }})
        };
        let one = auth(
            "ws-one",
            match vendor.expiry {
                Expiry::Proactive => EXPIRED_ACCESS,
                _ => "stale-one",
            },
        );
        fs::create_dir(home.path(".codex")).unwrap();
        fs::write(home.path(".codex/auth.json"), one.to_string()).unwrap();
        fs::write(home.path("logins.json"), json!([
            {"id":"one","user":MAIL,"agent":"codex","auth":one,"on":true},
            {"id":"two","user":SECOND_USER,"agent":"codex","auth":auth("ws-two", "second"),"on":true}
        ]).to_string()).unwrap();
        home
    }

    async fn open(vendor: &Vendor, home: TestSandbox) -> Self {
        Self::open_with_copilot(vendor, home, None).await
    }

    async fn open_with_copilot(
        vendor: &Vendor,
        home: TestSandbox,
        copilot: Option<moepie_gateway::copilot::Loopback>,
    ) -> Self {
        let local = Codex::isolated(home.home(), home.path(".codex"), None);
        let mut runtime = Runtime::with_codex(home.home(), Arc::new(SystemClock), local).unwrap();
        runtime.codex_fixture = Some(vendor.addr);
        if let Some(endpoint) = copilot {
            runtime = runtime.with_copilot_fixture(endpoint);
        }
        let runtime = Arc::new(runtime);
        let server = GatewayServer::open(
            runtime.clone(),
            Environment {
                addr: "127.0.0.1:0".into(),
                metadata: Some(format!("http://{}/metadata-disabled", vendor.addr)),
                wsl: Some(Arc::new(|| Ok(Default::default()))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let accounts = server.running.gateway.services().accounts.clone().unwrap();
        let control = server.control();
        let trace = server.trace().clone();
        let usage_draining = server.running.usage_drain_observer();
        let first_usage = server.running.usage_sample("one");
        let (stop, rx) = oneshot::channel();
        let task = tokio::spawn(server.run(async {
            let _ = rx.await;
        }));
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        Self {
            home,
            accounts,
            runtime,
            control,
            trace,
            stop,
            usage_draining,
            first_usage,
            task,
            client,
        }
    }

    fn key(&self, seat: Option<&str>) -> access::Credential {
        let accounts = seat
            .map(|id| {
                Accounts::resolve(
                    &[format!("codex/{id}")],
                    &[AccountRef {
                        provider: "codex",
                        id,
                        label: id,
                    }],
                )
                .unwrap()
            })
            .unwrap_or_default();
        self.control
            .keys()
            .issue(
                None,
                Issue {
                    name: "synthetic-caller".into(),
                    ttl: MIN_TTL,
                    models: vec![format!("codex/{MODEL}")],
                    accounts,
                    ..Default::default()
                },
                SystemClock.now(),
            )
            .unwrap()
    }

    fn replace_home_credential(&self, workspace: &str) {
        self.edit_home_credential(|tokens| {
            tokens["account_id"] = workspace.into();
            tokens["access_token"] = "replacement-one".into();
            tokens["refresh_token"] = "replacement-rotate-one".into();
        });
    }

    fn edit_home_credential(&self, update: impl FnOnce(&mut Value)) {
        let home = self.home.path(".codex/auth.json");
        let logins = self.home.path("logins.json");
        let mut auth: Value = serde_json::from_slice(&fs::read(&home).unwrap()).unwrap();
        update(&mut auth["tokens"]);
        let mut saved: Value = serde_json::from_slice(&fs::read(&logins).unwrap()).unwrap();
        saved[0]["auth"] = auth.clone();
        fs::write(home, auth.to_string()).unwrap();
        fs::write(logins, saved.to_string()).unwrap();
        self.runtime.reload().unwrap();
    }

    async fn turn(
        &self,
        key: &access::Credential,
        select: Option<&str>,
        streaming: bool,
    ) -> reqwest::Response {
        self.turn_in_session(key, select, streaming, None).await
    }

    async fn turn_in_session(
        &self,
        key: &access::Credential,
        select: Option<&str>,
        streaming: bool,
        session: Option<&str>,
    ) -> reqwest::Response {
        let at = self.control.address().unwrap();
        assert!(at.ip().is_loopback() && !matches!(at.port(), 3425 | 3430));
        let (path, body) = if streaming {
            (
                RESPONSES,
                json!({"model":format!("codex/{MODEL}"),"input":"synthetic prompt","stream":true}),
            )
        } else {
            (
                "/v1/chat/completions",
                json!({"model":format!("codex/{MODEL}"),"messages":[{"role":"user","content":"synthetic prompt"}]}),
            )
        };
        let mut req = self
            .client
            .post(format!("http://{at}{path}"))
            .header("x-magpie-page-port", "1")
            .header("user-agent", "codex_cli_rs/0.180.0")
            .header("version", "0.180.0")
            .bearer_auth(key.secret())
            .json(&body);
        if let Some(select) = select {
            req = req.header("x-magpie-account", format!("codex@{select}"));
        }
        if let Some(session) = session {
            req = req.header("session_id", session);
        }
        req.send().await.unwrap()
    }

    // These cases need the quota reply to beat the routing deadline. OS I/O
    // still runs normally. The slow-recovery cases use the real deadline.
    async fn turn_before_quota_deadline(&self, key: &access::Credential) -> reqwest::Response {
        Self::before_quota_deadline(self.turn(key, None, false)).await
    }

    async fn before_quota_deadline(
        turn: impl std::future::Future<Output = reqwest::Response>,
    ) -> reqwest::Response {
        Self::with_routing_clock_paused(Duration::from_secs(30), turn).await
    }

    async fn with_routing_clock_paused<T>(
        wall_limit: Duration,
        turn: impl std::future::Future<Output = T>,
    ) -> T {
        let (release, gate) = std::sync::mpsc::channel::<()>();
        let mut watchdog = tokio::task::spawn_blocking(move || gate.recv_timeout(wall_limit));
        tokio::time::pause();
        let start = tokio::time::Instant::now();
        let response = tokio::select! {
            response = turn => response,
            _ = &mut watchdog => panic!("quota turn stalled with the routing clock paused"),
        };
        assert_eq!(start.elapsed(), Duration::ZERO);
        tokio::time::resume();
        release.send(()).unwrap();
        watchdog.await.unwrap().unwrap();
        response
    }

    async fn ledger(self) -> Vec<Record> {
        Self::read_ledger(&self.shutdown().await)
    }

    async fn shutdown(self) -> TestSandbox {
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(10), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        self.home
    }

    fn read_ledger(home: &TestSandbox) -> Vec<Record> {
        let db = SqliteLedger::open(&home.path("v2")).unwrap();
        let rows = db
            .requests(&Default::default(), &Default::default())
            .unwrap()
            .items;
        db.close().unwrap();
        rows.into_iter().map(|row| row.record).collect()
    }
}

#[tokio::test]
async fn f1a_d2_cold_held_refresh_and_provider_refresh_read_the_correct_seats() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    let rig = Rig::start(&vendor, false).await;
    let address = rig.control.address().unwrap();
    assert!(address.ip().is_loopback());
    let url = format!("http://{address}/v1/magpie/quotas/refresh");
    let key = rig.key(Some("two"));
    let store = rig.control.keys();
    store
        .edit(
            &key.key.id,
            &store.list().unwrap().revision,
            access::Edit::Quotas(true),
            SystemClock.now(),
        )
        .unwrap();
    let before = rig
        .client
        .post(&url)
        .bearer_auth(key.secret())
        .query(&[("provider", "codex"), ("user", SECOND_USER)])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(before["data"].as_array().unwrap().len(), 1);
    assert_eq!(before["data"][0]["pin"], "codex/two");
    let hits = vendor.calls.usage.lock().unwrap().clone();
    assert_eq!(hits, [("ws-two".into(), "Bearer second".into())]);

    let all = rig
        .client
        .post(&url)
        .query(&[("provider", "codex")])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    let mut visits = vendor.calls.usage.lock().unwrap()[1..].to_vec();
    visits.sort();
    rig.shutdown().await;
    assert_eq!(all["data"].as_array().unwrap().len(), 2);
    assert_eq!(
        visits,
        [
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-two".into(), "Bearer second".into())
        ]
    );
}

#[tokio::test]
async fn f1a_d2_codex_manual_refresh_reads_a_warm_workspace_again() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    let rig = Rig::start(&vendor, false).await;
    let address = rig.control.address().unwrap();
    assert!(address.ip().is_loopback());
    let url = format!("http://{address}/v1/magpie/quotas");
    let get = rig.client.get(&url).send().await.unwrap();
    assert!(get.status().is_success());
    let before = vendor.calls.usage.lock().unwrap().clone();
    let post = rig
        .client
        .post(format!("{url}/refresh"))
        .query(&[("provider", "codex"), ("user", SECOND_USER)])
        .send()
        .await
        .unwrap();
    assert!(post.status().is_success());
    let visits = vendor.calls.usage.lock().unwrap().clone();
    rig.shutdown().await;
    assert_eq!(before.len(), 2);
    assert_eq!(
        &visits[before.len()..],
        &[("ws-two".into(), "Bearer second".into())]
    );
}

#[tokio::test]
async fn f1a_codex_quota_refresh_reads_only_the_pinned_workspace() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    let rig = Rig::start(&vendor, false).await;
    let at = rig.control.address().unwrap();
    assert!(at.ip().is_loopback());
    let base = format!("http://{at}/v1/magpie/quotas");
    let refreshed: Value = rig
        .client
        .post(format!("{base}/refresh"))
        .query(&[("provider", "codex"), ("user", SECOND_USER)])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let cards: Value = rig
        .client
        .get(format!("{base}/cards"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let visits = vendor.calls.usage.lock().unwrap().clone();
    let home = rig.shutdown().await;
    assert_eq!(visits, [("ws-two".into(), "Bearer second".into())]);
    for mut result in [refreshed, cards] {
        assert_eq!(result["data"].as_array().unwrap().len(), 1);
        let card = result["data"][0].as_object_mut().unwrap();
        assert_eq!(card["pin"], "codex/two");
        assert_eq!(card["windows"][0]["used"], 12.0);
        // This fixture's saved public user includes the workspace suffix.
        // The upstream workspace may only appear as part of that user.
        assert_eq!(card.remove("user"), Some(json!(SECOND_USER)));
        let remainder = result.to_string();
        assert!(!remainder.contains("ws-two") && !remainder.contains("Bearer second"));
    }
    let mut saved: Value =
        serde_json::from_slice(&fs::read(home.path("quotas.json")).unwrap()).unwrap();
    let entries = saved.as_object_mut().unwrap();
    assert_eq!(entries.len(), 1);
    let mut entry = entries.remove(&format!("codex/{SECOND_USER}")).unwrap();
    assert_eq!(
        entry["quota"].as_object_mut().unwrap().remove("user"),
        Some(json!(SECOND_USER))
    );
    let remainder = entry.to_string();
    assert!(!remainder.contains("ws-two") && !remainder.contains("rotate-second"));
}

#[tokio::test]
async fn production_checkout_uses_the_pinned_workspace_and_reopens_the_ledger() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    let rig = Rig::start(&vendor, false).await;
    let frame = rig.runtime.pin();
    let snap = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, SystemClock.now())
        .unwrap();
    assert_eq!(snap.accounts["codex"].len(), 2);
    let key = rig.key(Some("two"));
    assert_eq!(rig.turn(&key, Some("one"), false).await.status(), 404);
    assert!(vendor.calls.posts.lock().unwrap().is_empty());

    let response = rig.turn(&key, Some("two"), false).await;
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.json::<Value>().await.unwrap()["choices"][0]["message"]["content"],
        "ok"
    );
    rig.runtime.reload().unwrap();
    let response = rig.turn(&key, Some("two"), true).await;
    assert_eq!(response.status(), 200);
    assert!(
        response
            .text()
            .await
            .unwrap()
            .contains("response.completed")
    );
    {
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        for (h, body) in posts.iter() {
            assert_eq!(h["authorization"], "Bearer second");
            assert_eq!(h["chatgpt-account-id"], "ws-two");
            assert_eq!(h["originator"], "codex_cli_rs");
            assert_eq!(h["version"], "0.180.0");
            assert!(!h.contains_key("x-magpie-account"));
            assert_eq!(h["content-encoding"], "zstd");
            assert!(body.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]));
        }
    }
    assert!(vendor.calls.oauth.lock().unwrap().is_empty());
    let rows = rig.ledger().await;
    let success: Vec<_> = rows.iter().filter(|row| row.status == 200).collect();
    assert_eq!(success.len(), 2);
    for row in success {
        assert_eq!(row.caller_key_id, key.key.id);
        assert_eq!(row.provider, "codex");
        assert_eq!(row.provider_account, "a@example.invalid · ws-two");
        assert_eq!(
            (row.input, row.output, row.cache_read, row.tries),
            (5, 2, 3, 1)
        );
    }
}

#[tokio::test]
async fn expired_generation_renews_for_a_later_turn_without_resending() {
    let vendor = Vendor::start(Expiry::Turn, 76).await;
    let rig = Rig::start(&vendor, false).await;
    let key = rig.key(Some("one"));
    let response = rig.turn(&key, Some("one"), false).await;
    assert_eq!(response.status(), 401);
    assert!(!response.text().await.unwrap().contains("stale-one"));
    assert_eq!(vendor.calls.posts.lock().unwrap().len(), 1);
    {
        let calls = vendor.calls.oauth.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["refresh_token"], "rotate-stale-one");
        assert_eq!(calls[0]["refresh_reason"], "unauthorized_recovery");
    }
    let next = rig.turn(&key, Some("one"), false).await;
    assert_eq!(next.status(), 200);
    assert!(next.text().await.unwrap().contains("ok"));
    {
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].0["authorization"], "Bearer stale-one");
        assert_eq!(posts[1].0["authorization"], "Bearer fresh-one");
        assert!(posts.iter().all(|p| p.0["chatgpt-account-id"] == "ws-one"));
    }
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.tries == 1));
}

#[tokio::test]
async fn capped_seat_usage_get_recovers_once_and_changes_the_next_route() {
    let vendor = Vendor::start(Expiry::Usage, 76).await;
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(None);
    let response = rig.turn_before_quota_deadline(&key).await;
    assert_eq!(response.status(), 200, "first turn");
    assert!(response.text().await.unwrap().contains("ok"));
    let response = rig.turn(&key, None, false).await;
    assert_eq!(response.status(), 200, "second turn");
    assert!(response.text().await.unwrap().contains("ok"));
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-one".into(), "Bearer fresh-one".into())
        ]
    );
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    {
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].0["chatgpt-account-id"], "ws-one");
        assert_eq!(posts[0].0["authorization"], "Bearer fresh-one");
        assert_eq!(posts[1].0["chatgpt-account-id"], "ws-two");
        assert_eq!(posts[1].0["authorization"], "Bearer second");
    }
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 2);
}

#[tokio::test]
async fn renewed_usage_over_cap_keeps_the_first_turn_off_that_seat() {
    let vendor = Vendor::start(Expiry::Usage, 91).await;
    let rig = Rig::start(&vendor, true).await;
    let response = rig.turn_before_quota_deadline(&rig.key(None)).await;
    assert_eq!((rig.first_usage)(), Some(91.));
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.json::<Value>().await.unwrap()["choices"][0]["message"]["content"],
        "ok"
    );
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-one".into(), "Bearer fresh-one".into()),
        ]
    );
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    {
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].0["chatgpt-account-id"], "ws-two");
        assert_eq!(posts[0].0["authorization"], "Bearer second");
    }
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].provider_account.as_str(), rows[0].tries),
        (SECOND_USER, 1)
    );
}

#[tokio::test]
async fn proactively_renewed_usage_applies_the_cap_to_the_first_turn() {
    let vendor = Vendor::start(Expiry::Proactive, 91).await;
    let rig = Rig::start(&vendor, true).await;
    let auth = codex::Auth::parse(&fs::read(rig.home.path(".codex/auth.json")).unwrap()).unwrap();
    assert!(
        auth.expires
            .is_some_and(|expires| expires <= SystemClock.now())
    );
    let started = std::time::Instant::now();
    let response = rig.turn_before_quota_deadline(&rig.key(None)).await;
    assert_eq!((rig.first_usage)(), Some(91.));
    assert_eq!(response.status(), 200);
    let _ = response.bytes().await.unwrap();
    {
        let oauth = vendor.calls.oauth.lock().unwrap();
        assert_eq!(oauth.len(), 1, "turn took {:?}", started.elapsed());
        assert_eq!(oauth[0]["refresh_reason"], "proactive_expiry");
    }
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [("ws-one".into(), "Bearer fresh-one".into())],
        "turn took {:?}",
        started.elapsed()
    );
    {
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].0["chatgpt-account-id"], "ws-two");
    }
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].provider_account.as_str(), rows[0].tries),
        (SECOND_USER, 1)
    );
}

#[tokio::test]
async fn renewing_one_seat_does_not_drop_the_other_seats_cap() {
    let vendor = Vendor::start(Expiry::Usage, 91).await;
    let rig = Rig::with_caps(&vendor, [80, 10]).await;
    let response = rig.turn_before_quota_deadline(&rig.key(None)).await;
    assert_eq!((rig.first_usage)(), Some(91.));
    let status = response.status();
    let _ = response.bytes().await.unwrap();
    let mut usage = vendor.calls.usage.lock().unwrap().clone();
    usage.sort();
    assert_eq!(
        usage,
        [
            ("ws-one".into(), "Bearer fresh-one".into()),
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-two".into(), "Bearer second".into()),
        ]
    );
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    assert_eq!(status, 429);
    rig.ledger().await;
}

#[tokio::test]
async fn renewing_one_seat_preserves_the_other_seats_cached_cap_during_an_outage() {
    let vendor = Vendor::start(Expiry::Usage, 91).await;
    let rig = Rig::with_caps(&vendor, [80, 10]).await;
    let local = rig.home.path(".codex/auth.json");
    let records = rig.home.path("logins.json");
    let local_bytes = fs::read(&local).unwrap();
    let saved_bytes = fs::read(&records).unwrap();
    let saved: Value = serde_json::from_slice(&saved_bytes).unwrap();
    fs::remove_file(&local).unwrap();
    fs::write(&records, json!([saved[1]]).to_string()).unwrap();
    rig.runtime.reload().unwrap();

    let key = rig.key(None);
    let response = rig.turn(&key, None, false).await;
    assert_eq!(response.status(), 429);
    let _ = response.bytes().await.unwrap();
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [("ws-two".into(), "Bearer second".into())]
    );
    assert!(vendor.calls.posts.lock().unwrap().is_empty());

    fs::write(&local, local_bytes).unwrap();
    fs::write(&records, saved_bytes).unwrap();
    rig.runtime.reload().unwrap();
    vendor
        .calls
        .second_usage_outage
        .store(true, Ordering::Relaxed);
    let response = rig.turn_before_quota_deadline(&key).await;
    assert_eq!((rig.first_usage)(), Some(91.));
    assert_eq!(response.status(), 429);
    let _ = response.bytes().await.unwrap();
    let mut usage = vendor.calls.usage.lock().unwrap().clone();
    usage.sort();
    assert_eq!(
        usage,
        [
            ("ws-one".into(), "Bearer fresh-one".into()),
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-two".into(), "Bearer second".into()),
            ("ws-two".into(), "Bearer second".into()),
        ]
    );
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    rig.ledger().await;
}

#[tokio::test]
async fn usage_recovery_does_not_cross_a_proxy_change() {
    for during_oauth in [false, true] {
        let vendor = Vendor::start(Expiry::Usage, 91).await;
        let rig = Rig::start(&vendor, true).await;
        let key = rig.key(None);
        let (entered, resume) = if during_oauth {
            vendor.pause_oauth()
        } else {
            RequestPause::arm(&vendor.calls.pause_usage)
        };
        let (response, ()) = tokio::join!(rig.turn(&key, None, false), async {
            timeout(Duration::from_secs(3), entered)
                .await
                .unwrap()
                .unwrap();
            let settings =
                moepie_core::gateway_settings::GatewayFile::open(rig.home.home()).unwrap();
            let previous = settings.snapshot();
            let mut changed = previous.settings.clone();
            changed.proxy = "direct".into();
            settings.replace(&previous.revision(), changed).unwrap();
            rig.runtime.reload().unwrap();
            resume.send(()).unwrap();
        });
        assert_eq!(response.status(), 503, "during OAuth: {during_oauth}");
        let _ = response.bytes().await.unwrap();
        assert_eq!(
            *vendor.calls.usage.lock().unwrap(),
            [("ws-one".into(), "Bearer stale-one".into())]
        );
        assert_eq!(
            vendor.calls.oauth.lock().unwrap().len(),
            usize::from(during_oauth)
        );
        assert!(vendor.calls.posts.lock().unwrap().is_empty());
        rig.ledger().await;
    }
}

#[tokio::test]
async fn usage_turn_never_signs_a_replacement_workspace_under_the_pinned_seat_id() {
    let vendor = Vendor::start(Expiry::Usage, 91).await;
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(Some("one"));
    let (entered, resume) = vendor.pause_oauth();
    let (response, ()) = tokio::join!(rig.turn(&key, None, false), async {
        timeout(Duration::from_secs(3), entered)
            .await
            .unwrap()
            .unwrap();
        rig.replace_home_credential("ws-replacement");
        resume.send(()).unwrap();
    });
    assert!(!response.status().is_success());
    let _ = response.bytes().await.unwrap();
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [("ws-one".into(), "Bearer stale-one".into())]
    );
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert!(vendor.calls.models.lock().unwrap().is_empty());
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    rig.ledger().await;
}

#[tokio::test]
async fn disconnect_after_output_never_replays_and_reopens_one_ledger_attempt() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    vendor.calls.hold_turn.store(true, Ordering::Relaxed);
    let rig = Rig::start(&vendor, false).await;
    let key = rig.key(Some("two"));
    let mut response = rig.turn(&key, Some("two"), true).await;
    assert_eq!(response.status(), 200);
    timeout(Duration::from_secs(10), async {
        let mut seen = Vec::new();
        while !seen
            .windows(b"response.output_text.delta".len())
            .any(|s| s == b"response.output_text.delta")
        {
            seen.extend_from_slice(&response.chunk().await.unwrap().unwrap());
            assert!(seen.len() < 8192);
        }
    })
    .await
    .unwrap();
    drop(response);
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].status, rows[0].tries), (499, 1));
    assert_eq!(rows[0].caller_key_id, key.key.id);
    assert_eq!(rows[0].provider_account, "a@example.invalid · ws-two");
    assert_eq!(vendor.calls.posts.lock().unwrap().len(), 1);
    assert!(vendor.calls.oauth.lock().unwrap().is_empty());
}

#[tokio::test]
async fn model_instructions_follow_the_checked_seat_and_empty_replaces_stale() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    let rig = Rig::start(&vendor, false).await;
    let key = rig.key(None);
    for (seat, stream) in [("one", false), ("two", true), ("one", false)] {
        let response = rig.turn(&key, Some(seat), stream).await;
        assert_eq!(response.status(), 200);
        assert!(response.text().await.unwrap().contains("ok"));
    }
    assert_eq!(vendor.calls.models.lock().unwrap().len(), 2);
    *vendor.calls.empty_models.lock().unwrap() = true;
    let path = rig.home.path(".codex/auth.json");
    let stamp = fs::metadata(&path).unwrap().modified().unwrap();
    let mut auth: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    auth["tokens"]["access_token"] = "other-one".into();
    fs::write(&path, auth.to_string()).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
    let response = rig.turn(&key, Some("one"), false).await;
    assert_eq!(response.status(), 200);
    assert!(response.text().await.unwrap().contains("ok"));

    let reads = vendor.calls.models.lock().unwrap().clone();
    assert_eq!(
        reads,
        [
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-two".into(), "Bearer second".into()),
            ("ws-one".into(), "Bearer other-one".into()),
        ]
    );
    let posts = vendor.calls.posts.lock().unwrap().clone();
    assert_eq!(posts.len(), 4);
    let reader = moepie_gateway::body::Reader::new(Room::new(1 << 20, 4 << 20), 1 << 20);
    for ((mut headers, wire), expected) in posts.into_iter().zip([
        Some("fixture for ws-one"),
        Some("fixture for ws-two"),
        Some("fixture for ws-one"),
        Some(moepie_gateway::codex::host::GENERIC_PROMPT),
    ]) {
        let body = reader
            .read(&mut headers, axum::body::Body::from(wire))
            .await
            .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["instructions"].as_str(), expected);
    }
    let key = rig.key(Some("two"));
    let at = rig.control.address().unwrap();
    for path in ["/v1/codex/models", MODELS] {
        let response = rig
            .client
            .get(format!("http://{at}{path}"))
            .header("x-magpie-page-port", "1")
            .bearer_auth(key.secret())
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 200, "{path}");
        let body: Value = response.json().await.unwrap();
        let row = body["models"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["slug"] == format!("codex/{MODEL}"))
            .unwrap();
        assert_eq!(
            row["base_instructions"],
            moepie_gateway::codex::host::GENERIC_PROMPT,
            "{path}"
        );
        assert!(!body.to_string().contains("fixture for ws-"), "{path}");
    }
    assert_eq!(vendor.calls.models.lock().unwrap().len(), 3);
    assert_eq!(rig.ledger().await.len(), 4);
}

#[tokio::test]
async fn usage_already_over_cap_keeps_the_first_turn_off_that_seat() {
    let vendor = Vendor::start(Expiry::None, 91).await;
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(None);
    let response = rig.turn(&key, None, false).await;
    assert_eq!(response.status(), 200);
    assert!(response.text().await.unwrap().contains("ok"));
    {
        let reads = vendor.calls.usage.lock().unwrap();
        assert_eq!(reads.len(), 1);
        assert_eq!(reads[0].0, "ws-one");
        let posts = vendor.calls.posts.lock().unwrap();
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].0["chatgpt-account-id"], "ws-two");
        assert!(posts[0].0["authorization"] == "Bearer second");
    }
    assert!(vendor.calls.oauth.lock().unwrap().is_empty());
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].provider_account, "a@example.invalid · ws-two");
    assert_eq!(rows[0].tries, 1);
}
