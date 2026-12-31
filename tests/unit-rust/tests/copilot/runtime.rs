use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use moepie_core::{
    access::{self, KeyStore},
    accounts::{AccountKey, Store, copilot},
    clock::{Clock, SystemClock},
    gateway_settings::{GatewaySettings, Inputs},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_gateway::copilot::Loopback;
use moepie_server::{
    assembly::{Environment, GatewayServer},
    live::Runtime,
    management::{
        login::{LoginInput, LoginMethod, LoginProxy, LoginState},
        types::AccountInput,
    },
    signin::{Registry, Scope, SignIns},
};
use serde_json::{Value, json, value::to_raw_value};
use std::{
    fs,
    net::SocketAddr,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{net::TcpListener, sync::oneshot, task::JoinHandle, time::timeout};

#[path = "runtime/quotas.rs"]
mod quotas;
#[path = "runtime/review.rs"]
mod review;

const CHAT: &str = "/v1/chat/completions";
const MODEL: &str = "gemini-fixture";
const TURN: &str = concat!(
    "data: {\"id\":\"fixture\",\"created\":1,\"model\":\"gemini-fixture\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"copilot answer\"},\"finish_reason\":null}]}\n\n",
    "data: {\"id\":\"fixture\",\"created\":1,\"model\":\"gemini-fixture\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
    "data: [DONE]\n\n",
);

#[derive(Default)]
struct Vendor {
    trades: AtomicUsize,
    polls: AtomicUsize,
    leaked: AtomicUsize,
    redirect: AtomicBool,
    bad_tenant: AtomicBool,
    revoke: AtomicBool,
    pending: AtomicBool,
    expired_turn: AtomicBool,
    quota_turn: AtomicBool,
    cut_turn: AtomicBool,
    echo_error: AtomicBool,
    trade_pause: Mutex<Option<TradePause>>,
    usage_pause: Mutex<Option<TradePause>>,
    next_remaining: Mutex<Option<u8>>,
    turns: Mutex<Vec<(HeaderMap, Value)>>,
    usages: Mutex<Vec<String>>,
    auto: AtomicUsize,
    refuse_pick: AtomicBool,
    repeat_pick: AtomicBool,
    legacy_auto: AtomicUsize,
    responses: Mutex<Vec<Value>>,
}

struct TradePause {
    entered: oneshot::Sender<()>,
    proceed: oneshot::Receiver<()>,
}

struct Fixture {
    addr: SocketAddr,
    local: Loopback,
    vendor: Arc<Vendor>,
    task: JoinHandle<std::io::Result<()>>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn chat_turn(
    turns: Arc<Vendor>,
    headers: HeaderMap,
    body: Bytes,
) -> axum::response::Response {
    let body = serde_json::from_slice(&body).unwrap();
    let refused = turns.refuse_pick.load(Relaxed)
        && headers
            .get("copilot-session-token")
            .is_some_and(|value| value == "fixture-auto");
    if turns.echo_error.load(Relaxed) {
        let bearer = headers["authorization"]
            .to_str()
            .unwrap()
            .strip_prefix("Bearer ")
            .unwrap();
        let session = headers["copilot-session-token"].to_str().unwrap();
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":{"message":format!("fixture upstream error {bearer} {session}")}})),
        )
            .into_response();
    }
    turns.turns.lock().unwrap().push((headers, body));
    if turns.quota_turn.swap(false, Relaxed) {
        return (
            StatusCode::PAYMENT_REQUIRED,
            Json(json!({"error":{"message":"Premium request quota exhausted"}})),
        )
            .into_response();
    }
    if refused {
        return (StatusCode::BAD_REQUEST, Json(json!({"error":{"code":"model_not_supported","message":"The requested model is not supported."}}))).into_response();
    }
    if turns.redirect.load(Relaxed) {
        return (StatusCode::TEMPORARY_REDIRECT, [("location", "/leak")]).into_response();
    }
    if turns.expired_turn.swap(false, Relaxed) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":{"message":"session expired"}})),
        )
            .into_response();
    }
    if turns.cut_turn.load(Relaxed) {
        let head = TURN.split_once("\n\n").unwrap().0;
        let body = axum::body::Body::from_stream(futures_util::stream::unfold(
            0,
            move |index| async move {
                match index {
                    0 => Some((
                        Ok::<_, std::io::Error>(Bytes::from(format!("{head}\n\n"))),
                        1,
                    )),
                    1 => {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                        Some((Err(std::io::Error::other("fixture cut")), 2))
                    }
                    _ => None,
                }
            },
        ));
        return ([("content-type", "text/event-stream")], body).into_response();
    }
    ([("content-type", "text/event-stream")], TURN).into_response()
}

fn assert_device_agent(headers: &HeaderMap) {
    assert_eq!(headers["user-agent"], "GitHubCopilotChat/0.68.0");
}

async fn vendor() -> Fixture {
    vendor_for("octocat").await
}

