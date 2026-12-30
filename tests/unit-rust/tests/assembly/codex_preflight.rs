//! Exercise the backend before ordinary turn planning and account discovery.
use super::*;

const COMPACT: &str = "/backend-api/codex/responses/compact";

async fn post_model(
    rig: &Rig,
    key: &access::Credential,
    path: &str,
    model: &str,
) -> reqwest::Response {
    let addr = rig.control.address().unwrap();
    rig.client
        .post(format!("http://{addr}{path}"))
        .header("x-magpie-page-port", "1")
        .header("user-agent", "codex_cli_rs/0.180.0")
        .header("version", "0.180.0")
        .bearer_auth(key.secret())
        .json(&json!({"model":model, "input":"synthetic prompt", "stream":true}))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn backend_responses_observe_only_the_granted_workspace() {
    let vendor = Vendor::start(Expiry::None, 5).await;
    let rig = Rig::with_caps(&vendor, [80, 80]).await;
    let key = rig.key(Some("two"));
    let reply = Rig::before_quota_deadline(post_model(&rig, &key, RESPONSES, MODEL)).await;
    let status = reply.status();
    let text = reply.text().await.unwrap();
    rig.shutdown().await;
    let calls = vendor.calls.clone();
    stop_vendor(vendor).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("response.completed"));
    assert_eq!(
        *calls.usage.lock().unwrap(),
        [("ws-two".into(), "Bearer second".into())]
    );
    let sent = calls.posts.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0["chatgpt-account-id"], "ws-two");
}

#[tokio::test]
async fn compact_observes_the_direct_seat_but_not_a_permitted_fallback() {
    let copilot = Arc::new(CopilotCalls::default());
    let compact = Arc::new(Mutex::new(Vec::new()));
    let sent = compact.clone();
    let routes = copilot_routes(&copilot).route(
        COMPACT,
        post(move |h: axum::http::HeaderMap| async move {
            sent.lock().unwrap().push(h);
            Json(json!({
                "id":"resp_compact", "status":"completed",
                "output":[{"type":"compaction", "encrypted_content":"fixture-checkpoint"}],
                "usage":{"input_tokens":8, "output_tokens":2}
            }))
        }),
    );
    let vendor = Vendor::with_routes(Expiry::None, 10, routes).await;
    let home = mixed_home(&vendor);
    let cfg = GatewayFile::open(home.home()).unwrap();
    let old = cfg.snapshot();
    let mut settings = old.settings.clone();
    let fallback = format!("copilot/{COPILOT_MODEL}");
    settings.fallback = vec![fallback.clone()];
    cfg.replace(&old.revision(), settings).unwrap();
    let fixture = Loopback::new(vendor.addr).unwrap();
    let rig = Rig::open_with_copilot(&vendor, home, Some(fixture)).await;
    assert!(
        rig.runtime
            .pin()
            .generation
            .groups
            .fallback_ids("codex")
            .contains(&fallback)
    );
    let key = rig
        .control
        .keys()
        .issue(
            None,
            Issue {
                models: vec![format!("codex/{MODEL}"), fallback],
                accounts: Accounts::default(),
                ..scope()
            },
            SystemClock.now(),
        )
        .unwrap();
    *vendor.calls.first_usage.lock().unwrap() = Some(json!({
        "plan_type":"team", "credits":{"has_credits":true,"balance":"10"},
        "rate_limit":{"primary_window":{"used_percent":10,"limit_window_seconds":18000,"reset_after_seconds":3600}}
    }));
    let reply = Rig::before_quota_deadline(post_model(&rig, &key, COMPACT, MODEL)).await;
    let status = reply.status();
    let body: Value = reply.json().await.unwrap();
    rig.shutdown().await;
    let calls = vendor.calls.clone();
    stop_vendor(vendor).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["output"][0]["encrypted_content"], "fixture-checkpoint");
    assert_eq!(
        *calls.usage.lock().unwrap(),
        [("ws-one".into(), "Bearer stale-one".into())]
    );
    assert!(copilot.usage.lock().unwrap().is_empty());
    assert!(copilot.posts.lock().unwrap().is_empty());
    let sent = compact.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["chatgpt-account-id"], "ws-one");
}

