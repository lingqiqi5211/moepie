//! Real HTTP through routes, planning and admission. All peers bind port zero.
use axum::{
    Router,
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use moepie_core::{
    clock::{Clock, SystemClock},
    providers::{GatewayConfig, ProviderSettings},
    routes::groups,
    usage::{Ledger, SqliteLedger},
};
use moepie_gateway::{Gateway, Services, live::Frame};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    future::IntoFuture,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};

#[path = "run/account.rs"]
mod account;
#[path = "run/cases.rs"]
mod cases;
#[path = "run/codex_list.rs"]
mod codex_list;
#[path = "run/continuing.rs"]
mod continuing;
#[path = "run/counts.rs"]
mod counts;
#[path = "run/credentials.rs"]
mod credentials;
#[path = "run/decision.rs"]
mod decision;
#[path = "run/deferred.rs"]
mod deferred;
#[path = "run/disclosure.rs"]
mod disclosure;
#[path = "run/edges.rs"]
mod edges;
#[path = "run/first_error.rs"]
mod first_error;
#[path = "run/images.rs"]
mod images;
#[path = "support/keyed.rs"]
mod keyed;
#[path = "run/ledger.rs"]
mod ledger;
#[path = "run/limits.rs"]
mod limits;
#[path = "run/locks.rs"]
mod locks;
#[path = "run/memory.rs"]
mod memory;
#[path = "run/names.rs"]
mod names;
#[path = "run/offline.rs"]
mod offline;
#[path = "run/parity.rs"]
mod parity;
#[path = "run/passing.rs"]
mod passing;
#[path = "run/patience.rs"]
mod patience;
#[path = "run/peer.rs"]
mod peer;
#[path = "run/reset.rs"]
mod reset;
#[path = "run/review.rs"]
mod review;
#[path = "run/runtime.rs"]
mod runtime;
#[path = "run/shutdown.rs"]
mod shutdown;
#[path = "run/tls.rs"]
mod tls;
#[path = "run/unlisted.rs"]
mod unlisted;
#[path = "run/waiting.rs"]
mod waiting;

// A real loopback socket may need another trip through the OS. Keep Tokio
// from advancing to the next deadline while the reactor is idle. The real
// watchdog also bounds a broken test that never delivers its next chunk.
struct Frozen(std::sync::mpsc::Sender<()>);
fn frozen() -> Frozen {
    let (release, gate) = std::sync::mpsc::channel();
    tokio::task::spawn_blocking(move || gate.recv_timeout(Duration::from_secs(5)));
    tokio::time::pause();
    Frozen(release)
}
impl Drop for Frozen {
    fn drop(&mut self) {
        tokio::time::resume();
        if !std::thread::panicking() {
            self.0.send(()).expect("loopback stalled on a frozen clock");
        }
    }
}

#[path = "run/pin.rs"]
mod pin;

type Step = (u16, &'static str);
const OK: Step = (
    200,
    r#"{"id":"answer","model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":8,"completion_tokens":2}}"#,
);
const BUSY: Step = (503, "We're experiencing high demand right now");
const QUOTA: Step = (429, "quota exceeded");
const FILTER: Step = (
    400,
    r#"{"error":{"code":"content_filter","message":"filtered"}}"#,
);
const PROMPT: Step = (400, "illegal api invocation");
const REGION: Step = (403, "user location is not supported for the API use");
const PROTECT: Step = (502, "response protection is unavailable");
const DENY: Step = (403, "forbidden");
const MISS: Step = (400, "该模型不支持当前令牌计划");
const CHAT: &str = "/v1/chat/completions";
fn request(model: &str) -> Value {
    json!({"model":model,"messages":[{"role":"user","content":"say hi"}]})
}
async fn listen(app: Router) -> (String, JoinHandle<std::io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    assert!(!matches!(
        listener.local_addr().unwrap().port(),
        3425 | 3430
    ));
    let base = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .into_future(),
    );
    (base, task)
}
fn reply((code, text): Step) -> Response {
    if code == 6 {
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(
                futures_util::stream::once(async {
                    Ok::<_, std::io::Error>("data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking now\"}}]}\n\n")
                }).chain(futures_util::stream::pending()),
            ))
            .unwrap();
    }
    if code == 4 {
        let data = format!(
            r#"{{"choices":[{{"message":{{"content":"{}"#,
            "x".repeat(70_000)
        );
        return Response::builder()
            .header("content-type", "application/json")
            .body(Body::from_stream(
                futures_util::stream::once(async move { Ok::<_, std::io::Error>(data) })
                    .chain(futures_util::stream::pending()),
            ))
            .unwrap();
    }
    if code == 3 {
        return axum::Json(
            json!({"error":{"message":"b1 ".to_owned() + &"privateXYZ".repeat(9000)}}),
        )
        .into_response();
    }
    if code == 0 {
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(
                futures_util::stream::once(async {
                    Ok::<_, std::io::Error>(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n",
                    )
                })
                .chain(futures_util::stream::pending()),
            ))
            .unwrap();
    }
    let mime = if text.starts_with("data:") {
        "text/event-stream"
    } else {
        "application/json"
    };
    let body = if text == "long promo" {
        let message = format!(
            "quota ‘today’  … \"ok\" — {} {}",
            "v".repeat(460),
            "x".repeat(200)
        );
        json!({"error":{"message":message}}).to_string()
    } else if text == "empty gateway failure" {
        String::new()
    } else if code >= 400 && !text.starts_with('{') {
        json!({"error":{"message":text}}).to_string()
    } else {
        text.into()
    };
    let mut r = (
        StatusCode::from_u16(code).unwrap(),
        [
            ("content-type", mime),
            ("x-magpie-refused-internal", "private"),
        ],
        body,
    )
        .into_response();
    apply_reply_headers(&mut r, (code, text));
    r
}