async fn vendor_for(login: &'static str) -> Fixture {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let SocketAddr::V4(addr) = socket.local_addr().unwrap() else {
        unreachable!()
    };
    let local = Loopback::new(addr).unwrap();
    let vendor = Arc::new(Vendor::default());
    let legacy_auto = vendor.clone();
    let responses = vendor.clone();
    let models = vendor.clone();
    let regional = vendor.clone();
    let (poll, trade, usage, auto, turns, leak) = (
        vendor.clone(),
        vendor.clone(),
        vendor.clone(),
        vendor.clone(),
        vendor.clone(),
        vendor.clone(),
    );
    let app = Router::new()
        .route("/login/device/code", post(|headers: HeaderMap, body: String| async move {
            assert_device_agent(&headers);
            assert!(body.contains("scope=read%3Auser"));
            Json(json!({"device_code":"secret-device", "user_code":"VISIBLE", "interval":1, "expires_in":30}))
        }))
        .route("/login/oauth/access_token", post(move |headers: HeaderMap, body: String| async move {
            assert_device_agent(&headers);
            assert!(body.contains("device_code=secret-device"));
            poll.polls.fetch_add(1, Relaxed);
            if poll.pending.load(Relaxed) { Json(json!({"error":"authorization_pending"})) }
            else { Json(json!({"access_token":"synthetic-github"})) }
        }))
        .route("/user", get(move |headers: HeaderMap| async move {
            assert_device_agent(&headers);
            assert_eq!(headers["authorization"], "token synthetic-github");
            Json(json!({"login":login}))
        }))
        .route("/copilot_internal/user", get(move |headers: HeaderMap| async move {
            let auth = headers["authorization"].to_str().unwrap().to_owned();
            if auth == "token cli-fixture" {
                let api = if usage.bad_tenant.load(Relaxed) { "https://copilot-api.other.ghe.com" }
                    else { "https://copilot-api.eu.acme.ghe.com/regional" };
                return Json(json!({"endpoints":{"api":api}}));
            }
            if auth == "token synthetic-github" {
                assert_device_agent(&headers);
            }
            let percent = usage.next_remaining.lock().unwrap().take()
                .unwrap_or(if auth == "token capped-github" { 0 } else { 80 });
            let unlimited = auth == "token unlimited-fixture";
            usage.usages.lock().unwrap().push(auth);
            let pending = usage.usage_pause.lock().unwrap().take();
            if let Some(pause) = pending {
                pause.entered.send(()).unwrap();
                let _ = pause.proceed.await;
            }
            let mut snaps = json!({"premium_interactions":{"percent_remaining":percent}});
            if unlimited {
                snaps["chat"] = json!({"unlimited":true});
            }
            Json(json!({"copilot_plan":"enterprise","access_type_sku":"copilot_enterprise_seat_multi_quota","quota_snapshots":snaps}))
        }))
        .route("/copilot_internal/v2/token", get(move |headers: HeaderMap| async move {
            trade.trades.fetch_add(1, Relaxed);
            let pause = trade.trade_pause.lock().unwrap().take();
            if let Some(pause) = pause {
                pause.entered.send(()).unwrap();
                let _ = pause.proceed.await;
            }
            let auth = headers["authorization"].to_str().unwrap();
            if trade.revoke.load(Relaxed) {
                return (StatusCode::UNAUTHORIZED, "private-upstream-detail").into_response();
            }
            let api = if trade.bad_tenant.load(Relaxed) { "https://copilot-api.evil.ghe.com" }
                else if auth == "token personal-github" { "https://api.eu.business.githubcopilot.com" }
                else { "https://copilot-api.eu.acme.ghe.com" };
            let token = if auth == "token replacement-github" || auth == "token personal-github" && trade.trades.load(Relaxed) > 1 { "fresh-session" } else { "test-session" };
            Json(json!({"expires_at":SystemClock.now().as_second() + 3600,"token":token,"endpoints":{"api":api}})).into_response()
        }))
        .route("/models", get(move || async move {
            let mut list = vec![json!({"id":MODEL,"model_picker_enabled":true,"capabilities":{"type":"chat"},"supported_endpoints":["/chat/completions"]}), json!({"id":"responses-fixture","model_picker_enabled":true,"capabilities":{"type":"chat"},"supported_endpoints":["/responses"]})];
            if models.repeat_pick.load(Relaxed) {
                list.push(json!({"id":"gpt-4.1","model_picker_enabled":true,"is_chat_fallback":true,"capabilities":{"type":"chat"},"supported_endpoints":["/chat/completions"]}));
            }
            Json(json!({"data":list}))
        }))
        .route("/regional/models", get(|| async { Json(json!({"data":[]})) }))
        .route("/regional/auto", post(|| async {
            Json(json!({"session_token":"cli-regional", "selected_model":{"id":MODEL,"supported_endpoints":["/chat/completions"]}}))
        }))
        .route("/models/session", post(move || async move {
            legacy_auto.legacy_auto.fetch_add(1, Relaxed);
            StatusCode::FORBIDDEN
        }))
        .route("/auto", post(move |headers: HeaderMap| async move {
            let asked = auto.auto.fetch_add(1, Relaxed);
            assert_eq!(headers["x-github-api-version"], "2026-08-01");
            if auto.refuse_pick.load(Relaxed) && asked > 0 && !auto.repeat_pick.load(Relaxed) {
                return Json(json!({"session_token":"second-pick", "selected_model":{"id":"gpt-4.1","supported_endpoints":["/chat/completions"]}}));
            }
            Json(json!({"session_token":"fixture-auto","selected_model":{"id":MODEL,"supported_endpoints":["/chat/completions"]}}))
        }))
        .route("/chat/completions", post(move |headers, body| chat_turn(turns, headers, body)))
        .route("/regional/chat/completions", post(move |headers, body| chat_turn(regional, headers, body)))
        .route("/responses", post(move |Json(body): Json<Value>| async move {
            responses.responses.lock().unwrap().push(body);
            Json(json!({"id":"resp_fixture","object":"response","status":"completed","model":"responses-fixture","output":[]}))
        }))
        .route("/key/chat/completions", post(move |headers: HeaderMap, body: Bytes| async move {
            assert_eq!(headers["authorization"], "Bearer normal-key");
            assert!(!headers.contains_key("copilot-integration-id"));
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap()["tools"][0]["function"]["parameters"]["required"], json!(["removed"]));
            ([("content-type", "text/event-stream")], TURN).into_response()
        }))
        .route("/leak", post(move || async move {
            leak.leaked.fetch_add(1, Relaxed);
            StatusCode::BAD_REQUEST
        }));
    let task = tokio::spawn(async move { axum::serve(socket, app).await });
    Fixture {
        addr: addr.into(),
        local,
        vendor,
        task,
    }
}

fn set_up(root: &Path, logins: Value) {
    Inputs::initialize(
        root,
        GatewaySettings {
            proxy: "direct".into(),
            ..Default::default()
        },
    )
    .unwrap();
    KeyStore::create(&root.join("v2").join(access::FILE_NAME)).unwrap();
    let mut provider = copilot::provider();
    provider.models = vec![MODEL.into(), "auto".into()];
    provider
        .routing
        .insert("routing".into(), to_raw_value("order").unwrap());
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
    write_logins(root, logins);
}

