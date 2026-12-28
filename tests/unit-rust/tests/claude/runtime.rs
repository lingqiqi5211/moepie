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
    open_at(root, home)
}

fn open_at(root: &Path, home: Location) -> Runtime {
    let cli = Cli {
        root: root.into(),
        executable: root.join("absent"),
        opener: root.join("absent"),
        security: None,
        loopback: true,
    };
    Runtime::with_local_accounts(root, Arc::new(SystemClock), None, home, cli).unwrap()
}

#[test]
fn startup_without_claude_leaves_the_user_home_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("store");
    let user_home = tmp.path().join("user-home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&user_home).unwrap();
    Inputs::initialize(&root, GatewaySettings::default()).unwrap();
    let location = Location::home(&user_home, None, None).unwrap();
    let rt = open_at(&root, location);
    assert!(rt.pin().generation.providers.get("claude").is_none());
    assert!(fs::read_dir(&user_home).unwrap().next().is_none());
}

#[tokio::test]
async fn disabled_claude_does_not_write_home_locks_or_credentials() {
    use moepie_core::accounts::{Error, claude::Purpose};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("store");
    let user_home = tmp.path().join("user-home");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&user_home).unwrap();
    Inputs::initialize(&root, GatewaySettings::default()).unwrap();
    put(
        root.join("settings.json"),
        &json!({"noAccountDiscovery":true}),
    );
    put(root.join("logins.json"), &json!([row("a")]));
    let before = fs::read(root.join("logins.json")).unwrap();
    let rt = open_at(&root, Location::home(&user_home, None, None).unwrap());
    assert!(rt.pin().generation.providers.get("claude").is_none());
    let host = rt.claude_accounts().unwrap();
    assert!(matches!(host.discover().await, Err(Error::DiscoveryOff)));
    assert!(matches!(
        host.switch(&key("a")).await,
        Err(Error::DiscoveryOff)
    ));
    assert!(matches!(
        host.forget(&key("a")).await,
        Err(Error::DiscoveryOff)
    ));
    assert!(matches!(
        host.prepare_run(&key("a"), Purpose::Reply).await,
        Err(Error::DiscoveryOff)
    ));
    assert_eq!(fs::read(root.join("logins.json")).unwrap(), before);
    assert!(fs::read_dir(&user_home).unwrap().next().is_none());
}

#[tokio::test]
async fn configured_home_can_be_read_without_sibling_lock_access() {
    use moepie_core::accounts::claude::Purpose;
    let (tmp, _) = setup();
    let root = tmp.path();
    Inputs::initialize(root, GatewaySettings::default()).unwrap();
    let parent = root.join("config-container");
    let config = parent.join("home");
    fs::create_dir_all(&config).unwrap();
    put(config.join(".credentials.json"), &row("a")["auth"]);
    put(
        config.join(".claude.json"),
        &json!({"oauthAccount":row("a")["profile"]}),
    );
    let sibling = parent.join("home.admit.lock");
    fs::create_dir(&sibling).unwrap();
    #[cfg(unix)]
    let original = {
        use std::os::unix::fs::PermissionsExt;
        let original = fs::metadata(&parent).unwrap().permissions();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
        original
    };
    let rt = open_at(root, Location::home(root, Some(&config), None).unwrap());
    let host = rt.claude_accounts().unwrap();
    let run = host.prepare_run(&key("a"), Purpose::Reply).await;
    #[cfg(unix)]
    fs::set_permissions(&parent, original).unwrap();
    assert!(rt.pin().generation.providers.get("claude").is_some());
    let run = run.unwrap();
    assert!(run.active());
    run.finish(false).await.unwrap();
    assert!(sibling.is_dir());
    assert!(config.join(".moepie-claude-locks/admit.lock").is_file());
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

#[test]
fn targeted_claude_login_cannot_create_a_different_account() {
    use moepie_core::logins::{Error, Ticket};

    let (tmp, _) = setup();
    let root = tmp.path();
    Inputs::initialize(root, GatewaySettings::default()).unwrap();
    let providers = root.join("v2/providers.json");
    let file = ProviderFile::open(&providers).unwrap();
    file.insert(claude::provider()).unwrap();
    let revision = file.snapshot().get("claude").unwrap().revision();
    let rt = open(root);
    let path = root.join("logins.json");
    let before = fs::read(&path).unwrap();
    let config = fs::read(&providers).unwrap();
    let ticket = |id| {
        Ticket::begin(
            rt.pin().accounts.clone().unwrap(),
            key(id),
            revision.clone(),
            None,
        )
        .unwrap()
        .with_naming(Some(claude::naming))
    };
    let incoming = claude::setup_connection("sk-ant-oat-test-new-owner").unwrap();
    let result = ticket("a").commit(
        incoming.clone(),
        Timestamp::UNIX_EPOCH,
        claude::seat,
        || panic!("a different account must be rejected before claiming the login"),
    );
    assert!(matches!(result, Err(Error::Conflict)));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read(&providers).unwrap(), config);

    // The same connection is valid when the caller explicitly adds an account.
    let receipt = ticket("")
        .commit(incoming, Timestamp::UNIX_EPOCH, claude::seat, || true)
        .unwrap();
    let saved = get(&path);
    let rows = saved.as_array().unwrap();
    assert_eq!(rows.len(), 4);
    for id in ["a", "b", "c"] {
        assert!(rows.contains(&row(id)));
    }
    let added = rows.iter().find(|r| r["id"] == receipt.key.id).unwrap();
    assert_eq!(added["agent"], "claude");
    assert_eq!(added["auth"]["setupToken"], "sk-ant-oat-test-new-owner");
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
