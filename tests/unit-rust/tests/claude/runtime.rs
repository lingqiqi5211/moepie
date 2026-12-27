use super::accounts::{get, key, put, row, setup};
use moepie_core::{
    accounts::{
        Mode, Store,
        claude::{self, Cli, Location},
    },
    clock::{SystemClock, Timestamp},
    gateway_settings::{GatewaySettings, Inputs},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_server::live::Runtime;
use serde_json::{json, value::to_raw_value};
use std::{fs, path::Path, sync::Arc};

fn open(root: &Path) -> Runtime {
    let home = Location::home(root, Some(&root.join("home")), None).unwrap();
    let cli = Cli {
        root: root.into(),
        executable: root.join("absent"),
        opener: root.join("absent"),
        security: None,
        loopback: true,
    };
    Runtime::with_local_accounts(root, Arc::new(SystemClock), None, home, cli).unwrap()
}

#[tokio::test]
async fn virtual_discovery_yields_to_explicit_definition() {
    let (tmp, _) = setup();
    let root = tmp.path();
    Inputs::initialize(root, GatewaySettings::default()).unwrap();
    let path = root.join("v2/providers.json");
    let before = fs::read(&path).unwrap();
    let rt = open(root);
    assert!(
        rt.pin()
            .generation
            .providers
            .get("claude")
            .unwrap()
            .account_only
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    let mut explicit = ProviderSettings::new("claude");
    explicit.endpoints.chat = Some("https://relay.invalid/v1".into());
    ProviderFile::open(&path).unwrap().insert(explicit).unwrap();
    let saved = fs::read(&path).unwrap();
    rt.reload().unwrap();
    let frame = rt.pin();
    assert!(
        !frame
            .generation
            .providers
            .get("claude")
            .unwrap()
            .account_only
    );
    assert!(frame.accounts.is_none());
    assert_eq!(fs::read(path).unwrap(), saved);
}

#[tokio::test]
async fn switch_only_exposes_active_seat_and_keeps_corrupt_home_unchanged() {
    let (tmp, _) = setup();
    let root = tmp.path();
    Inputs::initialize(root, GatewaySettings::default()).unwrap();
    let mut p = claude::provider();
    p.accounts
        .insert("switchOnly".into(), to_raw_value(&true).unwrap());
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(p)
        .unwrap();
    let rt = open(root);
    let active = || {
        let frame = rt.pin();
        let snap = frame
            .accounts
            .as_ref()
            .unwrap()
            .snapshot(&frame.generation.providers, Timestamp::UNIX_EPOCH)
            .unwrap();
        let rows = &snap.accounts["claude"];
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.mode == Mode::Switch));
        rows.iter()
            .filter(|r| r.login.active)
            .map(|r| r.login.key.clone())
            .collect::<Vec<_>>()
    };
    assert!(active().is_empty());
    let host = rt.claude_accounts().unwrap();
    host.switch(&key("b")).await.unwrap();
    rt.reload().unwrap();
    assert_eq!(active(), [key("b")]);
    let path = root.join("home/.credentials.json");
    let before = fs::read(root.join("logins.json")).unwrap();
    fs::write(&path, b"{").unwrap();
    rt.reload().unwrap();
    assert_eq!(active(), [key("b")]);
    assert!(host.switch(&key("a")).await.is_err());
    assert_eq!(fs::read(&path).unwrap(), b"{");
    assert_eq!(fs::read(root.join("logins.json")).unwrap(), before);
    put(&path, &row("b")["auth"]);
    put(
        root.join("home/.claude.json"),
        &json!({"oauthAccount":row("a")["profile"]}),
    );
    assert!(host.discover().await.is_err());
    assert_eq!(get(&path), row("b")["auth"]);
}
