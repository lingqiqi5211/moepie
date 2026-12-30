//! A direct Key request can reach a managed subscription through two paths.
use super::*;
use moepie_core::{
    access::{Edit, NewKey},
    clock::TimeZone,
    gateway_settings::GatewayFile,
};

#[path = "codex_preflight.rs"]
mod preflight;

#[derive(Clone, Copy, Debug)]
enum PathToCodex {
    Explicit,
    ContainingGroup,
}

fn routes() -> Vec<String> {
    vec![
        format!("{KEY_PROVIDER}/{KEY_MODEL}"),
        format!("codex/{MODEL}"),
    ]
}

fn seat(id: &str) -> Accounts {
    Accounts::resolve(
        &[format!("codex/{id}")],
        &[AccountRef {
            provider: "codex",
            id,
            label: id,
        }],
    )
    .unwrap()
}

fn configured(vendor: &Vendor, path: PathToCodex) -> TestSandbox {
    // Keep another model routable when the requested Codex model is disabled.
    let home = Rig::prepare_home(vendor, [0, 0], &[MODEL, GROUP_CODEX_MODEL]);
    insert_key_provider(&home, vendor);
    fs::write(
        home.path("settings.json"),
        json!({"codexNoCredits":[MAIL]}).to_string(),
    )
    .unwrap();
    match path {
        PathToCodex::Explicit => {
            let store = GatewayFile::open(home.home()).unwrap();
            let old = store.snapshot();
            let mut settings = old.settings.clone();
            settings.fallback = vec![format!("codex/{MODEL}")];
            store.replace(&old.revision(), settings).unwrap();
        }
        PathToCodex::ContainingGroup => {
            let groups = GroupFile::open(&home.path("v2/groups.json")).unwrap();
            groups
                .replace(
                    &groups.snapshot().revision(),
                    serde_json::from_value(json!({"groups":[{
                        "id":"after-key-cap", "routing":"order", "members":routes()
                    }]}))
                    .unwrap(),
                )
                .unwrap();
        }
    }
    home
}

fn exhaust_key_budget(home: &TestSandbox) {
    let store = ProviderFile::open(&home.path("v2/providers.json")).unwrap();
    let revision = store.snapshot().get(KEY_PROVIDER).unwrap().revision();
    store
        .update(KEY_PROVIDER, &revision, |p| {
            p.billing.insert(
                "budgets".into(),
                to_raw_value(&json!([{"period":"month","usd":1}])).unwrap(),
            );
            Ok(())
        })
        .unwrap();
    let db = SqliteLedger::open(&home.path("v2")).unwrap();
    let spent = Record {
        provider: KEY_PROVIDER.into(),
        model: KEY_MODEL.into(),
        cost: Some(2.),
        input: 10,
        status: 200,
        ..Record::start(SystemClock.now(), &TimeZone::system())
    };
    db.try_append(spent.recorded().unwrap()).unwrap();
    db.flush().unwrap();
    db.close().unwrap();
    let rows = Rig::read_ledger(home);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].provider, KEY_PROVIDER);
    assert_eq!(rows[0].cost, Some(2.));
}

fn scope() -> Issue {
    Issue {
        name: "fallback caller".into(),
        ttl: MIN_TTL,
        models: routes(),
        accounts: seat("one"),
        ..Default::default()
    }
}

