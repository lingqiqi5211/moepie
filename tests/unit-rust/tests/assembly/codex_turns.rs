//! The production host, listener and ledger, with only the vendor addresses replaced.
use super::{peers::home::TestSandbox, *};
use axum::{
    Json,
    body::Bytes,
    http::StatusCode,
    response::IntoResponse,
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
    sync::Mutex,
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle, time::timeout};

const RESPONSES: &str = "/backend-api/codex/responses";
const USAGE: &str = "/backend-api/wham/usage";
const MODEL: &str = "gpt-5.4";
const MAIL: &str = "a@example.invalid";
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

#[derive(Default)]
struct Calls {
    posts: Mutex<Vec<(axum::http::HeaderMap, Bytes)>>,
    usage: Mutex<Vec<(String, String)>>,
    oauth: Mutex<Vec<Value>>,
}

struct Vendor {
    addr: SocketAddrV4,
    calls: Arc<Calls>,
    task: JoinHandle<io::Result<()>>,
}
impl Vendor {
    async fn start(expire_turn: bool, expire_usage: bool, usage_percent: u8) -> Self {
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let SocketAddr::V4(addr) = socket.local_addr().unwrap() else {
            unreachable!()
        };
        assert!(!matches!(addr.port(), 1455 | 3425 | 3430));
        let calls = Arc::new(Calls::default());
        let (turns, quotas, oauth) = (calls.clone(), calls.clone(), calls.clone());
        let routes = Router::new()
            .route(RESPONSES, post(move |headers: axum::http::HeaderMap, body: Bytes| async move {
                let expired = expire_turn && headers["authorization"] == "Bearer stale-one";
                let capped = expire_usage && headers["chatgpt-account-id"] == "ws-one";
                turns.posts.lock().unwrap().push((headers, body));
                if expired {
                    (StatusCode::UNAUTHORIZED, Json(json!({"error":{"code":"token_expired"}}))).into_response()
                } else if capped {
                    ([("content-type", "text/event-stream")], format!("{CAPPED}{ANSWER}")).into_response()
                } else {
                    ([("content-type", "text/event-stream")], ANSWER).into_response()
                }
            }))
            .route(USAGE, get(move |headers: axum::http::HeaderMap| async move {
                let token = headers["authorization"].to_str().unwrap().to_owned();
                let seat = headers["chatgpt-account-id"].to_str().unwrap().to_owned();
                quotas.usage.lock().unwrap().push((seat.clone(), token.clone()));
                if expire_usage && token == "Bearer stale-one" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({"error":{"code":"token_expired"}}))).into_response();
                }
                let used = if seat == "ws-one" { usage_percent } else { 12 };
                Json(json!({"plan_type":"team","rate_limit":{
                    "primary_window":{"used_percent":used,"limit_window_seconds":18000,"reset_after_seconds":3600},
                    "secondary_window":{"used_percent":7,"limit_window_seconds":604800,"reset_after_seconds":86400}
                }})).into_response()
            }))
            .route("/oauth/token", post(move |Json(body): Json<Value>| async move {
                oauth.oauth.lock().unwrap().push(body);
                Json(json!({"access_token":"fresh-one","refresh_token":"fresh-rotate-one"}))
            }));
        let task = tokio::spawn(axum::serve(socket, routes).into_future());
        Self { addr, calls, task }
    }
}
impl Drop for Vendor {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Rig {
    home: TestSandbox,
    runtime: Arc<Runtime>,
    control: Control,
    stop: oneshot::Sender<()>,
    task: JoinHandle<io::Result<()>>,
    client: reqwest::Client,
}
impl Rig {
    async fn start(vendor: &Vendor, cap: bool) -> Self {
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
        p.models.push(MODEL.into());
        if cap {
            p.routing
                .insert("routing".into(), to_raw_value("order").unwrap());
            p.billing.insert(
                "accountCaps".into(),
                to_raw_value(&json!({ (MAIL): 80 })).unwrap(),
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
        let one = auth("ws-one", "stale-one");
        fs::create_dir(home.path(".codex")).unwrap();
        fs::write(home.path(".codex/auth.json"), one.to_string()).unwrap();
        fs::write(home.path("logins.json"), json!([
            {"id":"one","user":MAIL,"agent":"codex","auth":one,"on":true},
            {"id":"two","user":"a@example.invalid · ws-two","agent":"codex","auth":auth("ws-two", "second"),"on":true}
        ]).to_string()).unwrap();
        let local = Codex::isolated(home.home(), home.path(".codex"), None);
        let mut runtime = Runtime::with_codex(home.home(), Arc::new(SystemClock), local).unwrap();
        runtime.codex_fixture = Some(vendor.addr);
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
        let control = server.control();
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
            runtime,
            control,
            stop,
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

    async fn turn(
        &self,
        key: &access::Credential,
        select: Option<&str>,
        streaming: bool,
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
        req.send().await.unwrap()
    }

    async fn ledger(self) -> Vec<Record> {
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(10), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let db = SqliteLedger::open(&self.home.path("v2")).unwrap();
        let rows = db
            .requests(&Default::default(), &Default::default())
            .unwrap()
            .items;
        db.close().unwrap();
        rows.into_iter().map(|row| row.record).collect()
    }
}

#[tokio::test]
async fn production_checkout_uses_the_pinned_workspace_and_reopens_the_ledger() {
    let vendor = Vendor::start(false, false, 76).await;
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
    let vendor = Vendor::start(true, false, 76).await;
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
    let vendor = Vendor::start(false, true, 76).await;
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(None);
    for turn in 1..=2 {
        let response = rig.turn(&key, None, false).await;
        assert_eq!(response.status(), 200, "turn {turn}");
        assert!(response.text().await.unwrap().contains("ok"), "turn {turn}");
    }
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
async fn usage_already_over_cap_keeps_the_first_turn_off_that_seat() {
    let vendor = Vendor::start(false, false, 91).await;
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
