//! Exercise independent model routes through one production listener.
use super::*;
use moepie_core::{accounts::copilot, providers::ProviderSettings, routes::groups::GroupFile};
use moepie_gateway::copilot::Loopback;

#[path = "codex_fallback.rs"]
mod fallback;

const KEY_PROVIDER: &str = "coexistence-key";
const KEY_MODEL: &str = "key-only-model";
const UPSTREAM_KEY: &str = "sk-coexistence-fixture";

async fn start(vendor: &Vendor) -> (Rig, access::Credential) {
    let rig = Rig::start(vendor, false).await;
    let logins = rig.home.path("logins.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&logins).unwrap()).unwrap();
    saved.as_array_mut().unwrap().truncate(1);
    fs::write(logins, saved.to_string()).unwrap();
    insert_key_provider(&rig.home, vendor);
    rig.runtime.reload().unwrap();
    let key = issue_key(
        &rig,
        format!("{KEY_PROVIDER}/{KEY_MODEL}"),
        Accounts::default(),
    );
    (rig, key)
}

fn insert_key_provider(home: &TestSandbox, vendor: &Vendor) {
    let mut provider = ProviderSettings::new(KEY_PROVIDER);
    provider.endpoints.chat = Some(format!("http://{}/v1", vendor.addr));
    provider.proxy = Some("direct".into());
    provider.models.push(KEY_MODEL.into());
    provider.add_keys(&[UPSTREAM_KEY], None).unwrap();
    ProviderFile::open(&home.path("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();
}

fn issue_key(rig: &Rig, model: String, accounts: Accounts) -> access::Credential {
    rig.control
        .keys()
        .issue(
            None,
            Issue {
                name: "coexistence-caller".into(),
                ttl: MIN_TTL,
                models: vec![model],
                accounts,
                ..Default::default()
            },
            SystemClock.now(),
        )
        .unwrap()
}

async fn key_turn(rig: &Rig, key: &access::Credential) -> reqwest::Response {
    let at = rig.control.address().unwrap();
    rig.client
        .post(format!("http://{at}/v1/chat/completions"))
        .header("x-magpie-page-port", "1")
        .bearer_auth(key.secret())
        .json(&json!({
            "model": format!("{KEY_PROVIDER}/{KEY_MODEL}"),
            "messages": [{"role":"user","content":"direct Key fixture"}]
        }))
        .send()
        .await
        .unwrap()
}

async fn assert_key_reply(vendor: &Vendor, response: reqwest::Response, attempts: usize) {
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "api fixture");

    let calls = vendor.calls.api.lock().unwrap();
    assert_eq!(calls.len(), attempts);
    let (headers, body) = calls.last().unwrap();
    assert_eq!(headers["authorization"], format!("Bearer {UPSTREAM_KEY}"));
    assert!(!headers.contains_key("chatgpt-account-id"));
    let sent: Value = serde_json::from_slice(body).unwrap();
    assert_eq!(sent["model"], KEY_MODEL);
}

async fn stop_vendor(mut vendor: Vendor) {
    vendor.task.abort();
    assert!((&mut vendor.task).await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn direct_key_turn_skips_idle_and_in_flight_codex_usage() {
    let vendor = Vendor::start(Expiry::None, 100).await;
    let (rig, key) = start(&vendor).await;
    let codex = rig.key(Some("one"));
    fs::write(
        rig.home.path("settings.json"),
        json!({"codexNoCredits":[MAIL]}).to_string(),
    )
    .unwrap();
    let (mut entered, resume) = RequestPause::arm(&vendor.calls.pause_usage);

    let response = Rig::before_quota_deadline(async {
        tokio::select! {
            result = &mut entered => {
                result.unwrap();
                panic!("a direct Key turn started a Codex usage GET");
            }
            reply = key_turn(&rig, &key) => reply,
        }
    })
    .await;
    assert_key_reply(&vendor, response, 1).await;
    assert!(vendor.calls.usage.lock().unwrap().is_empty());

    let held = Rig::before_quota_deadline(async {
        let (held, ()) = tokio::join!(rig.turn(&codex, Some("one"), false), async {
            entered.await.unwrap();
            let response = key_turn(&rig, &key).await;
            assert_key_reply(&vendor, response, 2).await;
            assert_eq!(
                *vendor.calls.usage.lock().unwrap(),
                [("ws-one".into(), "Bearer stale-one".into())]
            );
            resume.send(()).unwrap();
        });
        held
    })
    .await;
    assert_eq!(held.status(), StatusCode::TOO_MANY_REQUESTS);
    let _ = held.bytes().await.unwrap();
    rig.shutdown().await;
    assert_eq!(vendor.calls.usage.lock().unwrap().len(), 1);
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    stop_vendor(vendor).await;
}

#[tokio::test]
async fn direct_key_turn_survives_malformed_codex_credits_policy() {
    let vendor = Vendor::start(Expiry::None, 0).await;
    let (rig, key) = start(&vendor).await;
    let codex = rig.key(Some("one"));
    fs::write(
        rig.home.path("settings.json"),
        br#"{"codexNoCredits":false}"#,
    )
    .unwrap();

    let unavailable = rig.turn(&codex, None, false).await;
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    let _ = unavailable.bytes().await.unwrap();
    let response = key_turn(&rig, &key).await;
    assert_key_reply(&vendor, response, 1).await;
    rig.shutdown().await;
    assert!(vendor.calls.usage.lock().unwrap().is_empty());
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    stop_vendor(vendor).await;
}

const COPILOT_MODEL: &str = "copilot-coexistence-model";
const COPILOT_SEAT: &str = "fixture-copilot";
const COPILOT_OAUTH: &str = "fixture-github-oauth";
const COPILOT_SESSION: &str = "fixture-copilot-session";
const MIXED_GROUP: &str = "subscription-coexistence";
const GROUP_CODEX_MODEL: &str = "gpt-5.3-codex";
const BEFORE_CODEX_WAIT: Duration = Duration::from_secs(3);

#[derive(Default)]
struct CopilotCalls {
    usage: Mutex<Vec<String>>,
    pause_usage: Mutex<Option<RequestPause>>,
    posts: Mutex<Vec<(axum::http::HeaderMap, Value)>>,
}

fn copilot_routes(calls: &Arc<CopilotCalls>) -> Router {
    let usage = calls.clone();
    let turns = calls.clone();
    Router::new()
        .route(
            "/copilot_internal/user",
            get(move |headers: axum::http::HeaderMap| async move {
                let auth = headers["authorization"].to_str().unwrap().to_owned();
                usage.usage.lock().unwrap().push(auth);
                RequestPause::wait(&usage.pause_usage).await;
                Json(json!({
                    "copilot_plan":"enterprise",
                    "quota_snapshots":{"premium_interactions":{"percent_remaining":80}}
                }))
            }),
        )
        .route(
            "/copilot_internal/v2/token",
            get(|headers: axum::http::HeaderMap| async move {
                assert_eq!(headers["authorization"], format!("token {COPILOT_OAUTH}"));
                Json(json!({
                    "token": COPILOT_SESSION,
                    "expires_at": SystemClock.now().as_second() + 3600
                }))
            }),
        )
        .route(
            "/models",
            get(|| async {
                Json(json!({"data":[{
                    "id":COPILOT_MODEL,
                    "model_picker_enabled":true,
                    "capabilities":{"type":"chat"},
                    "supported_endpoints":["/chat/completions"]
                }]}))
            }),
        )
        .route(
            "/chat/completions",
            post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| async move {
                turns.posts.lock().unwrap().push((headers, body));
                let chunk = json!({
                    "id":"copilot-fixture", "created":1, "model":COPILOT_MODEL,
                    "choices":[{"index":0,"delta":{"role":"assistant","content":"copilot fixture"},"finish_reason":null}]
                });
                let stop = json!({
                    "id":"copilot-fixture", "created":1, "model":COPILOT_MODEL,
                    "choices":[{"index":0,"delta":{},"finish_reason":"stop"}]
                });
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\n\ndata: {stop}\n\ndata: [DONE]\n\n"),
                )
            }),
        )
}

fn mixed_home(vendor: &Vendor) -> TestSandbox {
    let home = Rig::prepare_home(vendor, [0, 0], &[MODEL, GROUP_CODEX_MODEL]);
    insert_key_provider(&home, vendor);
    let mut provider = copilot::provider();
    provider.models.push(COPILOT_MODEL.into());
    provider.proxy = Some("direct".into());
    ProviderFile::open(&home.path("v2/providers.json"))
        .unwrap()
        .insert(provider)
        .unwrap();

    let logins = home.path("logins.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&logins).unwrap()).unwrap();
    saved.as_array_mut().unwrap().push(json!({
        "agent":"copilot", "id":COPILOT_SEAT, "user":"fixture-copilot", "on":true,
        "auth":{"host":"", "oauth_token":COPILOT_OAUTH}
    }));
    fs::write(logins, saved.to_string()).unwrap();
    fs::write(
        home.path("settings.json"),
        json!({"codexNoCredits":[MAIL]}).to_string(),
    )
    .unwrap();
    let groups = GroupFile::open(&home.path("v2/groups.json")).unwrap();
    groups
        .replace(
            &groups.snapshot().revision(),
            serde_json::from_value(json!({"groups":[{
                "id": MIXED_GROUP, "routing": "order",
                "members": [format!("codex/{GROUP_CODEX_MODEL}"), format!("copilot/{COPILOT_MODEL}")]
            }]}))
            .unwrap(),
        )
        .unwrap();
    home
}

fn mixed_key(rig: &Rig) -> access::Credential {
    // Only seat one can serve the group's Codex member. The direct request
    // uses seat two and a different model with no fallback through this group.
    let accounts = Accounts::resolve(
        &["codex/one".into(), format!("copilot/{COPILOT_SEAT}")],
        &[
            AccountRef {
                provider: "codex",
                id: "one",
                label: MAIL,
            },
            AccountRef {
                provider: "copilot",
                id: COPILOT_SEAT,
                label: COPILOT_SEAT,
            },
        ],
    )
    .unwrap();
    issue_key(rig, format!("group/{MIXED_GROUP}"), accounts)
}

async fn mixed_turn(rig: &Rig, key: &access::Credential) -> reqwest::Response {
    let at = rig.control.address().unwrap();
    rig.client
        .post(format!("http://{at}/v1/chat/completions"))
        .header("x-magpie-page-port", "1")
        .bearer_auth(key.secret())
        .json(&json!({
            "model": format!("group/{MIXED_GROUP}"), "stream":true,
            "messages":[{"role":"user","content":"mixed subscription fixture"}]
        }))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn mixed_group_reads_both_quotas_without_delaying_direct_turns() {
    let copilot = Arc::new(CopilotCalls::default());
    let vendor = Vendor::with_routes(Expiry::None, 100, copilot_routes(&copilot)).await;
    *vendor.calls.first_usage.lock().unwrap() = Some(json!({
        "plan_type":"team", "credits":{"has_credits":true,"balance":"10"},
        "rate_limit":{
            "primary_window":{"used_percent":100,"limit_window_seconds":18000,"reset_after_seconds":3600},
            "secondary_window":{"used_percent":100,"limit_window_seconds":604800,"reset_after_seconds":86400}
        }
    }));
    let fixture = Loopback::new(vendor.addr).unwrap();
    let rig = Rig::open_with_copilot(&vendor, mixed_home(&vendor), Some(fixture)).await;
    let key = issue_key(
        &rig,
        format!("{KEY_PROVIDER}/{KEY_MODEL}"),
        Accounts::default(),
    );
    let group = mixed_key(&rig);
    let direct_codex = rig.key(Some("two"));
    let held_codex = rig.key(Some("one"));
    let (mut codex_entered, codex_resume) = RequestPause::arm(&vendor.calls.pause_usage);
    let (mut copilot_entered, copilot_resume) = RequestPause::arm(&copilot.pause_usage);

    Rig::with_routing_clock_paused(BEFORE_CODEX_WAIT, async {
        let reply = tokio::select! {
            _ = &mut codex_entered => panic!("a direct Key turn queried Codex usage"),
            _ = &mut copilot_entered => panic!("a direct Key turn queried Copilot usage"),
            reply = key_turn(&rig, &key) => reply,
        };
        assert_key_reply(&vendor, reply, 1).await;
        assert!(vendor.calls.usage.lock().unwrap().is_empty());
        assert!(copilot.usage.lock().unwrap().is_empty());
    })
    .await;

    Rig::with_routing_clock_paused(BEFORE_CODEX_WAIT, async {
        let mut turn = std::pin::pin!(mixed_turn(&rig, &group));
        let both_entered = async { tokio::join!(codex_entered, copilot_entered) };
        tokio::select! {
            (codex, copilot) = both_entered => {
                codex.unwrap();
                copilot.unwrap();
            }
            reply = &mut turn => panic!("group replied before both quota GETs: {}", reply.status()),
        }
        assert!((rig.first_usage)().is_none());
        codex_resume.send(()).unwrap();

        let direct = rig.turn(&direct_codex, Some("two"), false).await;
        assert_eq!(direct.status(), StatusCode::OK);
        let body: Value = direct.json().await.unwrap();
        assert_eq!(body["choices"][0]["message"]["content"], "ok");
        copilot_resume.send(()).unwrap();

        let reply = turn.await;
        assert_eq!(reply.status(), StatusCode::OK);
        assert!(reply.text().await.unwrap().contains("copilot fixture"));
        assert_eq!((rig.first_usage)(), Some(100.));

        let held = rig.turn(&held_codex, Some("one"), false).await;
        assert_eq!(held.status(), StatusCode::TOO_MANY_REQUESTS);
        let _ = held.bytes().await.unwrap();
    })
    .await;

    rig.shutdown().await;
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [("ws-one".into(), "Bearer stale-one".into())]
    );
    assert_eq!(
        *copilot.usage.lock().unwrap(),
        [format!("token {COPILOT_OAUTH}")]
    );
    {
        let codex = vendor.calls.posts.lock().unwrap();
        assert_eq!(codex.len(), 1);
        assert_eq!(codex[0].0["chatgpt-account-id"], "ws-two");
        let copilot = copilot.posts.lock().unwrap();
        assert_eq!(copilot.len(), 1);
        assert_eq!(
            copilot[0].0["authorization"],
            format!("Bearer {COPILOT_SESSION}")
        );
        assert_eq!(copilot[0].1["model"], COPILOT_MODEL);
    }
    stop_vendor(vendor).await;
}
