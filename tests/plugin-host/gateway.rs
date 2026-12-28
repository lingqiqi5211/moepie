//! Real loopback HTTP, two seats on one plugin and distinct Bun loaders on the others.
use super::*;
use futures_util::future::BoxFuture;
use moepie_core::{
    plugins::{
        Host, Init, Plugin, Snapshot, environment::Environment, listed::Listed,
        projection::Projection,
    },
    usage::{Ledger, SqliteLedger},
};
use moepie_gateway::{
    body::{Reader, room::Room},
    guard::{Guard, Policy},
    live::{Network, NetworkError},
};
use std::{
    fs,
    sync::{
        RwLock,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::time::{Instant, timeout};

#[path = "codex_listing.rs"]
mod codex_listing;
#[path = "outage.rs"]
mod outage;

#[derive(Default)]
struct Native(AtomicUsize);
impl Network for Native {
    fn retire(&self, _: &reqwest::Url, _: Option<&str>) {}
    fn send_until<'a>(
        &'a self,
        request: reqwest::Request,
        _: Option<&'a str>,
        _: Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        assert_eq!(request.url().host_str(), Some("ordinary.example"));
        let (status, body) = if request.url().path().ends_with("/count_tokens") {
            (200, r#"{"input_tokens":333}"#)
        } else {
            (
                400,
                r#"{"error":{"code":"content_filter","message":"filtered"},"usage":{"prompt_tokens":9,"completion_tokens":1}}"#,
            )
        };
        Box::pin(async move {
            Ok(axum::http::Response::builder()
                .status(status)
                .header("content-type", "application/json")
                .body(reqwest::Body::from(body))
                .unwrap()
                .into())
        })
    }
}

fn init(s: &TestSandbox, version: u32) -> Init {
    let plugins = ["fixture", "counter", "kiro"]
        .into_iter()
        .map(|id| {
            let path = s.path(&format!("{id}.ts"));
            fs::write(&path, include_bytes!("gateway.ts")).unwrap();
            Plugin {
                spec: id.into(),
                target: path.to_string_lossy().into_owned(),
                options: Some(serde_json::from_value(json!({"id":id, "version":version})).unwrap()),
            }
        })
        .collect();
    Init {
        plugins,
        directory: s.home().to_string_lossy().into_owned(),
        config: Default::default(),
        prefer: Default::default(),
        provider_options: Default::default(),
        serial: false,
        heavy_mb: 0,
        gateway: None,
    }
}
fn host(s: &TestSandbox) -> Host {
    let env = Environment {
        root: s.path("data"),
        cache: s.path("cache"),
        vars: s.environment(),
    };
    let bun = std::env::var_os("MOEPIE_TEST_BUN").unwrap_or_else(|| "bun".into());
    let launch = env
        .launch(
            bun.into(),
            Arc::new(|line| assert!(!line.contains("synthetic-"))),
        )
        .unwrap();
    fs::write(
        s.path("data/plugin-auth.json"),
        json!({
            "fixture":{"type":"api","accountId":"left","key":"synthetic-fixture-left"},
            "fixture#b":{"type":"api","accountId":"right","key":"synthetic-fixture-right"},
            "counter":{"type":"api","accountId":"words","key":"synthetic-counter-words"},
            "kiro":{"type":"api","accountId":"estimate","key":"synthetic-kiro-estimate"}
        })
        .to_string(),
    )
    .unwrap();
    Host::new(launch, init(s, 1))
}

async fn frame(
    s: &TestSandbox,
    host: &Host,
    native: Arc<Native>,
    serial: u32,
) -> (Arc<Frame>, Arc<Snapshot>) {
    let init = init(s, serial);
    let mut listing = Listed::new(&s.path("data"), &init);
    host.reload(init).await.unwrap();
    assert!(listing.start(
        host,
        Default::default(),
        Some(Instant::now() + Duration::from_secs(15))
    ));
    let published = listing.finish().await.unwrap();
    let snapshot = published.serving("fixture").unwrap().0.clone();
    let mut config = GatewayConfig::default();
    let mut p = ProviderSettings::new("ordinary");
    p.models.push("m".into());
    p.endpoints.anthropic = Some("https://ordinary.example".into());
    p.endpoints.chat = Some("https://ordinary.example/v1".into());
    p.add_key("only-for-tests", None).unwrap();
    config.providers.providers.push(p);
    let mut fixture = ProviderSettings::new("fixture");
    fixture.account_only = true;
    fixture.accounts =
        serde_json::from_value(json!({"accountNames":{"left":"Left seat","right":"Right seat"}}))
            .unwrap();
    config.providers.providers.push(fixture);
    let mut g = Arc::try_unwrap(Frame::explicit(config).generation)
        .ok()
        .unwrap();
    g.serial = u64::from(serial);
    let mut live = Default::default();
    let now = SystemClock.now();
    let plugins = Projection::build(
        published,
        (s.home(), Arc::new(SystemClock), now),
        &mut g.providers,
        &mut live,
        None,
    );
    let (catalog, metadata) = catalog::Snapshot::build_shared(
        &g.providers,
        &g.settings.preferences,
        Default::default(),
        &live,
        now,
    )
    .unwrap();
    g.catalog = Arc::new(catalog);
    let inputs = groups::Inputs {
        catalog: g.catalog.clone(),
        providers: g.providers.clone(),
        metadata,
        now,
        preferences: Default::default(),
        defaults: Default::default(),
    };
    let groups = serde_json::from_value(json!({"groups":[
        {"id":"mixed","routing":"order","members":["fixture/left","ordinary/m"]},
        {"id":"paid","routing":"order","members":["ordinary/m","fixture/right"]},
        {"id":"plugin-advice","routing":"order","members":["fixture/left","fixture/right"]},
        {"id":"estimate-only","routing":"order","members":["kiro-plugin/estimate","counter/words"]}
    ]}))
    .unwrap();
    g.groups = Arc::new(groups::Snapshot::build_with_accounts(
        inputs,
        groups,
        &plugins.providers().map(str::to_owned).collect(),
    ));
    let mut frame = Frame::new(Arc::new(g), Some(native));
    frame.plugins = Some(plugins);
    (Arc::new(frame), snapshot)
}

struct Rig {
    s: TestSandbox,
    host: Host,
    snap: Arc<Snapshot>,
    native: Arc<Native>,
    room: Arc<Room>,
    frame: Arc<RwLock<Arc<Frame>>>,
    g: Gateway,
    base: String,
    token: String,
    task: JoinHandle<std::io::Result<()>>,
}
impl Rig {
    async fn new() -> Self {
        let s = TestSandbox::new();
        let host = host(&s);
        let native = Arc::new(Native::default());
        let (first, snap) = frame(&s, &host, native.clone(), 1).await;
        let mut services = Services::open(s.home(), first.clone(), Arc::new(SystemClock))
            .await
            .unwrap();
        services.accounts = Some(Arc::new(HostAccounts));
        let frame = Arc::new(RwLock::new(first));
        let slot = frame.clone();
        let g = Gateway::listen(
            move || slot.read().unwrap().clone(),
            Default::default(),
            client(),
            services,
        );
        let room = Room::new(1 << 20, 1 << 20);
        let keys = KeyStore::create(&s.path("keys.json")).unwrap();
        let key = keys.add("client", NewKey::Generated).unwrap();
        keyed::edit(&keys, &key, Edit::Quotas(true), SystemClock.now());
        let guard = Guard {
            policy: Arc::new(Policy::new(None, "")),
            keys,
            throttle: Default::default(),
            clock: g.services().clock.clone(),
        };
        let app = moepie_gateway::guarded_routes(
            g.clone(),
            Reader::catalog(room.clone()),
            Router::new(),
            tokio::sync::watch::channel(guard).1,
        );
        let (base, task) = listen(app).await;
        Self {
            s,
            host,
            snap,
            native,
            room,
            frame,
            g,
            base,
            token: key.secret().to_owned(),
            task,
        }
    }
    fn post(&self, model: &str, stream: bool) -> reqwest::RequestBuilder {
        client().post(format!("{}/v1/chat/completions", self.base)).header("x-api-key",&self.token)
            .json(&json!({"model":model,"stream":stream,"messages":[{"role":"user","content":"hello"}]}))
    }
    async fn get(&self, path: &str) -> Vec<Value> {
        let r = client()
            .get(format!("{}/v1/{path}", self.base))
            .header("x-api-key", &self.token)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        r.json::<Value>().await.unwrap()["data"]
            .as_array()
            .unwrap()
            .clone()
    }
    async fn count(&self, model: &str) -> reqwest::Response {
        client()
            .post(format!("{}/v1/messages/count_tokens", self.base))
            .header("x-api-key", &self.token)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({"model":model,"messages":[{"role":"user","content":"hello"}]}))
            .send()
            .await
            .unwrap()
    }
    async fn close(self) -> Vec<moepie_core::usage::Record> {
        self.task.abort();
        self.g.services().shutdown().await.unwrap();
        self.host.shutdown().await.unwrap();
        assert!(!self.s.path("logins.json").exists());
        let db = SqliteLedger::open(self.s.home()).unwrap();
        let page = db
            .requests(&Default::default(), &Default::default())
            .unwrap();
        db.close().unwrap();
        page.items.into_iter().map(|row| row.record).collect()
    }
}

async fn answer(request: reqwest::RequestBuilder) -> String {
    let reply = request.send().await.unwrap();
    let status = reply.status();
    let body = reply.text().await.unwrap();
    assert!(!body.contains("synthetic-"));
    assert_eq!(status, 200, "{body}");
    serde_json::from_str::<Value>(&body).unwrap()["choices"][0]["message"]["content"]
        .as_str()
        .unwrap()
        .into()
}
fn load(snapshot: &Snapshot, id: &str, name: &str) -> Option<f64> {
    snapshot
        .loads
        .read()
        .unwrap()
        .fresh(Instant::now())
        .find(|(p, _, k, _)| *p == id && *k == name)
        .map(|(_, _, _, v)| v)
}

#[tokio::test]
async fn trusted_plugin_advice_switches_to_a_compatible_seat_without_forwarding_hints() {
    let r = Rig::new().await;
    let ask = |model: &str, content: &str| {
        r.post(model, false).json(&json!({
            "model":model, "messages":[{"role":"user", "content":content}]
        }))
    };
    for content in ["fixture-shape-400", "fixture-shape-422"] {
        assert_eq!(
            answer(ask("group/plugin-advice", content)).await,
            "fixture-right-1"
        );
    }
    let plain = ask("group/plugin-advice", "fixture-declined-unmarked")
        .send()
        .await
        .unwrap();
    assert_eq!(plain.status(), 400);
    assert!(plain.text().await.unwrap().contains("fixture declined"));
    let last = ask("fixture/left", "fixture-shape-400")
        .send()
        .await
        .unwrap();
    assert_eq!(last.status(), 400);
    for key in [
        "x-magpie-shape-refused",
        "x-magpie-shape-told",
        "x-magpie-sign-in",
    ] {
        assert!(!last.headers().contains_key(key));
    }
    assert_eq!(
        answer(ask("fixture/left", "normal")).await,
        "fixture-left-1"
    );
    assert_eq!(
        answer(ask("group/plugin-advice", "fixture-sign-in-kept")).await,
        "fixture-right-1"
    );
    let rows = r.close().await;
    assert_eq!(rows.len(), 6);
    assert_eq!(
        rows.iter()
            .filter(|r| r.status == 400 && r.tries == 1)
            .count(),
        2
    );
    assert_eq!(
        rows.iter()
            .filter(|r| r.status == 200 && r.tries == 2)
            .count(),
        3
    );
}

#[tokio::test]
async fn gateway_lists_pins_and_bills_then_pins_only_the_open_stream_across_reload() {
    let r = Rig::new().await;
    let models = r.get("models").await;
    for name in ["fixture/left", "fixture/right", "counter/words"] {
        assert!(models.iter().any(|m| m["id"] == name), "{name}");
    }
    let all = r.get("magpie/accounts?models=1").await;
    let rows = all
        .iter()
        .filter(|a| a["pin"].as_str().is_some_and(|s| s.starts_with("fixture/")))
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    let pin = |id: &str| {
        rows.iter().find(|a| a["models"] == json!([id])).unwrap()["pin"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (left, right) = (pin("left"), pin("right"));
    assert_ne!(left, right);
    let ask = |name: &str, who: &str| r.post(name, false).header("x-magpie-account", who);
    assert!(
        !ask("fixture/left", &right)
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(
        !ask("fixture/left", "fixture/a")
            .send()
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert_eq!(load(&r.snap, "fixture", "calls"), None);
    let (a, b) = tokio::join!(
        answer(ask("fixture/left", &left)),
        answer(ask("fixture/right", &right))
    );
    assert_eq!(
        (a.as_str(), b.as_str()),
        ("fixture-left-1", "fixture-right-1")
    );
    let mut old = r.post("fixture/left", true).send().await.unwrap();
    assert_eq!(old.status(), 200);
    let first = old.chunk().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("fixture-left-1"));
    assert_eq!(r.host.active_calls(), (1, 1));
    let (next, fresh) = frame(&r.s, &r.host, r.native.clone(), 2).await;
    assert_ne!(fresh.pid, r.snap.pid);
    *r.frame.write().unwrap() = next;
    assert_eq!(
        answer(ask("fixture/right", &right)).await,
        "fixture-right-2"
    );
    assert_eq!(r.host.active_calls(), (1, 1));
    drop(old);
    timeout(Duration::from_secs(5), async {
        while r.host.active_calls() != (0, 0) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(r.native.0.load(Ordering::SeqCst), 0);
    let rows = r.close().await;
    let replies: Vec<_> = rows
        .iter()
        .filter(|v| v.status == 200 && v.provider == "fixture")
        .collect();
    assert_eq!(replies.len(), 3);
    assert!(replies.iter().all(|v| (v.input, v.output) == (10, 3)));
    assert_eq!(rows.iter().filter(|v| v.status == 499).count(), 1);
}

#[tokio::test]
async fn count_only_on_the_selected_tokenizer_never_on_a_placeholder() {
    let r = Rig::new().await;
    for (name, expected) in [
        ("counter/words", 85231),
        ("ordinary/m", 333),
        ("kiro-plugin/estimate", 0),
        ("estimate-only", 0),
        ("mixed", 0),
    ] {
        let reply = r.count(name).await;
        let status = reply.status();
        let value = reply.json::<Value>().await.unwrap();
        assert_eq!(status, 200, "{name} {value}");
        let actual = value["input_tokens"].as_u64().unwrap();
        if expected == 0 {
            assert!((1..333).contains(&actual), "{name} {actual}");
        } else {
            assert_eq!(actual, expected);
        }
    }
    assert_eq!(r.native.0.load(Ordering::SeqCst), 1);
    assert_eq!(load(&r.snap, "counter", "calls"), Some(1.));
    assert_eq!(load(&r.snap, "kiro", "calls"), None);
    assert_eq!(load(&r.snap, "fixture", "calls"), None);
    r.close().await;
}

#[tokio::test]
async fn full_ends_before_bun_or_fallback_and_does_not_cool_a_seat() {
    let r = Rig::new().await;
    let held = r.room.reserve_upload((1 << 20) - 1024).unwrap();
    for model in ["mixed", "paid"] {
        let res = r.post(model, false).send().await.unwrap();
        assert_eq!(res.status(), 503, "{model}");
        assert!(
            res.text()
                .await
                .unwrap()
                .contains(moepie_gateway::body::Error::Full.detail().1)
        );
        assert_eq!(
            r.native.0.load(Ordering::SeqCst),
            usize::from(model == "paid")
        );
    }
    assert_eq!(r.count("counter/words").await.status(), 503);
    drop(held);
    assert_eq!(r.host.active_calls(), (0, 0));
    assert_eq!(load(&r.snap, "fixture", "calls"), None);
    assert_eq!(load(&r.snap, "counter", "calls"), None);
    assert_eq!(answer(r.post("mixed", false)).await, "fixture-left-1");
    assert_eq!(r.native.0.load(Ordering::SeqCst), 1);
    assert_eq!(r.room.usage(), (0, 0, 0));
    let rows = r.close().await;
    let paid = rows.iter().filter(|row| row.handed_on).collect::<Vec<_>>();
    assert_eq!(paid.len(), 1);
    assert_eq!((paid[0].status, paid[0].input, paid[0].output), (400, 9, 1));
}