fn write_logins(root: &Path, logins: Value) {
    let path = root.join("logins.json");
    let tmp = root.join("pending-logins.json");
    fs::write(&tmp, logins.to_string()).unwrap();
    if path.exists() && cfg!(windows) {
        fs::remove_file(&path).unwrap();
    }
    fs::rename(tmp, path).unwrap();
}

fn row(id: &str, user: &str, token: &str, host: &str) -> Value {
    json!({"agent":"copilot","id":id,"user":user,"plan":"Enterprise","auth":{"host":host,"oauth_token":token},"on":true})
}
fn runtime(root: &Path, local: Loopback) -> Arc<Runtime> {
    Arc::new(
        Runtime::open(root, Arc::new(SystemClock))
            .unwrap()
            .with_copilot_fixture(local),
    )
}
fn scope(id: &str) -> Scope {
    Scope {
        session: "fixture-operator".into(),
        target: AccountKey {
            provider: "copilot".into(),
            id: id.into(),
        },
    }
}

async fn connected(sign: &SignIns, scope: &Scope, id: &str) -> String {
    timeout(Duration::from_secs(8), sign.wait_done(scope, id))
        .await
        .unwrap()
        .unwrap();
    let result = sign.status(scope, id).unwrap();
    assert!(
        matches!(result.state, LoginState::Connected),
        "{:?}",
        result.failure
    );
    result.account_id
}

#[tokio::test]
async fn enterprise_device_login_uses_the_existing_host_field_and_keeps_its_seat() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    set_up(tmp.path(), json!([]));
    let runtime = runtime(tmp.path(), fixture.local);
    let sign = Registry::builtins(&runtime).sign_ins(runtime.clone());
    let input: AccountInput =
        serde_json::from_value(json!({"label":"Enterprise", "host":"https://ACME.ghe.com/"}))
            .unwrap();
    let add = sign
        .add_with_host(scope(""), None, input.host.clone())
        .await
        .unwrap();
    assert_eq!(
        add.sign_in_url.as_deref(),
        Some("https://acme.ghe.com/login/device")
    );
    assert_eq!(add.device_code.as_deref(), Some("VISIBLE"));
    let id = connected(&sign, &scope(""), &add.login_id).await;
    let login = scope(&id);
    let revision = runtime
        .pin()
        .generation
        .providers
        .get("copilot")
        .unwrap()
        .revision();
    let params = || LoginInput {
        method: LoginMethod::Device,
        proxy: None,
    };
    assert!(
        sign.start_with_host(
            login.clone(),
            revision.clone(),
            params(),
            Some("other.ghe.com".into())
        )
        .await
        .is_err()
    );
    let proxy_addr = format!("http://{}", fixture.addr);
    let through_proxy = || LoginInput {
        method: LoginMethod::Device,
        proxy: Some(LoginProxy::Custom {
            url: proxy_addr.clone(),
        }),
    };
    let canceled = sign
        .start_with_host(
            login.clone(),
            revision.clone(),
            through_proxy(),
            input.host.clone(),
        )
        .await
        .unwrap();
    sign.cancel(&login, &canceled.login_id).unwrap();
    sign.wait_done(&login, &canceled.login_id).await.unwrap();
    let file = ProviderFile::open(&tmp.path().join("v2/providers.json")).unwrap();
    assert_eq!(file.snapshot().get("copilot").unwrap().revision(), revision);
    let start = sign
        .start_with_host(login.clone(), revision, through_proxy(), input.host)
        .await
        .unwrap();
    assert_eq!(start.proxy_label, "custom");
    assert_eq!(connected(&sign, &login, &start.login_id).await, id);
    let file = ProviderFile::open(&tmp.path().join("v2/providers.json")).unwrap();
    let providers = file.snapshot();
    let route = moepie_core::logins::proxy::Route::choose(
        providers.get("copilot").unwrap(),
        Some("octocat@acme.ghe.com"),
        None,
    )
    .unwrap();
    assert_eq!(route.choice(), Some(proxy_addr.as_str()));
    let saved: Value =
        serde_json::from_slice(&fs::read(tmp.path().join("logins.json")).unwrap()).unwrap();
    assert_eq!(saved[0]["user"], "octocat@acme.ghe.com");
    assert_eq!(saved[0]["auth"]["host"], "acme.ghe.com");
    assert_eq!(saved[0]["auth"]["oauth_token"], "synthetic-github");
    sign.shutdown().await;
}

#[tokio::test]
async fn first_personal_device_login_publishes_the_builtin_on_confirmation() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    Inputs::initialize(
        tmp.path(),
        GatewaySettings {
            proxy: "direct".into(),
            ..Default::default()
        },
    )
    .unwrap();
    write_logins(tmp.path(), json!([]));
    let runtime = runtime(tmp.path(), fixture.local);
    let sign = Registry::builtins(&runtime).sign_ins(runtime.clone());
    let attempt = sign.add(scope(""), None).await.unwrap();
    assert_eq!(
        attempt.sign_in_url.as_deref(),
        Some("https://github.com/login/device")
    );
    let providers = ProviderFile::open(&tmp.path().join("v2/providers.json")).unwrap();
    assert!(providers.snapshot().get("copilot").is_none());
    let id = connected(&sign, &scope(""), &attempt.login_id).await;
    runtime.reload().unwrap();
    let frame = runtime.pin();
    assert!(
        frame
            .generation
            .providers
            .get("copilot")
            .unwrap()
            .account_only
    );
    let snapshot = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, SystemClock.now())
        .unwrap();
    assert_eq!(snapshot.accounts["copilot"][0].login.key.id, id);
    assert_eq!(snapshot.accounts["copilot"][0].login.user, "octocat");
    let saved: Value =
        serde_json::from_slice(&fs::read(tmp.path().join("logins.json")).unwrap()).unwrap();
    assert_eq!(saved[0]["auth"], json!({"oauth_token":"synthetic-github"}));
    sign.shutdown().await;
}