fn apply_reply_headers(r: &mut Response, (code, text): Step) {
    // A normal upstream cannot opt into the plugin's private fallback signal.
    match text {
        "shape marker" => r.headers_mut().insert("x-magpie-shape-told", 1.into()),
        "plugin marker" => r.headers_mut().insert("x-magpie-shape-refused", 1.into()),
        _ => None,
    };
    // The 0.1.17 fallback fixture sends a bare rate limit without a reset.
    if code == 503 && matches!(text, "back later" | "hidden provider a/m refused a1") {
        r.headers_mut().insert("retry-after", 230.into());
    }
    if code == 503 && (text == "busy for nine" || text.contains("paid wait")) {
        r.headers_mut().insert("retry-after", 9.into());
    }
    if text.contains("ignored peer reset") {
        r.headers_mut()
            .insert("x-magpie-resets-at", 4_070_908_800_u64.into());
    }
    if text.contains("ignored reset") {
        r.headers_mut()
            .insert("x-ratelimit-reset-requests", "120s".parse().unwrap());
    }
    if text.contains("ignored wait seconds") {
        r.headers_mut().insert("retry-after", 120.into());
    }
    if text.contains("ignored wait millis") {
        r.headers_mut().insert("retry-after-ms", 120000.into());
    }
    if text == "overloaded for thirty" {
        r.headers_mut().insert("retry-after", 30.into());
    }
    if text.contains("peer supplies quota headers") {
        r.headers_mut().insert("x-codex-usage", 1.into());
    }
    if text == "short rate limit" {
        r.headers_mut().insert("retry-after", 2.into());
    } else if text == "quota in milliseconds" {
        r.headers_mut().insert("retry-after-ms", 420_000.into());
    } else if text == "quota for two hours" {
        r.headers_mut().insert("retry-after-ms", 7_200_000.into());
    } else if text == "quota by date" {
        r.headers_mut().insert(
            "retry-after",
            "Thu, 01 Jan 2099 00:00:00 GMT".parse().unwrap(),
        );
    } else if code == 429 && !matches!(text, "slow down" | "quota with no reset") {
        r.headers_mut().insert("retry-after", 18000.into());
    }
}

