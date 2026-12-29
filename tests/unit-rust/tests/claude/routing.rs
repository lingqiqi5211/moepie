use super::accounts::{key, put, row, setup};
use moepie_core::{
    accounts::{
        Discovery, Error, Library, Store,
        claude::{self, Cli, Limit, Location, Purpose},
        codex::Codex,
    },
    clock::{Clock, SystemClock, Timestamp},
    gateway_settings::Inputs,
    providers::{ProviderFile, ProviderStore},
};
use moepie_server::{Running, live::Runtime, refresh::Workers};
use serde_json::{json, value::to_raw_value};
use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};
use tokio::{net::TcpListener, sync::oneshot};

const MODEL: &str = "claude-sonnet-4-6";
const OTHER: &str = "claude-opus-4-6";
const SLOT: &str = "SeatA";

fn login() -> serde_json::Value {
    let mut saved = row("a");
    saved["id"] = SLOT.into();
    saved
}

fn runtime(root: &Path, codex: Option<Codex>) -> Arc<Runtime> {
    Inputs::initialize(root, Default::default()).unwrap();
    put(root.join("logins.json"), &json!([login()]));
    let mut provider = claude::provider();
    provider.proxy = Some("direct".into());
    provider.models.extend([MODEL.to_owned(), OTHER.to_owned()]);
    provider.billing.insert(
        "accountCaps".into(),
        to_raw_value(&json!({"me@example.invalid":80})).unwrap(),
    );
    let providers = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
    providers.insert(provider).unwrap();
    if codex.is_some() {
        providers
            .insert(moepie_core::accounts::codex::provider())
            .unwrap();
    }
    let cli = Cli {
        root: root.into(),
        executable: root.join("no-cli"),
        opener: root.join("no-browser"),
        security: None,
        loopback: true,
    };
    let home = Location::home(root, Some(&root.join("home")), None).unwrap();
    Arc::new(Runtime::with_local_accounts(root, Arc::new(SystemClock), codex, home, cli).unwrap())
}

async fn observe(rt: &Runtime, kind: &str, reset: Timestamp) {
    let host = rt.claude_accounts().unwrap();
    let run = host.prepare_run(&key(SLOT), Purpose::Reply).await.unwrap();
    run.observe_limits(&[Limit {
        kind,
        used: 0.91,
        resets: Some(reset),
    }])
    .unwrap();
    run.finish(false).await.unwrap();
    assert!(host.kept(&key(SLOT)).is_some());
}

async fn turn(addr: SocketAddr, model: &str) -> (u16, String) {
    let reply = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(12))
        .build()
        .unwrap()
        .post(format!("http://{addr}/v1/messages"))
        .json(&json!({"model":format!("claude/{model}"), "max_tokens":8,
            "messages":[{"role":"user","content":"synthetic"}]}))
        .send()
        .await
        .unwrap();
    (reply.status().as_u16(), reply.text().await.unwrap())
}

async fn check_routing(rt: Arc<Runtime>, root: &Path, with_codex: bool) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    let running = Running::with_host(rt.clone(), Default::default(), None, |rt| {
        Workers::with_metadata(rt, format!("http://{addr}/no-metadata"))
    })
    .await
    .unwrap();
    let router = moepie_gateway::routes(running.gateway.clone());
    let (stop, rx) = oneshot::channel();
    let task = tokio::spawn(
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async {
            let _ = rx.await;
        })
        .into_future(),
    );
    let before = turn(addr, MODEL).await;
    let now = SystemClock.now();
    let future = now + jiff::SignedDuration::from_secs(3600);
    observe(&rt, "seven_day_sonnet", future).await;
    // The shared host also serves Copilot after a reload, even without Codex.
    let source = running.gateway.services().accounts.as_ref().unwrap();
    {
        let frame = rt.pin();
        assert_eq!(
            frame.generation.providers.get("codex").is_some(),
            with_codex
        );
        let projected = source.readings(&frame.generation, now).await.unwrap();
        let limits = &projected.allowances["claude@seata"].limits;
        assert_eq!(limits.len(), 1);
        assert_eq!(limits[0].model, "sonnet");
        assert_eq!(limits[0].resets, Some(future));
        assert_eq!(limits[0].used, 91.);
        assert!(limits[0].partial);
    }
    let scoped = turn(addr, MODEL).await;
    let other = turn(addr, OTHER).await;
    observe(&rt, "five_hour", future).await;
    let shared = turn(addr, OTHER).await;
    observe(&rt, "five_hour", now).await;
    let elapsed = turn(addr, OTHER).await;
    let still_scoped = turn(addr, MODEL).await;
    let mut changed = login();
    changed["profile"]["organizationUuid"] = "replacement-team".into();
    put(root.join("logins.json"), &json!([changed]));
    rt.reload().unwrap();
    assert!(rt.claude_accounts().unwrap().kept(&key(SLOT)).is_none());
    let replaced = turn(addr, MODEL).await;
    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
    running.shutdown().await.unwrap();
    for (status, body) in [scoped, shared, still_scoped] {
        assert_eq!(status, 429, "{body}");
        assert!(body.contains("usage cap reached"), "{body}");
    }
    for (status, body) in [before, other, elapsed, replaced] {
        assert_ne!(status, 429, "{body}");
        assert!(!body.contains("usage cap reached"), "{body}");
    }
}