#[tokio::test]
async fn old_login_rows_and_two_tenants_keep_distinct_accounts() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    let sibling = row(
        "sibling",
        "octocat@other.ghe.com",
        "other-github",
        "other.ghe.com",
    );
    let personal = json!({"agent":"copilot","id":"personal","user":"hubot","plan":"Pro","on":true,
        "auth":{"oauth_token":"hubot-github"}});
    set_up(
        tmp.path(),
        json!([
            row("legacy", "octocat", "legacy-github", "acme.ghe.com"),
            sibling,
            personal
        ]),
    );
    let runtime = runtime(tmp.path(), fixture.local);
    let frame = runtime.pin();
    let snapshot = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, SystemClock.now())
        .unwrap();
    let mut ids: Vec<_> = snapshot.accounts["copilot"]
        .iter()
        .map(|row| row.login.key.id.as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, ["legacy", "personal", "sibling"]);
    let sign = Registry::builtins(&runtime).sign_ins(runtime);
    let revision = frame
        .generation
        .providers
        .get("copilot")
        .unwrap()
        .revision();
    let target = scope("legacy");
    let attempt = sign
        .start(
            target.clone(),
            revision,
            LoginInput {
                method: LoginMethod::Device,
                proxy: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        attempt.sign_in_url.as_deref(),
        Some("https://acme.ghe.com/login/device")
    );
    assert_eq!(connected(&sign, &target, &attempt.login_id).await, "legacy");
    let saved: Vec<Value> =
        serde_json::from_slice(&fs::read(tmp.path().join("logins.json")).unwrap()).unwrap();
    let saved = |id: &str| saved.iter().find(|row| row["id"] == id).unwrap();
    assert_eq!(
        saved("legacy")["auth"],
        json!({"host":"acme.ghe.com","oauth_token":"synthetic-github"})
    );
    assert_eq!(saved("sibling"), &sibling);
    assert_eq!(saved("personal"), &personal);
    sign.shutdown().await;
}

#[tokio::test]
async fn old_enterprise_login_and_same_named_personal_login_can_coexist() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    let mut legacy = row("legacy", "octocat", "legacy-github", "acme.ghe.com");
    legacy["on"] = false.into();
    let hidden = json!({"agent":"copilot","id":"hidden","user":"unrelated","plan":"Enterprise","auth":null,"hidden":"hidden"});
    set_up(tmp.path(), json!([legacy, hidden]));
    let path = tmp.path().join("v2/providers.json");
    let file = ProviderFile::open(&path).unwrap();
    let revision = file.snapshot().get("copilot").unwrap().revision();
    file.update("copilot", &revision, |p| {
        p.accounts.insert(
            "accountProxies".into(),
            to_raw_value(&json!({"octocat":"direct"})).unwrap(),
        );
        p.accounts.insert(
            "accountModels".into(),
            to_raw_value(&json!({"octocat":[MODEL]})).unwrap(),
        );
        p.billing.insert(
            "accountCaps".into(),
            to_raw_value(&json!({"octocat":70})).unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let logins_path = tmp.path().join("logins.json");
    let original = fs::read(&logins_path).unwrap();
    let original_provider = fs::read(&path).unwrap();
    let runtime = runtime(tmp.path(), fixture.local);
    let frame = runtime.pin();
    let before = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, SystemClock.now())
        .unwrap();
    assert_eq!(fs::read(&logins_path).unwrap(), original);
    assert_eq!(fs::read(&path).unwrap(), original_provider);

    let sign = Registry::builtins(&runtime).sign_ins(runtime.clone());
    let attempt = sign.add(scope(""), None).await.unwrap();
    let id = connected(&sign, &scope(""), &attempt.login_id).await;
    assert_ne!(id, "legacy");
    assert_eq!(before.accounts["copilot"].len(), 1);
    let old = &before.accounts["copilot"][0];
    assert_eq!(old.login.user, "octocat@acme.ghe.com");
    assert_eq!(old.login.key.id, "legacy");
    assert!(!old.login.on);
    assert_eq!(old.caps.percent, 70);
    runtime.reload().unwrap();
    let frame = runtime.pin();
    let snapshot = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, SystemClock.now())
        .unwrap();
    let accounts = &snapshot.accounts["copilot"];
    assert_eq!(accounts.len(), 2);
    let enterprise = accounts
        .iter()
        .find(|row| row.login.key.id == "legacy")
        .unwrap();
    let personal = accounts.iter().find(|row| row.login.key.id == id).unwrap();
    assert_eq!(enterprise.login.user, "octocat@acme.ghe.com");
    assert!(!enterprise.login.on);
    assert_eq!(enterprise.caps.percent, 70);
    assert_eq!(enterprise.models.as_deref().unwrap(), [MODEL]);
    assert_eq!(personal.login.user, "octocat");
    assert!(personal.login.on);
    assert_eq!(personal.caps.percent, 0);
    assert!(personal.models.is_none());
    let provider = frame.generation.providers.get("copilot").unwrap();
    use moepie_core::logins::proxy::Route;
    assert_eq!(
        Route::choose(provider, Some(&enterprise.login.user), None)
            .unwrap()
            .choice(),
        Some("direct")
    );
    assert_eq!(
        Route::choose(provider, Some(&personal.login.user), None)
            .unwrap()
            .choice(),
        None
    );
    let saved: Vec<Value> = serde_json::from_slice(&fs::read(&logins_path).unwrap()).unwrap();
    let saved = |id: &str| saved.iter().find(|row| row["id"] == id).unwrap();
    assert_eq!(saved("legacy")["auth"], legacy["auth"]);
    assert_eq!(saved("legacy")["user"], "octocat@acme.ghe.com");
    assert_eq!(saved("hidden"), &hidden);
    sign.shutdown().await;
}