async fn scripted_reply(step: Step, channels: Arc<tokio::sync::Barrier>) -> Response {
    if step.0 == 10 {
        tokio::time::advance(Duration::from_millis(5250)).await;
        return reply((503, step.1));
    }
    if step.0 == 12 {
        return Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(
                futures_util::stream::once(async move { Ok::<_, std::io::Error>(step.1) })
                    .chain(futures_util::stream::pending()),
            ))
            .unwrap();
    }
    if step.0 == 11 {
        channels.wait().await;
        return reply((404, "no available channel"));
    }
    if step.0 == 8 {
        // Before the first comment, but 2 + 239 exceeds the Responses quiet limit.
        tokio::time::advance(Duration::from_secs(2)).await;
        let mut response = reply((503, "back later"));
        response.headers_mut().insert("retry-after", 239.into());
        return response;
    }
    if step.0 == 9 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        return reply(MISS);
    }
    if step.0 == 7 {
        tokio::time::sleep(Duration::from_secs(1)).await;
        return reply(QUOTA);
    }
    if step.0 == 5 {
        tokio::time::advance(Duration::from_secs(5)).await;
        return reply((503, "busy for nine"));
    }
    if step.0 == 2 {
        return memory::large_reply();
    }
    if step.0 == 1 {
        let timer = tokio::spawn(async {
            let _clock = frozen();
            // Advance only this attempt. A cancelled peer may outlive
            // the response and must not leave the next call paused.
            tokio::time::advance(Duration::from_millis(1100)).await;
        });
        timer.await.unwrap();
        return reply(OK);
    }
    reply(step)
}

type RecordedRequests = Arc<Mutex<Vec<(String, Value)>>>;