#[tokio::test]
async fn pinned_claude_owners_do_not_exchange_readings_across_reload() {
    let (tmp, _) = setup();
    let root = tmp.path();
    let rt = runtime(root, None);
    let snapshot = || {
        let frame = rt.pin();
        frame
            .accounts
            .as_ref()
            .unwrap()
            .snapshot(&frame.generation.providers, SystemClock.now())
            .unwrap()
    };
    let host = rt.claude_accounts().unwrap();
    let usage = host.cached_usage();
    let first = snapshot();
    let until = SystemClock.now() + jiff::SignedDuration::from_secs(900);
    observe(&rt, "seven_day_opus", until).await;
    assert_eq!(usage.readings(&first)[0].1.windows[0].model, "opus");

    let path = root.join("logins.json");
    let mut replacement = login();
    replacement["profile"]["organizationUuid"] = "another-team".into();
    put(&path, &json!([replacement]));
    rt.reload().unwrap();
    let second = snapshot();
    assert!(usage.readings(&second).is_empty());
    // Replacing just the saved row leaves the old organization in the CLI directory.
    assert!(matches!(
        host.prepare_run(&key(SLOT), Purpose::Reply).await,
        Err(Error::Conflict)
    ));
    let dir = claude::account_dir(root, "me@example.invalid");
    put(
        dir.join(".claude.json"),
        &json!({"oauthAccount":replacement["profile"]}),
    );
    observe(&rt, "seven_day_sonnet", until).await;
    assert!(usage.readings(&first).is_empty());
    let readings = usage.readings(&second);
    assert_eq!(readings.len(), 1);
    assert_eq!(readings[0].1.windows.len(), 1);
    assert_eq!(readings[0].1.windows[0].model, "sonnet");

    std::fs::write(&path, b"[").unwrap();
    rt.reload().unwrap();
    let damaged = snapshot();
    assert_eq!(damaged.discovery, Discovery::Stale);
    assert!(usage.readings(&damaged).is_empty());
    replacement["lapsed"] = "Sign in again".into();
    put(&path, &json!([replacement]));
    rt.reload().unwrap();
    let lapsed = snapshot();
    assert!(lapsed.accounts["claude"][0].login.lapsed.is_some());
    assert!(usage.readings(&lapsed).is_empty());
    assert_eq!(usage.readings(&second).len(), 1);
    host.invalidate(&key(SLOT));
    assert!(usage.readings(&second).is_empty());
}

#[tokio::test]
async fn rotation_keeps_the_owner_but_hidden_and_replaced_logins_cannot_claim_usage() {
    let (tmp, _) = setup();
    let root = tmp.path();
    let rt = runtime(root, None);
    let usage = rt.claude_accounts().unwrap().cached_usage();
    let until = SystemClock.now() + jiff::SignedDuration::from_secs(900);
    observe(&rt, "five_hour", until).await;
    let providers = rt.pin().generation.providers.clone();
    let cold = || {
        let now = SystemClock.now();
        Library::for_gateway(root, Arc::new(SystemClock), &providers, now, None)
            .unwrap()
            .snapshot(&providers, now)
            .unwrap()
    };
    let path = root.join("logins.json");
    let mut rotated = login();
    rotated["auth"]["claudeAiOauth"]["accessToken"] = "rotated".into();
    let mut shadow = login();
    shadow["profile"]["accountUuid"] = "replacement".into();
    shadow["hidden"] = "removed".into();
    put(&path, &json!([rotated, shadow]));
    let updated = cold();
    assert_eq!(updated.accounts["claude"].len(), 1);
    let samples = usage.readings(&updated);
    assert_eq!(samples.len(), 1);
    assert_eq!(samples[0].0, key(SLOT));
    assert_eq!(samples[0].1.windows[0].used, 91.);
    put(&path, &json!([shadow]));
    assert!(usage.readings(&cold()).is_empty());
    shadow["hidden"] = "".into();
    put(&path, &json!([shadow]));
    assert!(usage.readings(&cold()).is_empty());

    put(root.join("logins.json.bak"), &json!([rotated]));
    std::fs::write(&path, b"[").unwrap();
    let recovered = cold();
    assert_eq!(recovered.discovery, Discovery::Recovered);
    assert_eq!(usage.readings(&recovered).len(), 1);
    put(
        root.join("settings.json"),
        &json!({"noAccountDiscovery":true}),
    );
    let disabled = cold();
    assert_eq!(disabled.discovery, Discovery::Disabled);
    assert!(usage.readings(&disabled).is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), b"[");
}

#[tokio::test]
async fn claude_limits_apply_to_the_next_turn_only_for_the_same_owner_and_model() {
    let (tmp, _) = setup();
    check_routing(runtime(tmp.path(), None), tmp.path(), false).await;
}

#[tokio::test]
async fn codex_readings_preserve_claude_limits() {
    let (tmp, _) = setup();
    let codex = Codex::isolated(tmp.path(), tmp.path().join(".codex"), None);
    check_routing(runtime(tmp.path(), Some(codex)), tmp.path(), true).await;
}