#[tokio::test]
async fn qualified_preferences_win_and_confirming_again_leaves_the_migration_unchanged() {
    let fixture = vendor_for("mona").await;
    let tmp = tempfile::tempdir().unwrap();
    let legacy = row("1111111111111111", "mona", "legacy-github", "a.ghe.com");
    let sibling = row("sibling", "mona@b.ghe.com", "other-github", "b.ghe.com");
    set_up(tmp.path(), json!([legacy, sibling]));
    let path = tmp.path().join("v2/providers.json");
    let file = ProviderFile::open(&path).unwrap();
    let revision = file.snapshot().get("copilot").unwrap().revision();
    file.update("copilot", &revision, |p| {
        p.accounts.insert(
            "accountProxies".into(),
            to_raw_value(&json!({"mona":"direct", "mona@b.ghe.com":"http://127.0.0.1:9"})).unwrap(),
        );
        p.billing.insert(
            "accountCaps".into(),
            to_raw_value(&json!({"mona":70, "mona@a.ghe.com":40, "mona@b.ghe.com":50})).unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let runtime = runtime(tmp.path(), fixture.local);
    let sign = Registry::builtins(&runtime).sign_ins(runtime.clone());
    let target = scope("");
    let attempt = sign.add(target.clone(), None).await.unwrap();
    let id = connected(&sign, &target, &attempt.login_id).await;
    let migrated = fs::read(&path).unwrap();
    runtime.reload().unwrap();
    let frame = runtime.pin();
    let snapshot = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, SystemClock.now())
        .unwrap();
    let accounts = &snapshot.accounts["copilot"];
    let cap = |user: &str| {
        accounts
            .iter()
            .find(|row| row.login.user == user)
            .unwrap()
            .caps
            .percent
    };
    assert_eq!(cap("mona@a.ghe.com"), 40);
    assert_eq!(cap("mona@b.ghe.com"), 50);
    assert_eq!(cap("mona"), 0);
    let provider = frame.generation.providers.get("copilot").unwrap();
    let proxies: Value = serde_json::from_str(provider.accounts["accountProxies"].get()).unwrap();
    assert_eq!(
        proxies,
        json!({"mona@a.ghe.com":"direct", "mona@b.ghe.com":"http://127.0.0.1:9"})
    );
    let caps: Value = serde_json::from_str(provider.billing["accountCaps"].get()).unwrap();
    assert_eq!(caps, json!({"mona@a.ghe.com":40, "mona@b.ghe.com":50}));

    let attempt = sign.add(target.clone(), None).await.unwrap();
    assert_eq!(connected(&sign, &target, &attempt.login_id).await, id);
    assert_eq!(fs::read(&path).unwrap(), migrated);
    let records: Vec<Value> =
        serde_json::from_slice(&fs::read(tmp.path().join("logins.json")).unwrap()).unwrap();
    assert_eq!(records.len(), 3);
    assert_eq!(
        records
            .iter()
            .find(|row| row["id"] == "1111111111111111")
            .unwrap()["user"],
        "mona@a.ghe.com"
    );
    assert!(records.contains(&sibling));
    sign.shutdown().await;
}

#[tokio::test]
async fn interrupted_enterprise_rename_keeps_its_proxy_and_resumes_after_reopen() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    let legacy = json!({"agent":"copilot","user":"octocat","on":true,
        "auth":{"oauth_token":"legacy-github","host":"acme.ghe.com"}});
    set_up(tmp.path(), json!([legacy]));
    let path = tmp.path().join("v2/providers.json");
    let file = ProviderFile::open(&path).unwrap();
    let revision = file.snapshot().get("copilot").unwrap().revision();
    file.update("copilot", &revision, |p| {
        p.accounts.insert(
            "accountProxies".into(),
            to_raw_value(&json!({"octocat":"direct"})).unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let logins = tmp.path().join("logins.json");
    let original = fs::read(&logins).unwrap();
    let backup = logins.with_extension("json.bak");
    fs::create_dir(&backup).unwrap();
    let first = runtime(tmp.path(), fixture.local);
    let sign = Registry::builtins(&first).sign_ins(first.clone());
    let target = scope("");
    let attempt = sign.add(target.clone(), None).await.unwrap();
    timeout(
        Duration::from_secs(8),
        sign.wait_done(&target, &attempt.login_id),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(
        sign.status(&target, &attempt.login_id).unwrap().state,
        LoginState::Failed
    ));
    sign.shutdown().await;
    drop(first);
    assert_eq!(fs::read(&logins).unwrap(), original);
    let p = ProviderFile::open(&path).unwrap().snapshot();
    let p = p.get("copilot").unwrap();
    let proxies: Value = serde_json::from_str(p.accounts["accountProxies"].get()).unwrap();
    assert_eq!(proxies, json!({"octocat@acme.ghe.com":"direct"}));

    let reopened = runtime(tmp.path(), fixture.local);
    let frame = reopened.pin();
    let library = frame.accounts.as_ref().unwrap();
    let snapshot = library
        .snapshot(&frame.generation.providers, SystemClock.now())
        .unwrap();
    let login = &snapshot.accounts["copilot"][0].login;
    let legacy_id = login.key.id.clone();
    let row = library.saved("copilot").unwrap().get(&login.key).unwrap();
    assert_eq!(row.login.user, "octocat");
    assert_eq!(login.user, "octocat@acme.ghe.com");
    assert_eq!(
        copilot::route(p, &row, &login.user).unwrap().choice(),
        Some("direct")
    );
    let before = fixture.vendor.usages.lock().unwrap().len();
    moepie_server::signin::copilot::read_usage(&reopened, &login.key)
        .await
        .unwrap();
    assert_eq!(
        &fixture.vendor.usages.lock().unwrap()[before..],
        ["token legacy-github"]
    );
    fs::remove_dir(&backup).unwrap();

    let sign = Registry::builtins(&reopened).sign_ins(reopened.clone());
    let attempt = sign.add(target.clone(), None).await.unwrap();
    let id = connected(&sign, &target, &attempt.login_id).await;
    assert_ne!(id, legacy_id);
    let rows: Vec<Value> = serde_json::from_slice(&fs::read(&logins).unwrap()).unwrap();
    let enterprise = rows.iter().find(|v| v["id"] == legacy_id).unwrap();
    let personal = rows.iter().find(|v| v["id"] == id).unwrap();
    assert_eq!(enterprise["user"], "octocat@acme.ghe.com");
    assert_eq!(personal["user"], "octocat");
    assert_eq!(enterprise["auth"]["oauth_token"], "legacy-github");
    sign.shutdown().await;
}

#[tokio::test]
async fn conflicting_enterprise_alias_settings_are_left_untouched() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([row("legacy", "octocat", "legacy-github", "acme.ghe.com")]),
    );
    let path = tmp.path().join("v2/providers.json");
    let file = ProviderFile::open(&path).unwrap();
    let revision = file.snapshot().get("copilot").unwrap().revision();
    file.update("copilot", &revision, |p| {
        p.accounts.insert(
            "accountProxies".into(),
            to_raw_value(&json!({"octocat":"direct", "octocat@acme.ghe.com":"http://127.0.0.1:1"}))
                .unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let logins = tmp.path().join("logins.json");
    let before = fs::read(&path).unwrap();
    let records = fs::read(&logins).unwrap();
    let runtime = runtime(tmp.path(), fixture.local);
    let sign = Registry::builtins(&runtime).sign_ins(runtime);
    assert!(sign.add(scope(""), None).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&logins).unwrap(), records);
    sign.shutdown().await;
}

#[tokio::test]
async fn two_unqualified_tenants_cannot_claim_the_same_proxy() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([
            row("acme", "octocat", "legacy-github", "acme.ghe.com"),
            row("other", "octocat", "other-github", "other.ghe.com")
        ]),
    );
    let path = tmp.path().join("v2/providers.json");
    let file = ProviderFile::open(&path).unwrap();
    let revision = file.snapshot().get("copilot").unwrap().revision();
    file.update("copilot", &revision, |p| {
        p.accounts.insert(
            "accountProxies".into(),
            to_raw_value(&json!({"octocat":"direct"})).unwrap(),
        );
        Ok(())
    })
    .unwrap();
    let logins = tmp.path().join("logins.json");
    let before = fs::read(&path).unwrap();
    let records = fs::read(&logins).unwrap();
    let runtime = runtime(tmp.path(), fixture.local);
    let frame = runtime.pin();
    let snapshot = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, SystemClock.now())
        .unwrap();
    assert!(snapshot.unavailable.contains("copilot"));
    let sign = Registry::builtins(&runtime).sign_ins(runtime);
    assert!(sign.add(scope(""), None).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&logins).unwrap(), records);
    sign.shutdown().await;
}