fn single_held_home(vendor: &Vendor) -> TestSandbox {
    let home = Rig::prepare_home(vendor, [0, 0], &[MODEL]);
    let path = home.path("logins.json");
    let mut rows: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    rows.as_array_mut().unwrap().truncate(1);
    fs::write(path, rows.to_string()).unwrap();
    fs::write(
        home.path("settings.json"),
        json!({"codexNoCredits":[MAIL]}).to_string(),
    )
    .unwrap();
    home
}

#[tokio::test]
async fn native_dispatch_keeps_the_single_accounts_credit_hold_without_reading_usage() {
    use moepie_gateway::live::{Frame, ReadingScope, Subscriptions};

    let vendor = Vendor::start(Expiry::None, 5).await;
    let rig = Rig::open(&vendor, single_held_home(&vendor)).await;
    let active = rig.runtime.pin();
    let mut frame = Frame::new(active.generation.clone(), None);
    frame.subscriptions = Some(Arc::new(Subscriptions::new(
        active.accounts.clone().unwrap(),
    )));
    let now = SystemClock.now();
    let directory = rig
        .accounts
        .route_readings(&frame, now, ReadingScope::Directory)
        .await
        .unwrap();
    let dispatch = rig
        .accounts
        .route_readings(&frame, now, ReadingScope::CodexPolicy)
        .await
        .unwrap();
    assert_eq!(directory.accounts["codex"].len(), 1);
    assert!(directory.caps.is_empty());
    assert!(dispatch.caps["codex@one"].no_credits);
    assert!(!dispatch.caps["codex@one"].unread.is_empty());
    assert!(dispatch.allowances.is_empty());
    drop(frame);
    drop(active);
    rig.shutdown().await;
    let calls = vendor.calls.clone();
    stop_vendor(vendor).await;
    assert!(calls.usage.lock().unwrap().is_empty());
}

// Keep the real quota host and subscription projection, but remove the relay
// transport. A dispatch regression must never send this request off the machine.
struct NativeProbe {
    gateway: moepie_gateway::Gateway,
    addr: SocketAddr,
    stop: oneshot::Sender<()>,
    task: JoinHandle<io::Result<()>>,
}