struct Rig {
    url: String,
    client: reqwest::Client,
    gateway: Gateway,
    frame: Arc<Frame>,
    seen: RecordedRequests,
    sockets: moepie_gateway::Sockets,
    tasks: Vec<JoinHandle<std::io::Result<()>>>,
    home: TestSandbox,
}
impl Drop for Rig {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}
impl Rig {
    async fn new(steps: &[Step]) -> Self {
        Self::configured(steps, |_| {}, false).await
    }
    async fn configured(
        steps: &[Step],
        edit: impl FnOnce(&mut [ProviderSettings]),
        disk: bool,
    ) -> Self {
        Self::custom(steps, edit, disk, |_| {}).await
    }
    async fn custom(
        steps: &[Step],
        edit: impl FnOnce(&mut [ProviderSettings]),
        disk: bool,
        settings: impl FnOnce(&mut moepie_gateway::live::GatewaySettings),
    ) -> Self {
        Self::with_network(steps, edit, disk, settings, None).await
    }
    async fn with_network(
        steps: &[Step],
        edit: impl FnOnce(&mut [ProviderSettings]),
        disk: bool,
        settings: impl FnOnce(&mut moepie_gateway::live::GatewaySettings),
        network: Option<Arc<dyn moepie_gateway::live::Network>>,
    ) -> Self {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let steps = Arc::new(Mutex::new(VecDeque::from(steps.to_vec())));
        let channels = Arc::new(tokio::sync::Barrier::new(2));
        let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap, body: Bytes| {
            assert!(headers.keys().all(|k| !k.as_str().starts_with("x-magpie-")));
            assert!(!headers.contains_key("x-moepie-trail"));
            let key = headers
                .get("authorization")
                .or_else(|| headers.get("x-api-key"))
                .or_else(|| headers.get("x-goog-api-key"))
                .and_then(|h| h.to_str().ok())
                .unwrap_or_default()
                .trim_start_matches("Bearer ")
                .to_owned();
            if body.windows(12).any(|w| w == b"\"exact_blob\"") {
                assert!(String::from_utf8_lossy(&body).contains("12345678901234567890123"));
            }
            let mut input: Value = serde_json::from_slice(&body).unwrap();
            if input["model"] == "deepseek-test" {
                input["fixture_path"] = uri.path().into();
            }
            if let Some(v) = headers.get("x-count-proof") {
                input["fixture_header"] = v.to_str().unwrap().into();
            }
            sink.lock().unwrap().push((key, input));
            let step = steps.lock().unwrap().pop_front().unwrap_or(OK);
            scripted_reply(step, channels.clone())
        });
        let (base, peer) = listen(app).await;
        let mut frame = Self::frame(&base, edit);
        let generation = Arc::get_mut(&mut frame).unwrap();
        if network.is_some() {
            generation.network = network;
        }
        settings(Arc::make_mut(
            &mut Arc::get_mut(&mut generation.generation).unwrap().settings,
        ));
        let logins = matches!(
            frame.generation.providers.providers[0].name.as_str(),
            "logins" | "cap-after-first" | "login-after-first" | "mixed-logins"
        );
        let home = TestSandbox::new();
        let mut services = if disk {
            Services::open(home.home(), frame.clone(), Arc::new(SystemClock))
                .await
                .unwrap()
        } else {
            Services::memory(Arc::new(SystemClock))
        };
        services.clock = Arc::new(patience::Clock::new());
        if logins {
            services.accounts = Some(Arc::new(cases::Logins::default()));
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap();
        let fixed = frame.clone();
        let sockets = moepie_gateway::Sockets::default();
        let gateway = Gateway::listen(
            move || fixed.clone(),
            sockets.clone(),
            client.clone(),
            services,
        );
        let (url, server) = listen(moepie_gateway::routes(gateway.clone())).await;
        Self {
            url,
            client,
            gateway,
            frame,
            seen,
            sockets,
            tasks: vec![peer, server],
            home,
        }
    }
    fn frame(base: &str, edit: impl FnOnce(&mut [ProviderSettings])) -> Arc<Frame> {
        Self::frame_with(base, edit, |_| {})
    }
    fn frame_with(
        base: &str,
        edit: impl FnOnce(&mut [ProviderSettings]),
        prefs_edit: impl FnOnce(&mut moepie_core::catalog::Preferences),
    ) -> Arc<Frame> {
        let mut config = GatewayConfig::default();
        for id in ["a", "b"] {
            let mut p = ProviderSettings::new(id);
            p.models = vec!["m".into(), "n".into()];
            p.endpoints.chat = Some(format!("{base}/v1"));
            p.routing.insert(
                "routing".into(),
                serde_json::value::to_raw_value("order").unwrap(),
            );
            p.add_key(&format!("{id}1"), None).unwrap();
            if id == "a" {
                p.add_key("a2", None).unwrap();
            }
            config.providers.providers.push(p);
        }
        edit(&mut config.providers.providers);
        let left_probe = config.providers.providers[0].name == "pin-left-probe";
        if left_probe {
            let mut c = ProviderSettings::new("c");
            c.models.push("other".into());
            c.endpoints.chat = Some(format!("{base}/v1"));
            c.add_key("c1", None).unwrap();
            config.providers.providers.push(c);
        }
        let frame = Frame::explicit(config);
        let mut g = Arc::try_unwrap(frame.generation).ok().unwrap();
        let mut prefs = moepie_core::catalog::Preferences {
            model_apis: [("b/n".into(), moepie_protocol::Protocol::Responses)].into(),
            model_efforts: [
                ("b/gemini-3-pro".into(), vec!["low".into(), "high".into()]),
                ("b/m".into(), vec!["low".into(), "high".into()]),
                ("b/n".into(), vec!["medium".into(), "high".into()]),
                (
                    "b/off".into(),
                    vec!["none".into(), "low".into(), "high".into()],
                ),
            ]
            .into(),
            ..Default::default()
        };
        prefs_edit(&mut prefs);
        if !prefs.disabled_models.is_empty() {
            Arc::make_mut(&mut g.settings).preferences = prefs.clone();
        }
        let metadata = moepie_core::catalog::Metadata::parse(
            br#"{"a":{"models":{"n":{"limit":{"context":2048}}}},"b":{"models":{"m":{"limit":{"context":65536}}}}}"#,
            None,
        ).unwrap();
        let live = moepie_core::catalog::Live {
            models: vec![moepie_core::catalog::Model {
                id: "n".into(),
                context: 2048,
                image_input: Some(false),
                ..Default::default()
            }],
            ..Default::default()
        };
        let (catalog, metadata) = moepie_core::catalog::Snapshot::build_shared(
            &g.providers,
            &prefs,
            metadata,
            &[("a".into(), live)].into(),
            SystemClock.now(),
        )
        .unwrap();
        g.catalog = Arc::new(catalog);
        let input = groups::Inputs {
            catalog: g.catalog.clone(),
            providers: g.providers.clone(),
            preferences: Arc::new(prefs),
            metadata,
            now: SystemClock.now(),
            defaults: Default::default(),
        };
        let config = serde_json::from_value(
            json!({"groups":[
                {"id":"team","routing":"order","members":["a/m","b/m","a/n"]},
                {"id":"class","routing":"order","members":["a/m","b/m"],"classifier":"a/n","rules":[{"intent":"write code","use":"b/m","useEffort":"high"}]},
                {"id":"keep","routing":"order","members":["a/m","b/m"],"affinity":"session"},
                {"id":"summary","routing":"order","affinity":"session","members":["a/m","b/m"],"rules":[{"compact":true,"use":"b/m"}]},
                {"id":"strict","routing":"order","affinity":"strict","members":["a/m","b/m"]},
                {"id":"room","routing":"order","members":["a/n","b/m"]},
                {"id":"no-wait","routing":"order","members":["a/n","b/m"],"patience":-1},
                {"id":"ruled","routing":"order","members":["b/m","a/m"],"rules":[{"tokens":1,"use":"b/m","useEffort":"high"}]},
                {"id":"fit","routing":"order","members":["b/m:xhigh","a/m"]},
                {"id":"fixed","routing":"order","members":["b/m:low","a/m"],"rules":[{"tokens":1,"use":"b/m","useEffort":"high"}]},
                {"id":"rotate","routing":"rotate","members":["a/m","b/m"]},
                {"id":"mates","routing":"order","members":["a/gemini-3-flash:high","b/m","b/gemini-3-flash:high"]},
                {"id":"slow","routing":"order","members":["a/m","b/m"],"firstToken":1}
            ]}),
        )
        .unwrap();
        let config = if left_probe {
            serde_json::from_value(json!({"groups":[{"id":"left-probe","routing":"order","members":["a/n","b/m","c/other"]}]})).unwrap()
        } else {
            config
        };
        g.groups = Arc::new(groups::Snapshot::build(input, config));
        Arc::new(Frame::new(
            Arc::new(g),
            Some(Arc::new(moepie_server::outbound::Clients::with_proxies(
                "",
                Default::default(),
            ))),
        ))
    }
    async fn post(&self, path: &str, body: Value) -> reqwest::Response {
        let r = self
            .client
            .post(format!("{}{path}", self.url))
            .header("x-magpie-private", "hidden")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert!(r.headers().keys().all(|k| {
            !k.as_str().starts_with("x-magpie-")
                || matches!(k.as_str(), "x-magpie-provider" | "x-magpie-model")
                || r.status() == 429 && k == "x-magpie-limit-reset"
        }));
        r
    }
    fn keys(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(k, _)| k.clone())
            .collect()
    }
    fn idle(&self) {
        assert_eq!(self.gateway.trace().busy().requests, 0);
        assert_eq!(self.gateway.services().affinity.opening_count(), 0);
        assert!(
            self.gateway
                .admission()
                .lanes()
                .values()
                .all(|l| l.busy == 0 && l.waiting == 0)
        );
    }
    fn resting(&self, at: usize) -> bool {
        let p = self.frame.generation.providers.get("a").unwrap();
        let key = format!("a#{}", p.keys[at].id);
        self.gateway.services().with(|t, _| {
            t.active(
                moepie_core::outage::Target {
                    key: &key,
                    model: "m",
                    ..Default::default()
                },
                SystemClock.now(),
            )
            .is_some()
        })
    }
}
#[tokio::test]
async fn last_chat_lane_discards_oversized_errors_without_leaking_the_key() {
    let r = Rig::new(&[(3, "")]).await;
    let response = r.post(CHAT, request("b/m")).await;
    assert_eq!(response.status(), 502);
    let body = response.json::<Value>().await.unwrap();
    assert_eq!(
        body["error"]["message"],
        "b: provider response exceeds the size limit"
    );
    assert_eq!(r.keys(), ["b1"]);
    r.idle();
}