#[tokio::test]
async fn hidden_legacy_login_without_a_site_cannot_be_claimed() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    let hidden = json!({"agent":"copilot","user":"octocat","plan":"Enterprise","auth":null,"hidden":"hidden"});
    set_up(tmp.path(), json!([hidden]));
    let path = tmp.path().join("logins.json");
    let before = fs::read(&path).unwrap();
    let runtime = runtime(tmp.path(), fixture.local);
    let sign = Registry::builtins(&runtime).sign_ins(runtime);
    let target = scope("");
    let attempt = sign.add(target.clone(), None).await.unwrap();
    timeout(
        Duration::from_secs(8),
        sign.wait_done(&target, &attempt.login_id),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(
        sign.status(&target, &attempt.login_id).unwrap().state,
        LoginState::Failed
    ));
    assert_eq!(fs::read(&path).unwrap(), before);
    sign.shutdown().await;
}

#[tokio::test]
async fn canceled_poll_cannot_publish_an_account() {
    let fixture = vendor().await;
    fixture.vendor.pending.store(true, Relaxed);
    let tmp = tempfile::tempdir().unwrap();
    set_up(tmp.path(), json!([]));
    let runtime = runtime(tmp.path(), fixture.local);
    let sign = Registry::builtins(&runtime).sign_ins(runtime);
    let add = sign
        .add_with_host(scope(""), None, Some("acme.ghe.com".into()))
        .await
        .unwrap();
    sign.cancel(&scope(""), &add.login_id).unwrap();
    timeout(
        Duration::from_secs(5),
        sign.wait_done(&scope(""), &add.login_id),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(
        sign.status(&scope(""), &add.login_id).unwrap().state,
        LoginState::Canceled
    ));
    assert_eq!(
        std::fs::read_to_string(tmp.path().join("logins.json")).unwrap(),
        "[]"
    );
    assert_eq!(fixture.vendor.polls.load(Relaxed), 0);
    sign.shutdown().await;
}

