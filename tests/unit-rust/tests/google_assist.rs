use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::State,
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
};
use moepie_core::{
    accounts::{
        AccountKey,
        antigravity::{self, models, quota},
        gemini, google_project,
    },
    clock::{Clock, Timestamp},
    gateway_settings::Inputs,
    providers::{ProviderFile, ProviderStore},
};
use moepie_gateway::{codex::host::Loopback, live::Live as GatewayLive};
use moepie_server::{
    Running, google_usage,
    live::Runtime,
    management::login::LoginState,
    refresh::Workers,
    signin::{Registry, Scope},
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json, value::to_raw_value};
use std::{
    collections::BTreeMap,
    fs,
    net::{SocketAddr, SocketAddrV4},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};

#[path = "google_assist/catalog.rs"]
mod catalog;
#[path = "google_assist/freshness.rs"]
mod freshness;
#[path = "google_assist/legacy.rs"]
mod legacy;
#[path = "google_assist/lifecycle.rs"]
mod lifecycle;
#[path = "google_assist/quotas.rs"]
mod quotas;
#[path = "google_assist/variants.rs"]
mod variants;
#[path = "google_assist/wire.rs"]
mod wire;

const USER: &str = "seat@example.invalid";
const RESET: &str = "2029-12-31T05:00:00Z";
const CONFIG: &str = r#"{"availableExperiences":[
    {"name":"gemini-3.7-flash-low","model":{"modelId":"gemini-quota","displayName":"Gemini 3.7 Flash (Low)","inputTokenLimit":900}},
    {"name":"gemini-3.7-flash-high","model":{"modelId":"gemini-quota","displayName":"Gemini 3.7 Flash (High)","inputTokenLimit":1000}},
    {"name":"claude-sonnet-4-6","model":{"modelId":"claude-quota","displayName":"Claude Sonnet 4.6"}},
    {"name":"tab_hidden","model":{}},
    {"name":"hidden","model":{},"surfaceConfig":{"disabled":true}}
]}"#;
const QUOTA: &str = r#"{"buckets":[],"quotaSummary":{"groups":[
    {"displayName":"Gemini 3.7 Flash Models","buckets":[{"refreshWindowLabel":"5h","remainingFraction":0,"resetTime":"2029-12-31T05:00:00Z"}]},
    {"displayName":"Claude Sonnet 4.6 Models","buckets":[{"refreshWindowLabel":"weekly","remainingFraction":0.75,"resetTime":"2030-01-07T00:00:00Z"}]}
]}}"#;

struct Fixed;
impl Clock for Fixed {
    fn now(&self) -> Timestamp {
        "2029-12-31T00:00:00Z".parse().unwrap()
    }
}

struct Hit {
    path: String,
    bearer: String,
    body: Vec<u8>,
}
#[derive(Clone, Default)]
struct Vendor(Arc<Mutex<Vec<Hit>>>);
impl Vendor {
    fn generated(&self) -> Vec<Value> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .filter(|h| h.path.ends_with(":streamGenerateContent"))
            .map(|h| serde_json::from_slice(&h.body).unwrap())
            .collect()
    }
}