#[tokio::test]
async fn safety_prompt_protection_region_and_context_order() {
    for (bad, keys) in [
        (FILTER, vec!["a1", "a2"]),
        (PROMPT, vec!["a1", "b1"]),
        (PROTECT, vec!["a1", "b1"]),
        (REGION, vec!["a1", "a2"]),
        ((413, "too large"), vec!["a1", "b1"]),
        ((400, "prompt is too long"), vec!["a1", "b1"]),
    ] {
        let r = Rig::new(&[bad, OK]).await;
        let v = r
            .post(CHAT, request("team"))
            .await
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(v["model"], "team", "{bad:?} {v} {:?}", r.keys());
        assert_eq!(r.keys(), keys, "{bad:?}");
        assert!(!r.resting(0));
        r.idle();
    }
}
#[tokio::test]
async fn alike_forbidden_undo_and_two_keys() {
    let r = Rig::new(&[DENY, DENY, OK]).await;
    let v = r
        .post(CHAT, request("team"))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(v["model"], "team", "{v} {:?}", r.keys());
    assert_eq!(r.keys(), ["a1", "a2", "b1"]);
    assert!(!r.resting(0) && !r.resting(1));
    let r = Rig::new(&[MISS, OK]).await;
    let v = r
        .post(CHAT, request("a/m"))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(v["model"], "a/m", "{v}");
    assert_eq!(r.keys(), ["a1", "a2"]);
}
#[tokio::test]
async fn held_tails_delay_far_reset_and_exhaustion() {
    let far = (429, "weekly quota exceeded, resets in 5 hours");
    let r = Rig::configured(&[far, far], |_| {}, true).await;
    for _ in 0..2 {
        let response = r.post(CHAT, request("a/m")).await;
        assert_eq!(response.status(), 429);
        assert!(
            response.headers()["retry-after"]
                .to_str()
                .unwrap()
                .parse::<u64>()
                .unwrap()
                >= 17999,
            "{:?} {:?}",
            response.headers(),
            r.keys()
        );
        let body = response.text().await.unwrap();
        assert!(!body.contains("a#") && !body.contains("\"left\""));
        assert_eq!(r.keys(), ["a1", "a2"]);
        assert!(r.resting(0) && r.resting(1));
        r.idle();
    }
    r.gateway.services().shutdown().await.unwrap();
    let ledger = SqliteLedger::open(r.home.home()).unwrap();
    let held = ledger.request(2).unwrap().unwrap().record;
    assert_eq!((held.status, held.tries), (429, 0));
    assert!(held.attempts.is_empty());
    ledger.close().unwrap();
}
#[tokio::test]
async fn overload_is_bounded_and_preserves_earlier_error() {
    let r = Rig::new(&[BUSY, QUOTA]).await;
    let response = r.post(CHAT, request("a/m")).await;
    assert_eq!(response.status(), 503);
    assert!(response.text().await.unwrap().contains("high demand"));
    assert_eq!(r.keys(), ["a1", "a2"]);
    r.idle();
}
#[tokio::test]
async fn disconnect_releases_a_quiet_stream_without_rest() {
    let r = Rig::new(&[(0, "")]).await;
    let mut body = request("a/m");
    body["stream"] = true.into();
    let mut reply = r.post(CHAT, body).await;
    assert!(String::from_utf8_lossy(&reply.chunk().await.unwrap().unwrap()).contains("hello"));
    assert_eq!(r.gateway.trace().busy().requests, 1);
    drop(reply);
    tokio::time::timeout(Duration::from_secs(5), async {
        while r.gateway.trace().busy().requests > 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    r.idle();
    assert!(!r.resting(0));
    let route = cases::route(&r);
    assert_eq!(route.result.status, 499);
    assert_eq!(
        route.result.fail,
        Some(moepie_gateway::trace::Failure::Gone)
    );
    assert_eq!(route.tries.len(), 1);
    assert!(!route.tries[0].result.rested);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fifty_requests_settle_then_shutdown() {
    let r = Rig::configured(
        &[],
        |p| {
            p[0].billing.insert(
                "budgets".into(),
                serde_json::value::to_raw_value(&json!([{"period":"day","usd":1000}])).unwrap(),
            );
            p[0].routing.insert(
                "maxConcurrency".into(),
                serde_json::value::to_raw_value(&50).unwrap(),
            );
        },
        true,
    )
    .await;
    let calls = (0..50).map(|_| async {
        let v = r
            .post(CHAT, request("a/m"))
            .await
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(v["model"], "a/m", "{v}");
    });
    let results = futures_util::future::join_all(calls).await;
    assert_eq!(results.len(), 50);
    r.idle();
    assert_eq!(r.keys().len(), 50);
    // A completed client body can still have a settlement on the budget worker.
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let totals = db.totals(&Default::default()).unwrap();
    assert_eq!(
        (totals.requests, totals.input, totals.output),
        (50, 400, 100)
    );
    let limits =
        moepie_core::budget::Limits::read(Ok(br#"[{"period":"day","cost":1000}]"#)).unwrap();
    let l = moepie_core::budget::Limiter::new(&db).unwrap();
    let s = l
        .status(
            moepie_core::budget::Account {
                scope: moepie_core::budget::Scope::Provider,
                id: "a",
                limits: &limits,
            },
            SystemClock.now(),
            &moepie_core::clock::TimeZone::UTC,
        )
        .unwrap();
    assert_eq!((s[0].in_flight, s[0].reserved), (0, 0));
    drop(l);
    db.close().unwrap();
}