struct Serving {
    addr: SocketAddr,
    client: reqwest::Client,
    stop: oneshot::Sender<()>,
    task: JoinHandle<std::io::Result<()>>,
}
impl Serving {
    async fn open(runtime: Arc<Runtime>) -> Self {
        let server = GatewayServer::open(
            runtime,
            Environment {
                addr: "127.0.0.1:0".into(),
                metadata: Some("http://127.0.0.1:0/disabled".into()),
                wsl: Some(Arc::new(|| Ok(Default::default()))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let addr = server.control().address().unwrap();
        assert!(addr.ip().is_loopback() && !matches!(addr.port(), 3425 | 3430));
        let (stop, done) = oneshot::channel();
        let task = tokio::spawn(server.run(async {
            let _ = done.await;
        }));
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();
        Self {
            addr,
            client,
            stop,
            task,
        }
    }
    fn turn(&self, model: &str) -> reqwest::RequestBuilder {
        self.client.post(format!("http://{}{CHAT}", self.addr)).json(&json!({"model":model,"stream":true,"messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"example","parameters":{"type":"object","properties":{},"required":["removed"]}}}]}))
    }
    async fn close(self) {
        let _ = self.stop.send(());
        timeout(Duration::from_secs(15), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}

#[tokio::test]
async fn uses_quota_to_route_and_auto_carries_the_session_token() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([
            row(
                "capped",
                "one@acme.ghe.com",
                "capped-github",
                "acme.ghe.com"
            ),
            row("room", "two@acme.ghe.com", "room-github", "acme.ghe.com")
        ]),
    );
    let runtime = runtime(tmp.path(), fixture.local);
    let server = Serving::open(runtime.clone()).await;
    for _ in 0..2 {
        let response = server.turn("copilot/auto").send().await.unwrap();
        let status = response.status();
        let answer = response.text().await.unwrap();
        assert!(
            status.is_success() && answer.contains("copilot answer"),
            "{status} {answer}"
        );
        assert_eq!(
            answer
                .matches("\"object\":\"chat.completion.chunk\"")
                .count(),
            2
        );
    }
    assert_eq!(fixture.vendor.auto.load(Relaxed), 1);
    assert_eq!(fixture.vendor.trades.load(Relaxed), 1);
    let reading = moepie_server::signin::copilot::read_usage(&runtime, &scope("room").target)
        .await
        .unwrap();
    assert_eq!(reading.plan, "Enterprise");
    assert_eq!(reading.windows[0].limit.used, 20.);
    assert!(reading.observed_at <= SystemClock.now());
    let cards: Value = server
        .client
        .get(format!("http://{}/v1/magpie/quotas/cards", server.addr))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let usage = fixture.vendor.usages.lock().unwrap().clone();
    assert_eq!(usage, ["token capped-github", "token room-github"]);
    let room = cards["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["pin"] == "copilot/room")
        .unwrap();
    assert_eq!(room["windows"][0]["used"], 20.0);
    assert!(!cards.to_string().contains("room-github"));
    {
        let turns = fixture.vendor.turns.lock().unwrap();
        assert_eq!(turns.len(), 2);
        for (headers, body) in turns.iter() {
            assert_eq!(headers["authorization"], "Bearer test-session");
            assert_eq!(headers["copilot-session-token"], "fixture-auto");
            assert_eq!(headers["x-initiator"], "user");
            assert_eq!(body["model"], MODEL);
            assert!(
                body["tools"][0]["function"]["parameters"]
                    .get("required")
                    .is_none()
            );
        }
    }
    server.close().await;
}

#[tokio::test]
async fn tenant_and_redirect_boundaries_are_enforced_in_the_listener() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([row(
            "acme",
            "one@acme.ghe.com",
            "test-github",
            "acme.ghe.com"
        )]),
    );
    fixture.vendor.bad_tenant.store(true, Relaxed);
    let server = Serving::open(runtime(tmp.path(), fixture.local)).await;
    let response = server.turn("copilot/auto").send().await.unwrap();
    let body = response.text().await.unwrap();
    assert!(!body.contains("copilot answer"), "{body}");
    assert!(fixture.vendor.turns.lock().unwrap().is_empty());
    server.close().await;

    let fixture = vendor().await;
    fixture.vendor.redirect.store(true, Relaxed);
    let server = Serving::open(runtime(tmp.path(), fixture.local)).await;
    let response = server.turn("copilot/auto").send().await.unwrap();
    assert!(!response.headers().contains_key("location"));
    let body = response.text().await.unwrap();
    assert!(
        !body.contains("test-session")
            && !body.contains("fixture-auto")
            && !body.contains("/leak")
            && !body.contains("copilot answer"),
        "{body}"
    );
    assert_eq!(fixture.vendor.turns.lock().unwrap().len(), 1);
    assert_eq!(fixture.vendor.leaked.load(Relaxed), 0);
    server.close().await;

    let fixture = vendor().await;
    fixture.vendor.echo_error.store(true, Relaxed);
    let server = Serving::open(runtime(tmp.path(), fixture.local)).await;
    let body = server
        .turn("copilot/auto")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(body.contains("fixture upstream error"), "{body}");
    assert!(!body.contains("test-session") && !body.contains("fixture-auto"));
    server.close().await;
}

#[tokio::test]
async fn auto_refusal_repicks_once_under_the_same_login() {
    let fixture = vendor().await;
    fixture.vendor.refuse_pick.store(true, Relaxed);
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([row(
            "acme",
            "one@acme.ghe.com",
            "test-github",
            "acme.ghe.com"
        )]),
    );
    let server = Serving::open(runtime(tmp.path(), fixture.local)).await;
    let response = server.turn("copilot/auto").send().await.unwrap();
    assert!(response.text().await.unwrap().contains("copilot answer"));
    {
        let turns = fixture.vendor.turns.lock().unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].1["model"], MODEL);
        assert_eq!(turns[1].1["model"], "gpt-4.1");
        assert_eq!(turns[1].0["copilot-session-token"], "second-pick");
        assert_eq!(turns[0].0["authorization"], turns[1].0["authorization"]);
    }
    assert_eq!(fixture.vendor.trades.load(Relaxed), 1);
    server.close().await;
}

#[tokio::test]
async fn revoked_exchange_is_persisted_and_secrets_stay_private() {
    let fixture = vendor().await;
    fixture.vendor.revoke.store(true, Relaxed);
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([row(
            "acme",
            "one@acme.ghe.com",
            "test-github",
            "acme.ghe.com"
        )]),
    );
    let runtime = runtime(tmp.path(), fixture.local);
    let server = Serving::open(runtime.clone()).await;
    let reply = server.turn("copilot/auto").send().await.unwrap();
    assert!(!reply.status().is_success());
    assert!(
        !reply
            .text()
            .await
            .unwrap()
            .contains("private-upstream-detail")
    );
    let frame = runtime.pin();
    let snapshot = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, SystemClock.now())
        .unwrap();
    assert!(snapshot.accounts["copilot"][0].login.lapsed.is_some());
    assert!(fixture.vendor.turns.lock().unwrap().is_empty());
    server.close().await;
}