async fn upstream(State(vendor): State<Vendor>, request: Request<Body>) -> Response {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let bearer = parts
        .headers
        .get("authorization")
        .map_or("", |h| h.to_str().unwrap())
        .to_owned();
    let body = to_bytes(body, 1 << 20).await.unwrap().to_vec();
    let reply = match path.as_str() {
        "/token" => {
            let raw = String::from_utf8_lossy(&body);
            if raw.contains(legacy::REFRESH_TOKEN) {
                Json(json!({"access_token":legacy::RENEWED_ACCESS,"expires_in":3600})).into_response()
            } else if raw.contains("grant_type=refresh_token") {
                assert!(raw.contains("refresh_token=gemini-refresh-fixture"));
                Json(json!({"access_token":"gemini-renewed-fixture","expires_in":3600})).into_response()
            } else {
                assert!(raw.contains("code=fixture-code") && raw.contains("code_verifier="));
                Json(json!({"access_token":"gemini-access-fixture","refresh_token":"gemini-refresh-fixture","expires_in":60})).into_response()
            }
        }
        "/oauth2/v2/userinfo" => Json(json!({"email":USER})).into_response(),
        "/v1alpha:fetchConfig" => CONFIG.into_response(),
        "/v1alpha:fetchQuotaStatus" => QUOTA.into_response(),
        "/v1internal:loadCodeAssist" => {
            let data: Value = serde_json::from_slice(&body).unwrap();
            let project = data["cloudaicompanionProject"].as_str().unwrap_or("discovered-project");
            Json(json!({"currentTier":{"id":"standard-tier","name":"Standard"},"cloudaicompanionProject":{"id":project}})).into_response()
        }
        "/v1internal:fetchAvailableModels" => Json(json!({"models":{"claude-sonnet-4-6":{}}})).into_response(),
        "/v1internal:listExperiments" => Json(json!({"flags":[]})).into_response(),
        "/v1internal:retrieveUserQuota" if serde_json::from_slice::<Value>(&body).unwrap()["project"] == "old-project" => {
            Json(json!({"buckets":[{"modelId":"gemini-3-flash", "remainingFraction":0.0, "resetTime":RESET}]})).into_response()
        }
        "/v1internal:retrieveUserQuota" => Json(json!({"buckets":[]})).into_response(),
        "/v1internal:streamGenerateContent" if String::from_utf8_lossy(&body).contains("quota-fixture")
            && serde_json::from_slice::<Value>(&body).unwrap()["model"] == "gemini-3-flash" => (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "120")],
                Json(json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Quota exhausted for this account"}})),
            ).into_response(),
        "/v1beta:streamGenerateContent"
            if serde_json::from_slice::<Value>(&body).unwrap()["aicode"]["experience"]
                == "gemini-3.7-flash-low" => (
                StatusCode::TOO_MANY_REQUESTS,
                Json(json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"Quota exhausted for this account"}})),
            ).into_response(),
        "/v1beta:streamGenerateContent" | "/v1internal:streamGenerateContent"
            if String::from_utf8_lossy(&body).contains("unversioned-fixture") => (
                [("content-type", "text/event-stream")],
                "data: {\"response\":{\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"fixture response\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":7,\"candidatesTokenCount\":3,\"totalTokenCount\":10}}}\n\n",
            ).into_response(),
        "/v1beta:streamGenerateContent" | "/v1internal:streamGenerateContent" => (
            [("content-type", "text/event-stream")],
            "data: {\"response\":{\"modelVersion\":\"fixture-model\",\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"fixture response\"}]},\"finishReason\":\"STOP\"}]}}\n\n",
        ).into_response(),
        _ => StatusCode::NOT_FOUND.into_response(),
    };
    vendor.0.lock().unwrap().push(Hit { path, bearer, body });
    reply
}