async fn check_credit_hold(path: PathToCodex) {
    for used in [100, 10] {
        let vendor = Vendor::start(Expiry::None, used).await;
        *vendor.calls.first_usage.lock().unwrap() = Some(json!({
            "plan_type":"team", "credits":{"has_credits":true,"balance":"10"},
            "rate_limit":{
                "primary_window":{"used_percent":used,"limit_window_seconds":18000,"reset_after_seconds":3600},
                "secondary_window":{"used_percent":used,"limit_window_seconds":604800,"reset_after_seconds":86400}
            }
        }));
        let home = configured(&vendor, path);
        exhaust_key_budget(&home);
        let rig = Rig::open(&vendor, home).await;
        let key = rig
            .control
            .keys()
            .issue(None, scope(), SystemClock.now())
            .unwrap();
        let reply = key_turn(&rig, &key).await;
        let status = reply.status();
        let body: Value = reply.json().await.unwrap();
        rig.shutdown().await;
        assert!(vendor.calls.api.lock().unwrap().is_empty(), "{path:?}");
        assert_eq!(
            *vendor.calls.usage.lock().unwrap(),
            [("ws-one".into(), "Bearer stale-one".into())],
            "{path:?}"
        );
        if used == 100 {
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{path:?}");
            assert!(vendor.calls.posts.lock().unwrap().is_empty());
        } else {
            assert_eq!(status, StatusCode::OK, "{path:?}");
            assert_eq!(body["choices"][0]["message"]["content"], "ok");
            let posts = vendor.calls.posts.lock().unwrap();
            assert_eq!(posts.len(), 1);
            assert_eq!(posts[0].0["chatgpt-account-id"], "ws-one");
        }
        stop_vendor(vendor).await;
    }
}

#[tokio::test]
async fn direct_fallback_checks_subscription_before_spending_credits() {
    check_credit_hold(PathToCodex::Explicit).await;
}

#[tokio::test]
async fn implicit_group_after_key_budget_checks_subscription_before_spending_credits() {
    check_credit_hold(PathToCodex::ContainingGroup).await;
}

#[tokio::test]
async fn disabled_fallback_model_never_starts_a_quota_lookup() {
    let vendor = Vendor::start(Expiry::None, 100).await;
    let home = configured(&vendor, PathToCodex::Explicit);
    let store = GatewayFile::open(home.home()).unwrap();
    let old = store.snapshot();
    let mut settings = old.settings.clone();
    settings
        .preferences
        .disabled_models
        .push(format!("codex/{MODEL}"));
    store.replace(&old.revision(), settings).unwrap();
    let rig = Rig::open(&vendor, home).await;
    let active = rig.runtime.pin();
    let groups = &active.generation.groups;
    assert!(groups.model_disabled("codex", MODEL));
    assert!(
        groups
            .route(&format!("codex/{GROUP_CODEX_MODEL}"))
            .is_some()
    );
    let key = rig
        .control
        .keys()
        .issue(None, scope(), SystemClock.now())
        .unwrap();
    assert_key_reply(&vendor, key_turn(&rig, &key).await, 1).await;
    assert!(
        vendor.calls.usage.lock().unwrap().is_empty(),
        "queried a disabled fallback"
    );
    let status = model_turn(&rig, &key, &format!("codex/{MODEL}")).await;
    rig.shutdown().await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(
        vendor.calls.usage.lock().unwrap().is_empty(),
        "queried a disabled direct model"
    );
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    stop_vendor(vendor).await;
}