#[tokio::test]
async fn unauthorized_turn_renews_once_and_a_visible_partial_answer_is_never_replayed() {
    let fixture = vendor().await;
    fixture.vendor.expired_turn.store(true, Relaxed);
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([row("personal", "one", "personal-github", "")]),
    );
    let server = Serving::open(runtime(tmp.path(), fixture.local)).await;
    let response = server.turn("copilot/auto").send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert!(
        status.is_success() && body.contains("copilot answer"),
        "{status} {body}"
    );
    assert_eq!(fixture.vendor.trades.load(Relaxed), 2);
    {
        let turns = fixture.vendor.turns.lock().unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].0["authorization"], "Bearer test-session");
        assert_eq!(turns[1].0["authorization"], "Bearer fresh-session");
        assert_eq!(turns[0].1, turns[1].1);
    }

    fixture.vendor.cut_turn.store(true, Relaxed);
    let mut response = server.turn("copilot/auto").send().await.unwrap();
    assert!(response.status().is_success());
    let mut received = Vec::new();
    while let Ok(Some(part)) = response.chunk().await {
        received.extend_from_slice(&part);
    }
    assert_eq!(
        String::from_utf8_lossy(&received)
            .matches("copilot answer")
            .count(),
        1
    );
    assert_eq!(fixture.vendor.turns.lock().unwrap().len(), 3);
    server.close().await;
}

#[tokio::test]
async fn late_exchange_cannot_use_the_old_login_after_replacement() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    set_up(
        tmp.path(),
        json!([row(
            "acme",
            "one@acme.ghe.com",
            "test-github",
            "acme.ghe.com"
        )]),
    );
    let (entered, did_enter) = oneshot::channel();
    let (can_proceed, proceed) = oneshot::channel();
    *fixture.vendor.trade_pause.lock().unwrap() = Some(TradePause { entered, proceed });
    let runtime = runtime(tmp.path(), fixture.local);
    let server = Serving::open(runtime.clone()).await;
    let request = server.turn("copilot/auto");
    let stale = tokio::spawn(request.send());
    timeout(Duration::from_secs(5), did_enter)
        .await
        .unwrap()
        .unwrap();
    write_logins(
        tmp.path(),
        json!([row(
            "acme",
            "one@acme.ghe.com",
            "replacement-github",
            "acme.ghe.com"
        )]),
    );
    runtime.reload().unwrap();
    can_proceed.send(()).unwrap();
    let _ = stale.await.unwrap().unwrap().text().await.unwrap();
    let response = server.turn("copilot/auto").send().await.unwrap();
    assert!(response.status().is_success());
    assert!(response.text().await.unwrap().contains("copilot answer"));
    assert!(
        fixture
            .vendor
            .turns
            .lock()
            .unwrap()
            .iter()
            .all(|(headers, _)| headers["authorization"] == "Bearer fresh-session")
    );
    assert_eq!(fixture.vendor.trades.load(Relaxed), 2);
    server.close().await;
}

#[tokio::test]
async fn revoked_oauth_uses_only_a_matching_copilot_cli_login() {
    for (cli_host, login, bad_endpoint, accepted) in [
        ("https://acme.ghe.com", "one", false, true),
        ("https://other.ghe.com", "one", false, false),
        ("https://acme.ghe.com", "another", false, false),
        ("https://acme.ghe.com", "one", true, false),
    ] {
        let fixture = vendor().await;
        fixture.vendor.revoke.store(true, Relaxed);
        fixture.vendor.bad_tenant.store(bad_endpoint, Relaxed);
        let tmp = tempfile::tempdir().unwrap();
        set_up(
            tmp.path(),
            json!([row(
                "acme",
                "one@acme.ghe.com",
                "test-github",
                "acme.ghe.com"
            )]),
        );
        let cli = tmp.path().join("isolated-cli");
        fs::create_dir(&cli).unwrap();
        fs::write(
            cli.join("config.json"),
            json!({
                "lastLoggedInUser":{"host":cli_host,"login":login},
                "copilotTokens":{(format!("{cli_host}:{login}")):"cli-fixture"}
            })
            .to_string(),
        )
        .unwrap();
        let runtime = Runtime::open(tmp.path(), Arc::new(SystemClock))
            .unwrap()
            .with_copilot_cli(cli)
            .with_copilot_fixture(fixture.local);
        let server = Serving::open(Arc::new(runtime)).await;
        let response = server.turn("copilot/auto").send().await.unwrap();
        assert_eq!(
            response.text().await.unwrap().contains("copilot answer"),
            accepted
        );
        {
            let turns = fixture.vendor.turns.lock().unwrap();
            assert_eq!(turns.len(), usize::from(accepted));
            if let Some((headers, _)) = turns.first() {
                assert_eq!(headers["authorization"], "Bearer cli-fixture");
                assert_eq!(headers["copilot-integration-id"], "copilot-developer-cli");
                assert_eq!(headers["copilot-session-token"], "cli-regional");
            }
        }
        server.close().await;
    }
}

#[tokio::test]
async fn ordinary_api_key_keeps_its_protocol_and_tools() {
    let fixture = vendor().await;
    let tmp = tempfile::tempdir().unwrap();
    set_up(tmp.path(), json!([]));
    let mut key = ProviderSettings::new("key");
    key.endpoints.chat = Some(format!("http://{}/key", fixture.addr));
    key.models.push(MODEL.into());
    key.add_keys(&["normal-key"], None).unwrap();
    ProviderFile::open(&tmp.path().join("v2/providers.json"))
        .unwrap()
        .insert(key)
        .unwrap();
    let server = Serving::open(runtime(tmp.path(), fixture.local)).await;
    let response = server.turn("key/gemini-fixture").send().await.unwrap();
    assert!(response.status().is_success());
    let answer = response.text().await.unwrap();
    assert!(answer.contains("copilot answer"));
    assert!(!answer.contains("\"object\":\"chat.completion.chunk\""));
    assert_eq!(fixture.vendor.trades.load(Relaxed), 0);
    server.close().await;
}