impl NativeProbe {
    async fn start(rig: &Rig) -> Self {
        use moepie_gateway::{
            Gateway, Services, Sockets,
            live::{Frame, Subscriptions},
        };
        let runtime = rig.runtime.clone();
        let mut services = Services::memory(Arc::new(SystemClock));
        services.accounts = Some(rig.accounts.clone());
        let gateway = Gateway::listen(
            move || {
                let active = runtime.pin();
                let mut frame = Frame::new(active.generation.clone(), None);
                frame.subscriptions = Some(Arc::new(Subscriptions::new(
                    active.accounts.clone().unwrap(),
                )));
                Arc::new(frame)
            },
            Sockets::default(),
            rig.client.clone(),
            services,
        );
        let socket = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = socket.local_addr().unwrap();
        let app = moepie_gateway::routes(gateway.clone());
        let (stop, shutdown) = oneshot::channel();
        let task = tokio::spawn(
            axum::serve(
                socket,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = shutdown.await;
            })
            .into_future(),
        );
        Self {
            gateway,
            addr,
            stop,
            task,
        }
    }

    fn request(&self, rig: &Rig, path: &str, model: &str) -> reqwest::RequestBuilder {
        rig.client
            .post(format!("http://{}{path}", self.addr))
            .header("user-agent", "codex_cli_rs/0.180.0")
            .json(&json!({"model":model, "input":"synthetic prompt", "stream":true}))
    }

    async fn shutdown(self) {
        self.stop.send(()).unwrap();
        timeout(Duration::from_secs(10), self.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        self.gateway.services().shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn unrestricted_native_dispatch_checks_credits_before_relay() {
    for path in [RESPONSES, COMPACT] {
        let vendor = Vendor::start(Expiry::None, 100).await;
        *vendor.calls.first_usage.lock().unwrap() = Some(json!({
            "plan_type":"team", "credits":{"has_credits":true,"balance":"10"},
            "rate_limit":{"secondary_window":{"used_percent":100,"limit_window_seconds":604800,"reset_after_seconds":3600}}
        }));
        let rig = Rig::open(&vendor, single_held_home(&vendor)).await;
        let probe = NativeProbe::start(&rig).await;
        let request = |model: &str| probe.request(&rig, path, model);
        let reply =
            Rig::before_quota_deadline(async { request(MODEL).send().await.unwrap() }).await;
        let status = reply.status();
        let body = reply.text().await.unwrap();
        // A failed policy read must not turn a managed model into a direct relay.
        fs::write(
            rig.home.path("settings.json"),
            br#"{"codexNoCredits":false}"#,
        )
        .unwrap();
        let unread = request(MODEL).send().await.unwrap();
        let unread_status = unread.status();
        let reason = unread.text().await.unwrap();
        let unmanaged = request("unlisted-native-fixture").send().await.unwrap();
        assert_eq!(unmanaged.status(), StatusCode::SERVICE_UNAVAILABLE);
        let relay = unmanaged.text().await.unwrap();
        let personal = request(MODEL)
            .bearer_auth("sk-fixture-personal")
            .send()
            .await
            .unwrap();
        assert_eq!(personal.status(), StatusCode::SERVICE_UNAVAILABLE);
        let personal = personal.text().await.unwrap();
        probe.shutdown().await;
        rig.shutdown().await;
        let calls = vendor.calls.clone();
        stop_vendor(vendor).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{path} {body}");
        assert_eq!(
            unread_status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{path} {reason}"
        );
        assert!(
            relay.contains("Codex transport unavailable"),
            "{path} {relay}"
        );
        assert!(
            personal.contains("Codex transport unavailable"),
            "{path} {personal}"
        );
        assert!(
            reason.contains("account directory unavailable"),
            "{path} {reason}"
        );
        assert_eq!(
            *calls.usage.lock().unwrap(),
            [("ws-one".into(), "Bearer stale-one".into())]
        );
        assert!(calls.posts.lock().unwrap().is_empty());
    }
}

async fn stale_login_probe(path: &str) {
    use moepie_core::accounts::Discovery;

    let vendor = Vendor::start(Expiry::None, 5).await;
    let rig = Rig::open(&vendor, single_held_home(&vendor)).await;
    let probe = NativeProbe::start(&rig).await;
    let logins = rig.home.path("logins.json");
    let saved = fs::read(&logins).unwrap();
    fs::write(&logins, b"[").unwrap();
    rig.runtime.reload().unwrap();
    let active = rig.runtime.pin();
    let directory = active
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&active.generation.local_inputs, SystemClock.now())
        .unwrap();
    assert_eq!(directory.discovery, Discovery::Stale);
    assert_eq!(directory.accounts["codex"].len(), 1);
    assert!(
        active
            .generation
            .groups
            .lookup(&format!("codex/{MODEL}"))
            .is_some()
    );
    drop(active);
    let response = probe.request(&rig, path, MODEL).send().await.unwrap();
    let status = response.status();
    let message = response.text().await.unwrap();
    let reads = vendor.calls.usage.lock().unwrap().len();
    let posts = vendor.calls.posts.lock().unwrap().len();
    fs::write(logins, saved).unwrap();
    rig.runtime.reload().unwrap();
    let restored = probe.request(&rig, RESPONSES, MODEL).send().await.unwrap();
    let restored_status = restored.status();
    let answer = restored.text().await.unwrap();
    probe.shutdown().await;
    rig.shutdown().await;
    let calls = vendor.calls.clone();
    stop_vendor(vendor).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path} {message}");
    assert!(
        message.contains("account directory unavailable"),
        "{path} {message}"
    );
    assert_eq!((reads, posts), (0, 0));
    assert_eq!(restored_status, StatusCode::OK, "{answer}");
    assert!(answer.contains("response.completed"));
    assert_eq!(calls.usage.lock().unwrap().len(), 1);
    assert_eq!(calls.posts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn stale_logins_cannot_relay_a_managed_turn() {
    stale_login_probe(RESPONSES).await;
}

#[tokio::test]
async fn stale_logins_cannot_relay_a_managed_compaction() {
    stale_login_probe(COMPACT).await;
}

#[tokio::test]
async fn backend_refuses_spending_paid_credits_after_scoped_admission() {
    let vendor = Vendor::start(Expiry::None, 100).await;
    let home = configured(&vendor, PathToCodex::Explicit);
    *vendor.calls.first_usage.lock().unwrap() = Some(json!({
        "plan_type":"team", "credits":{"has_credits":true,"balance":"10"},
        "rate_limit":{"secondary_window":{"used_percent":100,"limit_window_seconds":604800,"reset_after_seconds":3600}}
    }));
    let rig = Rig::open(&vendor, home).await;
    let key = rig.key(Some("one"));
    let reply = Rig::before_quota_deadline(post_model(&rig, &key, RESPONSES, MODEL)).await;
    let status = reply.status();
    reply.bytes().await.unwrap();
    rig.shutdown().await;
    let calls = vendor.calls.clone();
    stop_vendor(vendor).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        *calls.usage.lock().unwrap(),
        [("ws-one".into(), "Bearer stale-one".into())]
    );
    assert!(calls.posts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn backend_denied_native_model_never_reads_another_subscription() {
    let copilot = Arc::new(CopilotCalls::default());
    let vendor = Vendor::with_routes(Expiry::None, 5, copilot_routes(&copilot)).await;
    let fixture = Loopback::new(vendor.addr).unwrap();
    let rig = Rig::open_with_copilot(&vendor, mixed_home(&vendor), Some(fixture)).await;
    let key = issue_key(
        &rig,
        format!("{KEY_PROVIDER}/{KEY_MODEL}"),
        Accounts::default(),
    );
    for path in [RESPONSES, COMPACT] {
        let reply = post_model(&rig, &key, path, MODEL).await;
        assert_eq!(reply.status(), StatusCode::FORBIDDEN, "{path}");
        reply.bytes().await.unwrap();
    }
    rig.shutdown().await;
    let calls = vendor.calls.clone();
    stop_vendor(vendor).await;
    assert!(calls.usage.lock().unwrap().is_empty());
    assert!(copilot.usage.lock().unwrap().is_empty());
    assert!(calls.posts.lock().unwrap().is_empty());
    assert!(copilot.posts.lock().unwrap().is_empty());
}

async fn discover(path: &str) {
    let vendor = Vendor::start(Expiry::None, 5).await;
    let rig = Rig::with_caps(&vendor, [80, 80]).await;
    let keys = rig.control.keys();
    let key = keys.add("directory", NewKey::Generated).unwrap();
    for edit in [
        Edit::Quotas(true),
        Edit::Models(vec![format!("codex/{MODEL}")]),
        Edit::Accounts(seat("two")),
    ] {
        keys.edit(
            &key.key.id,
            &keys.list().unwrap().revision,
            edit,
            SystemClock.now(),
        )
        .unwrap();
    }
    let addr = rig.control.address().unwrap();
    let reply = rig
        .client
        .get(format!("http://{addr}{path}"))
        .header("x-magpie-page-port", "1")
        .bearer_auth(key.secret())
        .send()
        .await
        .unwrap();
    let status = reply.status();
    let body: Value = reply.json().await.unwrap();
    rig.shutdown().await;
    let calls = vendor.calls.clone();
    stop_vendor(vendor).await;
    assert_eq!(status, StatusCode::OK, "{path} {body}");
    if path.starts_with("/v1/magpie/accounts") {
        assert_eq!(body["data"].as_array().unwrap().len(), 1);
        assert_eq!(body["data"][0]["id"], "two");
    } else {
        assert!(
            body["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["slug"] == format!("codex/{MODEL}"))
        );
    }
    assert!(calls.usage.lock().unwrap().is_empty(), "{path}");
    assert!(calls.posts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn backend_catalog_uses_only_the_account_directory() {
    discover(MODELS).await;
}

#[tokio::test]
async fn provider_catalog_uses_only_the_account_directory() {
    discover("/v1/codex/models").await;
}

#[tokio::test]
async fn account_list_uses_only_the_account_directory() {
    discover("/v1/magpie/accounts?provider=codex&models=1").await;
}

#[tokio::test]
async fn disabled_primary_does_not_probe_an_enabled_fallback() {
    let vendor = Vendor::start(Expiry::None, 5).await;
    let home = configured(&vendor, PathToCodex::Explicit);
    let cfg = GatewayFile::open(home.home()).unwrap();
    let old = cfg.snapshot();
    let mut settings = old.settings.clone();
    settings
        .preferences
        .disabled_models
        .push(format!("{KEY_PROVIDER}/{KEY_MODEL}"));
    cfg.replace(&old.revision(), settings).unwrap();
    let rig = Rig::open(&vendor, home).await;
    let groups = &rig.runtime.pin().generation.groups;
    assert!(groups.model_disabled(KEY_PROVIDER, KEY_MODEL));
    assert!(
        groups
            .fallback_ids(KEY_PROVIDER)
            .contains(&format!("codex/{MODEL}"))
    );
    let key = rig
        .control
        .keys()
        .issue(None, scope(), SystemClock.now())
        .unwrap();
    let reply = key_turn(&rig, &key).await;
    let status = reply.status();
    reply.bytes().await.unwrap();
    rig.shutdown().await;
    let calls = vendor.calls.clone();
    stop_vendor(vendor).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(calls.usage.lock().unwrap().is_empty());
    assert!(calls.api.lock().unwrap().is_empty());
}

#[tokio::test]
async fn decision_only_model_does_not_probe_a_chat_fallback() {
    const DECIDER: &str = "jev-fixture";
    let vendor = Vendor::start(Expiry::None, 5).await;
    let home = configured(&vendor, PathToCodex::Explicit);
    let store = ProviderFile::open(&home.path("v2/providers.json")).unwrap();
    let revision = store.snapshot().get(KEY_PROVIDER).unwrap().revision();
    store
        .update(KEY_PROVIDER, &revision, |p| {
            p.models.push(DECIDER.into());
            p.decide = p.endpoints.chat.clone();
            Ok(())
        })
        .unwrap();
    // A picked ID alone does not publish classifier metadata. Seed the same
    // mixed catalog the provider would have returned to a listing request.
    use moepie_core::catalog::{Live, LiveCache, Model};
    LiveCache::new(&home.path("v2"), KEY_PROVIDER)
        .store(Live {
            models: [KEY_MODEL, DECIDER]
                .map(|id| Model {
                    id: id.to_owned(),
                    ..Default::default()
                })
                .into(),
            fetched_at: Some(SystemClock.now().to_string()),
            ..Default::default()
        })
        .unwrap();
    let rig = Rig::open(&vendor, home).await;
    let generation = &rig.runtime.pin().generation;
    assert!(
        generation
            .catalog
            .listing(KEY_PROVIDER)
            .unwrap()
            .decision(DECIDER)
            .is_some()
    );
    assert!(
        generation
            .groups
            .fallback_ids(KEY_PROVIDER)
            .contains(&format!("codex/{MODEL}"))
    );
    let model = format!("{KEY_PROVIDER}/{DECIDER}");
    let key = rig
        .control
        .keys()
        .issue(
            None,
            Issue {
                models: vec![model.clone(), format!("codex/{MODEL}")],
                ..scope()
            },
            SystemClock.now(),
        )
        .unwrap();
    let status = model_turn(&rig, &key, &model).await;
    rig.shutdown().await;
    let calls = vendor.calls.clone();
    stop_vendor(vendor).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(calls.usage.lock().unwrap().is_empty());
    assert!(calls.api.lock().unwrap().is_empty());
}