async fn listen(router: Router) -> (SocketAddrV4, JoinHandle<()>) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let SocketAddr::V4(address) = socket.local_addr().unwrap() else {
        panic!("IPv4 fixture");
    };
    assert!(Loopback::new(address).is_some());
    let task = tokio::spawn(async move {
        axum::serve(
            socket,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (address, task)
}

type Fixture = (
    TestSandbox,
    Arc<Runtime>,
    Vendor,
    SocketAddrV4,
    JoinHandle<()>,
);

async fn runtime(rows: Value) -> Fixture {
    runtime_with(rows, Router::new()).await
}

async fn runtime_with(rows: Value, routes: Router) -> Fixture {
    let h = TestSandbox::new();
    Inputs::initialize(h.home(), Default::default()).unwrap();
    let store = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    let mut gemini = gemini::provider();
    gemini
        .models
        .extend(["gemini-3.5-flash".into(), "gemini-3.1-pro-preview".into()]);
    store.insert(gemini).unwrap();
    let mut agy = antigravity::provider();
    agy.models
        .extend(["gemini-3.7-flash".into(), "claude-sonnet-4-6".into()]);
    store.insert(agy).unwrap();
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    let seen = Vendor::default();
    let (address, task) = listen(
        Router::new()
            .fallback(upstream)
            .with_state(seen.clone())
            .merge(routes),
    )
    .await;
    let rt = Runtime::open(h.home(), Arc::new(Fixed))
        .unwrap()
        .with_google_fixture(Loopback::new(address).unwrap())
        .with_legacy_antigravity_client(
            "agy-legacy-client-fixture".into(),
            "agy-legacy-secret-fixture".into(),
        )
        .unwrap();
    (h, Arc::new(rt), seen, address, task)
}

fn key(provider: &str, id: &str) -> AccountKey {
    AccountKey {
        provider: provider.into(),
        id: id.into(),
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap()
}

async fn ask(
    client: &reqwest::Client,
    address: SocketAddrV4,
    model: &str,
    effort: &str,
) -> reqwest::Response {
    ask_prompt(client, address, model, effort, "fixture prompt").await
}

async fn ask_prompt(
    client: &reqwest::Client,
    address: SocketAddrV4,
    model: &str,
    effort: &str,
    prompt: &str,
) -> reqwest::Response {
    client.post(format!("http://{address}/v1/chat/completions")).json(&json!({
        "model": model, "reasoning_effort": effort, "messages": [{"role":"user", "content":prompt}],
    })).send().await.unwrap_or_else(|err| panic!("request for {model} with effort {effort:?}: {err:?}"))
}

fn gemini_row() -> Value {
    json!({"id":"gemini-fixture","user":USER,"agent":"gemini","on":true,
        "auth":{"access_token":"gemini-access-fixture","refresh_token":"gemini-refresh-fixture","expiry_date":1}})
}

fn agy_row() -> Value {
    json!({"id":"agy-fixture","user":USER,"agent":"antigravity","on":true,"agyUnified":json!({
        "token":{"access_token":"agy-access-fixture","refresh_token":"agy-refresh-fixture","expiry":"2030-01-01T00:00:00Z"},
        "unified":true,"id_token_email":USER,"tier_display_name":"Fixture tier",
    }).to_string()})
}

#[tokio::test]
async fn gemini_independent_login_and_rotation_preserve_project_setting() {
    let (h, rt, seen, _, vendor) = runtime(json!([])).await;
    let hosts = Registry::builtins(&rt).hosts(rt.clone());
    let scope = Scope {
        session: "fixture".into(),
        target: key("gemini", ""),
    };
    let login = hosts.sign_ins.add(scope.clone(), None).await.unwrap();
    let url: url::Url = login.sign_in_url.unwrap().parse().unwrap();
    let params: BTreeMap<_, _> = url.query_pairs().collect();
    assert_eq!(params["code_challenge_method"], "S256");
    assert!(params["scope"].contains("cloud-platform"));
    let mut callback: url::Url = params["redirect_uri"].parse().unwrap();
    callback
        .query_pairs_mut()
        .append_pair("code", "fixture-code")
        .append_pair("state", &params["state"]);
    hosts
        .sign_ins
        .submit(&scope, &login.login_id, callback.as_str())
        .unwrap();
    hosts
        .sign_ins
        .wait_done(&scope, &login.login_id)
        .await
        .unwrap();
    let result = hosts.sign_ins.status(&scope, &login.login_id).unwrap();
    assert!(matches!(result.state, LoginState::Connected));
    let target = key("gemini", &result.account_id);
    google_project::Edit::open(h.home(), Arc::new(Fixed), "gemini", USER)
        .unwrap()
        .set("private-project")
        .unwrap();
    rt.reload().unwrap();
    let store = rt.pin().accounts.as_ref().unwrap().saved("gemini").unwrap();
    let old = gemini::Auth::saved(&store.get(&target).unwrap()).unwrap();
    let renewed = hosts
        .renewals
        .renew(target.clone(), old.observed(USER).unwrap())
        .await
        .unwrap();
    assert_eq!(renewed.access.0, b"gemini-renewed-fixture");
    let row = store.get(&target).unwrap();
    assert_eq!(google_project::saved(&row, "").unwrap(), "private-project");
    assert_eq!(
        gemini::Auth::saved(&row).unwrap().refresh_token,
        "gemini-refresh-fixture"
    );
    assert_eq!(
        seen.0
            .lock()
            .unwrap()
            .iter()
            .filter(|h| h.path == "/token")
            .count(),
        2
    );
    hosts.sign_ins.shutdown().await;
    hosts.renewals.shutdown().await;
    vendor.abort();
}

#[tokio::test]
async fn independent_gemini_requests_use_project_edits_and_wire_mapping() {
    let (h, rt, seen, vendor_address, vendor) = runtime(json!([gemini_row()])).await;
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{vendor_address}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let client = client();
    for (edit, expected) in [
        (None, "discovered-project"),
        (Some(" written-project "), "written-project"),
        (Some("  "), "discovered-project"),
    ] {
        if let Some(edit) = edit {
            let args = [
                "accounts",
                "project",
                "gemini",
                " SEAT@EXAMPLE.INVALID ",
                edit,
            ];
            let cli = moepie_cli::parse::parse(args.into_iter().map(Into::into).collect()).unwrap();
            let moepie_cli::Command::Management(cmd) = cli.command else {
                panic!("accounts project must use the management command");
            };
            cmd.execute(h.home(), Fixed.now()).unwrap();
        }
        let response = ask(&client, address, "gemini/gemini-3.5-flash", "low").await;
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(text.contains("fixture response"), "{text}");
        let generated = seen.generated();
        let request = generated.last().unwrap();
        assert_eq!(request["project"], expected);
        assert_eq!(request["model"], "gemini-3-flash");
        assert!(request["user_prompt_id"].is_string());
    }
    gateway.abort();
    running.shutdown().await.unwrap();
    assert!(
        seen.0
            .lock()
            .unwrap()
            .iter()
            .filter(|h| h.path == "/v1internal:streamGenerateContent")
            .all(|h| h.bearer == "Bearer gemini-renewed-fixture")
    );
    vendor.abort();
}

#[tokio::test]
async fn unified_forward_uses_selected_experience_and_acp_never_downgrades_to_http() {
    let (h, rt, seen, vendor_address, vendor) = runtime(json!([agy_row()])).await;
    let running = Running::with_host(rt.clone(), Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{vendor_address}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let client = client();
    let response = tokio::time::timeout(
        Duration::from_secs(8),
        ask(&client, address, "antigravity/claude-sonnet-4-6", "low"),
    )
    .await
    .unwrap_or_else(|_| {
        let hits = seen.0.lock().unwrap();
        panic!(
            "AI Code request timed out after fixture paths {:?}",
            hits.iter().map(|hit| hit.path.as_str()).collect::<Vec<_>>()
        );
    });
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let generated = seen.generated();
    assert_eq!(generated.len(), 1);
    assert_eq!(generated[0]["aicode"]["experience"], "claude-sonnet-4-6");
    assert!(generated[0].get("project").is_none() && generated[0].get("request").is_none());
    let usage = google_usage(&rt, &key("antigravity", "agy-fixture"))
        .await
        .unwrap();
    assert_eq!(usage.plan, "Fixture tier");
    let windows = quota::allowance(&usage.windows, &BTreeMap::new());
    assert_eq!(
        windows.full("gemini-3.7-flash", 100., Fixed.now()),
        Some(RESET.parse().unwrap())
    );
    assert_eq!(windows.full("claude-sonnet-4-6", 100., Fixed.now()), None);
    let flash = "antigravity/gemini-3.7-flash";
    let first = ask(&client, address, flash, "low").await;
    assert_eq!(first.status(), StatusCode::TOO_MANY_REQUESTS);
    let rested = ask(&client, address, flash, "low").await;
    assert_eq!(rested.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(rested.headers()["retry-after"], "18000");
    let hits = seen.generated();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[1]["aicode"]["experience"], "gemini-3.7-flash-low");
    let other = ask(&client, address, "antigravity/claude-sonnet-4-6", "low").await;
    assert_eq!(other.status(), StatusCode::OK);
    let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    let providers = file.snapshot();
    let revision = providers.get("antigravity").unwrap().revision();
    file.update("antigravity", &revision, |p| {
        p.accounts
            .insert("defaultMode".into(), to_raw_value("acp").unwrap());
        Ok(())
    })
    .unwrap();
    rt.reload().unwrap();
    let unavailable = ask(&client, address, "antigravity/claude-sonnet-4-6", "").await;
    assert!(!unavailable.status().is_success());
    assert_eq!(seen.generated().len(), 3);
    gateway.abort();
    running.shutdown().await.unwrap();
    vendor.abort();
}

#[tokio::test]
async fn first_quota_response_rests_only_gemini_model_and_disabled_agy_cannot_send() {
    let mut disabled = agy_row();
    disabled["on"] = json!(false);
    let (_h, rt, seen, vendor_address, vendor) = runtime(json!([gemini_row(), disabled])).await;
    let running = Running::with_host(rt, Default::default(), None, |r| {
        Workers::with_metadata(r, format!("http://{vendor_address}/metadata"))
    })
    .await
    .unwrap();
    let (address, gateway) = listen(moepie_gateway::routes(running.gateway.clone())).await;
    let client = client();
    let flash = "gemini/gemini-3.5-flash";
    let first = ask_prompt(&client, address, flash, "low", "quota-fixture").await;
    assert_eq!(first.status(), StatusCode::TOO_MANY_REQUESTS);
    let again = ask(&client, address, flash, "low").await;
    assert_eq!(again.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(seen.generated().len(), 1);
    let other = ask(&client, address, "gemini/gemini-3.1-pro-preview", "low").await;
    let status = other.status();
    let text = other.text().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{text}");
    let agy = ask(&client, address, "antigravity/claude-sonnet-4-6", "low").await;
    assert!(!agy.status().is_success());
    assert_eq!(seen.generated().len(), 2);
    gateway.abort();
    running.shutdown().await.unwrap();
    vendor.abort();
}

#[test]
fn project_edits_reject_stale_or_ambiguous_rows_and_preserve_other_agents() {
    let h = TestSandbox::new();
    let path = h.path("logins.json");
    let mut gemini = gemini_row();
    gemini["unrelated"] = json!({"nested": [1, 2]});
    gemini["auth"]["project"] = json!("old-nested-project");
    let agy = agy_row();
    fs::write(&path, json!([gemini, agy]).to_string()).unwrap();
    let open = || google_project::Edit::open(h.home(), Arc::new(Fixed), "gemini", USER);
    let stale = open().unwrap();
    open().unwrap().set("expected-project").unwrap();
    assert!(matches!(
        stale.set("stale-project"),
        Err(moepie_core::accounts::Error::Conflict)
    ));
    let rows: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(rows[0]["project"], "expected-project");
    assert_eq!(rows[0]["unrelated"], gemini["unrelated"]);
    assert_eq!(rows[1], agy);
    open().unwrap().set("").unwrap();
    let mut rows: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(rows[0].get("project").is_none());
    assert!(rows[0]["auth"].get("project").is_none());
    assert_eq!(
        rows[0]["auth"]["refresh_token"],
        gemini["auth"]["refresh_token"]
    );
    assert_eq!(rows[1], agy);
    let mut duplicate = gemini.clone();
    duplicate["id"] = json!("second-gemini");
    duplicate["user"] = json!("SEAT@EXAMPLE.INVALID");
    rows.as_array_mut().unwrap().push(duplicate);
    let before = rows.to_string();
    fs::write(&path, &before).unwrap();
    assert!(matches!(
        open(),
        Err(moepie_core::accounts::Error::Conflict)
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn variant_catalog_and_cli_windows_use_model_families() {
    let models = models::decode(CONFIG.as_bytes()).unwrap();
    assert_eq!(models.len(), 3);
    let flash = models::catalog(&models)
        .into_iter()
        .find(|m| m.id == "gemini-3.7-flash")
        .unwrap();
    assert_eq!(flash.efforts, ["low", "high"]);
    assert_eq!(flash.context, 900);
    assert_eq!(
        antigravity::models::pick(&models, &flash.id, "low")
            .unwrap()
            .model
            .id,
        "gemini-3.7-flash-low"
    );
    assert_eq!(
        models::pick(&models, "claude-sonnet-4-6", "low")
            .unwrap()
            .model
            .id,
        "claude-sonnet-4-6"
    );
    let body = json!({"status":"SUCCESS","command":{"name":"usage","data":{"groups":[
        {"displayName":"Gemini 3.7 Flash Models","buckets":[{"window":"5h","remainingFraction":0,"resetTime":RESET}]},
        {"displayName":"Gemini Models","buckets":[{"window":"5h","remainingFraction":0.5,"resetTime":RESET}]},
        {"displayName":"All Models","buckets":[{"window":"unrelated","remainingFraction":0}]}
    ]}}});
    let observed = quota::from_cli(&serde_json::to_vec(&body).unwrap(), &models).unwrap();
    let allowance = quota::allowance(
        &observed,
        &BTreeMap::from([("flash-alias".into(), flash.id)]),
    );
    assert_eq!(allowance.for_model("flash-alias", Fixed.now()).0, 100.);
    assert_eq!(allowance.for_model("claude-sonnet-4-6", Fixed.now()).0, 0.);
}