async fn model_turn(rig: &Rig, key: &access::Credential, model: &str) -> StatusCode {
    let at = rig.control.address().unwrap();
    let response = rig
        .client
        .post(format!("http://{at}/v1/chat/completions"))
        .header("x-magpie-page-port", "1")
        .bearer_auth(key.secret())
        .json(&json!({
            "model": model, "messages": [{"role":"user","content":"check scope"}]
        }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    response.bytes().await.unwrap();
    status
}

#[tokio::test]
async fn a_key_cannot_query_quotas_for_an_unauthorized_fallback_member() {
    for path in [PathToCodex::Explicit, PathToCodex::ContainingGroup] {
        let vendor = Vendor::start(Expiry::None, 100).await;
        let rig = Rig::open(&vendor, configured(&vendor, path)).await;
        let key = issue_key(
            &rig,
            format!("{KEY_PROVIDER}/{KEY_MODEL}"),
            Accounts::default(),
        );
        assert_key_reply(&vendor, key_turn(&rig, &key).await, 1).await;
        rig.shutdown().await;
        assert!(vendor.calls.usage.lock().unwrap().is_empty(), "{path:?}");
        assert!(vendor.calls.posts.lock().unwrap().is_empty());
        stop_vendor(vendor).await;
    }
}

#[tokio::test]
async fn denied_root_group_never_starts_a_quota_lookup() {
    let vendor = Vendor::start(Expiry::None, 100).await;
    let rig = Rig::open(&vendor, configured(&vendor, PathToCodex::ContainingGroup)).await;
    let key = issue_key(
        &rig,
        format!("{KEY_PROVIDER}/{KEY_MODEL}"),
        Accounts::default(),
    );
    let status = model_turn(&rig, &key, "group/after-key-cap").await;
    rig.shutdown().await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(vendor.calls.usage.lock().unwrap().is_empty());
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    assert!(vendor.calls.api.lock().unwrap().is_empty());
    stop_vendor(vendor).await;
}

#[tokio::test]
async fn only_the_permitted_codex_account_contributes_a_quota_read() {
    let vendor = Vendor::start(Expiry::None, 100).await;
    let rig = Rig::with_caps(&vendor, [80, 80]).await;
    let key = rig.key(Some("two"));
    let reply = rig.turn_before_quota_deadline(&key).await;
    let status = reply.status();
    let _ = reply.bytes().await.unwrap();
    rig.shutdown().await;
    let observed = vendor.calls.clone();
    stop_vendor(vendor).await;
    assert_eq!(status, StatusCode::OK);
    let calls = observed.usage.lock().unwrap();
    let ids: Vec<_> = calls.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["ws-two"]);
    let posts = observed.posts.lock().unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].0["chatgpt-account-id"], "ws-two");
}

#[tokio::test]
async fn only_the_permitted_copilot_account_contributes_a_quota_read() {
    let copilot = Arc::new(CopilotCalls::default());
    let vendor = Vendor::with_routes(Expiry::None, 5, copilot_routes(&copilot)).await;
    let home = mixed_home(&vendor);
    let logins = home.path("logins.json");
    let mut saved: Value = serde_json::from_slice(&fs::read(&logins).unwrap()).unwrap();
    saved.as_array_mut().unwrap().insert(
        0,
        json!({
            "agent":"copilot", "id":"other-copilot", "user":"other-user", "on":true,
            "auth":{"host":"", "oauth_token":"fixture-other"}
        }),
    );
    fs::write(logins, saved.to_string()).unwrap();
    let fixture = Loopback::new(vendor.addr).unwrap();
    let rig = Rig::open_with_copilot(&vendor, home, Some(fixture)).await;
    let reply = Rig::before_quota_deadline(mixed_turn(&rig, &mixed_key(&rig))).await;
    let status = reply.status();
    let _ = reply.bytes().await.unwrap();
    rig.shutdown().await;
    stop_vendor(vendor).await;
    assert_eq!(status, StatusCode::OK);
    let usage = copilot.usage.lock().unwrap();
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0], format!("token {COPILOT_OAUTH}"));
}

#[tokio::test]
async fn disjoint_delegated_accounts_never_start_a_quota_lookup() {
    let vendor = Vendor::start(Expiry::None, 100).await;
    let home = configured(&vendor, PathToCodex::ContainingGroup);
    let rig = Rig::open(&vendor, home).await;
    let keys = rig.control.keys();
    let parent = keys.add("issuer", NewKey::Generated).unwrap();
    let edit = |change| {
        keys.edit(
            &parent.key.id,
            &keys.list().unwrap().revision,
            change,
            SystemClock.now(),
        )
        .unwrap();
    };
    edit(Edit::Issues(true));
    edit(Edit::Models(routes()));
    let who = keys.check(parent.secret(), SystemClock.now()).unwrap();
    let child = keys.issue(Some(&who), scope(), SystemClock.now()).unwrap();
    edit(Edit::Accounts(seat("two")));
    let narrowed = keys.check(child.secret(), SystemClock.now()).unwrap();
    assert_eq!(narrowed.blocked_providers, ["codex"]);
    assert_key_reply(&vendor, key_turn(&rig, &child).await, 1).await;
    rig.shutdown().await;
    assert!(
        vendor.calls.usage.lock().unwrap().is_empty(),
        "queried a blocked provider"
    );
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
    stop_vendor(vendor).await;
}
