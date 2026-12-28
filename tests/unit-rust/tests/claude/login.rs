use super::{
    accounts::{executable, get, key, put},
    proxy_probe,
};
use moepie_core::{
    accounts::claude::{self, Cli},
    clock::SystemClock,
    gateway_settings::{GatewaySettings, Inputs},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_server::{
    live::Runtime,
    management::login::{LoginInput, LoginMethod, LoginProxy, LoginState},
    signin::{Registry, Scope, SignIns},
};
use serde_json::json;
use std::{fs, path::Path, sync::Arc, time::Duration};
use tokio::net::TcpListener;

#[test]
fn opener() {
    if let Some(text) = std::env::var_os("D1_SYNTHETIC_URL") {
        // Emit both links from the running helper. Starting a second test
        // binary under load can otherwise use the entire browser grace period.
        if let Ok(printed) = std::env::var("D1_PRINT_BEFORE_OPEN") {
            eprintln!("{printed}");
        }
        assert_eq!(claude::browser(std::slice::from_ref(&text)), Some(true));
        assert_eq!(claude::browser(&[text]), Some(false));
    }
}

fn fixture(root: &Path, port: u16, mode: &str) -> (SignIns, Scope) {
    let settings = GatewaySettings {
        proxy: "direct".into(),
        ..Default::default()
    };
    Inputs::initialize(root, settings).unwrap();
    let mut p = ProviderSettings::new("claude");
    p.account_only = true;
    p.models.push("test".into());
    p.proxy = Some("direct".into());
    if !mode.starts_with("first") {
        ProviderFile::open(&root.join("v2/providers.json"))
            .unwrap()
            .insert(p)
            .unwrap();
    }
    put(root.join("logins.json"), &json!([]));
    let opener = executable(
        root,
        "opener",
        &format!(
            r#"export D1_SYNTHETIC_URL="$1"
exec '{}' --exact login::opener --nocapture"#,
            std::env::current_exe().unwrap().display()
        ),
    );
    let script = r#"
# The shell can resolve a symlink in TMPDIR when it enters the directory.
[ . -ef "$CLAUDE_CONFIG_DIR" ] || exit 6
[ -z "${CLAUDE_CODE_OAUTH_TOKEN:-}${ANTHROPIC_BASE_URL:-}${ANTHROPIC_API_KEY:-}${ALL_PROXY:-}" ] || exit 7
if [ MODE = routed ]; then
  IFS= read -r expected < "${0%/*}/expected-proxy" || exit 7
  [ "$HTTPS_PROXY" = "$expected" ] && [ "$http_proxy" = "$HTTPS_PROXY" ] || exit 7
  PROBE_COMMAND || exit 7
else
  [ -z "${HTTPS_PROXY:-}${https_proxy:-}" ] || exit 7
fi
if [ "$*" = 'auth status --json' ]; then
  printf '%s\n' '{"loggedIn":true,"email":"test@example.invalid","orgId":"personal"}'
  exit 0
fi
[ "$*" = 'auth login --claudeai' ] || exit 8
base='https://claude.com/cai/oauth/authorize?state=only-this-attempt&redirect_uri='
case MODE in
  silent) exit 0;;
  short-only) printf '%s\n' 'https://claude.ai/oauth/authorize?z-synthetic-challenge' >&2; exit 0;;
  short-pending)
    printf '%s\n' 'https://claude.ai/oauth/authorize?z-synthetic-challenge' >&2
    printf '%s\n' '{"claudeAiOauth":{"accessToken":"synthetic-pending"}}' > .credentials.json
    printf '%s\n' "$$" > "${0%/*}/waiting-for-input"
    IFS= read -r reply || exec sleep 20
    exit 9;;
  short-first)
    printf '%s\n' 'https://claude.ai/oauth/authorize?z-synthetic-challenge' >&2
    "$BROWSER" "${base}http://localhost:PORT/callback";;
  short-last)
    "$BROWSER" "${base}http://localhost:PORT/callback"
    printf '%s\n' 'https://claude.ai/oauth/authorize?z-synthetic-challenge' >&2;;
  short-printed)
    printf '%s\n' 'https://claude.ai/oauth/authorize?z-synthetic-challenge'
    printf '%s\n' "${base}https://platform.claude.com/oauth/code/callback";;
  printed) printf '%s\n' "${base}https://platform.claude.com/oauth/code/callback" >&2;;
  printed-ansi) printf '\033[36m\033[4m%s\033[24m\033[0m\n' "${base}https://platform.claude.com/oauth/code/callback" >&2;;
  printed-eof) printf '%s' "${base}https://platform.claude.com/oauth/code/callback" >&2; exec 2>&-;;
  printed-first)
    D1_PRINT_BEFORE_OPEN="${base}https://platform.claude.com/oauth/code/callback" \
      "$BROWSER" "${base}http://localhost:PORT/callback";;
  printed-last)
    "$BROWSER" "${base}http://localhost:PORT/callback"
    printf '%s\n' "${base}https://platform.claude.com/oauth/code/callback" >&2;;
  *) "$BROWSER" "${base}http://localhost:PORT/callback";;
esac
IFS= read -r reply
[ "$reply" = 'sample#only-this-attempt' ] || exit 9
if [ MODE = refused ]; then echo synthetic-sensitive-message >&2; exit 2; fi
printf '%s\n' '{"claudeAiOauth":{"accessToken":"synthetic-a","refreshToken":"synthetic-r","subscriptionType":"pro"}}' > .credentials.json
printf '%s\n' '{"oauthAccount":{"accountUuid":"synthetic-uuid","emailAddress":"test@example.invalid","organizationUuid":"personal"}}' > .claude.json
"#
    .replace("MODE", mode)
    .replace(":PORT/", &format!(":{port}/"))
    .replace("PROBE_COMMAND", &proxy_probe::command());
    let binary = if mode == "missing" {
        root.join("missing")
    } else {
        executable(root, "fake-claude", &script)
    };
    let security = (mode == "short-pending").then(|| {
        let helper = executable(
            root,
            "security",
            r#"
[ "$1" = delete-generic-password ] || exit 44
root=${0%/*}
IFS= read -r pid < "$root/waiting-for-input"
if kill -0 "$pid" 2>/dev/null; then exit 1; fi
printf '%s' "$3" > "$root/cleared-service"
"#,
        );
        claude::Security::new(helper, "synthetic")
    });
    let cli = Cli {
        root: root.into(),
        executable: binary,
        opener,
        security,
        loopback: true,
    };
    let home = claude::Location::home(root, Some(&root.join("home")), None).unwrap();
    let runtime = Arc::new(
        Runtime::with_local_accounts(root, Arc::new(SystemClock), None, home, cli).unwrap(),
    );
    (
        Registry::builtins(&runtime).sign_ins(runtime),
        Scope {
            session: "test".into(),
            target: key(""),
        },
    )
}

async fn printed_challenge(mode: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let alias = tmp.path().join("alias");
    fs::create_dir(tmp.path().join("data")).unwrap();
    std::os::unix::fs::symlink("data", &alias).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (host, scope) = fixture(&alias, listener.local_addr().unwrap().port(), mode);
    let start = host.add(scope.clone(), None).await.unwrap();
    assert_eq!(start.callback_port, None);
    assert!(!start.link_only);
    assert!(start.paste_callback);
    assert!(
        host.submit(&scope, &start.login_id, "sample#wrong")
            .is_err()
    );
    host.submit(&scope, &start.login_id, "sample#only-this-attempt")
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(10),
        host.wait_done(&scope, &start.login_id),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(
        host.status(&scope, &start.login_id).unwrap().state,
        LoginState::Connected
    ));
    host.shutdown().await;
}

#[tokio::test]
async fn printed_challenge_accepts_ansi_styles() {
    printed_challenge("printed-ansi").await;
}

#[tokio::test]
async fn printed_challenge_accepts_final_token_without_newline() {
    printed_challenge("printed-eof").await;
}

#[tokio::test]
async fn short_link_alone_reports_a_safe_next_step_and_cleans_up() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, scope) = fixture(root, 0, "short-only");
    let Err(failure) = host.add(scope, None).await else {
        panic!("short link unexpectedly started a sign-in");
    };
    assert_eq!(
        failure.to_string(),
        "Claude Code only provided a short link without a verifiable state. Run `claude auth login` in a terminal on this machine."
    );
    host.shutdown().await;
    assert_eq!(get(root.join("logins.json")), json!([]));
    assert!(!root.join("home/.credentials.json").exists());
    assert_eq!(
        fs::read_dir(root.join("claude-accounts")).unwrap().count(),
        0
    );
}

enum Interrupted {
    Shutdown,
    Dropped,
    Timeout,
}

async fn stalled_cli(reason: Interrupted) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, scope) = fixture(root, 0, "short-pending");
    let mut start = Box::pin(host.add(scope, None));
    let ready = async {
        while !fs::read_to_string(root.join("waiting-for-input"))
            .is_ok_and(|pid| pid.ends_with('\n'))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        _ = &mut start => panic!("the CLI must still be waiting"),
        result = tokio::time::timeout(Duration::from_secs(10), ready) => result.unwrap(),
    }
    let dirs = root.join("claude-accounts");
    let dir = fs::read_dir(&dirs).unwrap().next().unwrap().unwrap().path();
    assert!(dir.join(".credentials.json").exists());
    let mut shutdown = Box::pin(host.shutdown());
    use moepie_core::logins::Error;
    match reason {
        Interrupted::Shutdown => {
            assert!(futures_util::poll!(&mut shutdown).is_pending());
            assert!(matches!(start.await, Err(Error::Unavailable)));
        }
        Interrupted::Dropped => drop(start),
        Interrupted::Timeout => {
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(31)).await;
            tokio::time::resume();
            assert!(matches!(start.await, Err(Error::ClaudeShortLink)));
            assert!(!dir.exists());
        }
    }
    tokio::time::timeout(Duration::from_secs(10), shutdown)
        .await
        .unwrap();
    assert_eq!(fs::read_dir(dirs).unwrap().count(), 0);
    assert_eq!(
        fs::read_to_string(root.join("cleared-service")).unwrap(),
        claude::directory_service(dir.to_str().unwrap())
    );
    assert_eq!(get(root.join("logins.json")), json!([]));
    assert!(!root.join("home/.credentials.json").exists());
}

#[tokio::test]
async fn shutdown_drains_a_stalled_cli_before_removing_its_private_login() {
    stalled_cli(Interrupted::Shutdown).await;
}

#[tokio::test]
async fn shutdown_drains_a_stalled_cli_after_its_caller_left() {
    stalled_cli(Interrupted::Dropped).await;
}

#[tokio::test]
async fn timeout_drains_a_stalled_cli_and_reports_the_short_link() {
    stalled_cli(Interrupted::Timeout).await;
}

#[tokio::test]
async fn short_link_does_not_replace_a_verified_printed_link() {
    printed_challenge("short-printed").await;
}

#[tokio::test]
async fn browser_and_printed_code_are_single_use_and_never_fetched() {
    for mode in [
        "opened",
        "short-first",
        "short-last",
        "printed",
        "printed-first",
        "printed-last",
        "refused",
        "first",
        "first-changed",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (host, scope) = fixture(root, port, mode);
        let providers = root.join("v2/providers.json");
        let before = fs::read(&providers).ok();
        let start = host.add(scope.clone(), None).await.unwrap();
        assert_eq!(fs::read(&providers).ok(), before);
        if mode == "first-changed" {
            fs::create_dir(root.join("home")).unwrap();
            let other = super::accounts::row("b");
            put(root.join("home/.credentials.json"), &other["auth"]);
            put(
                root.join("home/.claude.json"),
                &json!({"oauthAccount":other["profile"]}),
            );
        }
        let id = &start.login_id;
        assert!(start.paste_callback);
        assert_eq!(
            start.callback_port,
            (mode != "printed").then_some(port),
            "{mode}"
        );
        assert!(host.submit(&scope, id, "sample#wrong").is_err());
        let input = if mode == "printed" {
            "sample#only-this-attempt".to_owned()
        } else {
            format!("http://localhost:{port}/callback?code=sample&state=only-this-attempt")
        };
        host.submit(&scope, id, &input).unwrap();
        assert!(host.submit(&scope, id, &input).is_err());
        tokio::time::timeout(Duration::from_secs(10), host.wait_done(&scope, id))
            .await
            .unwrap()
            .unwrap();
        let done = host.status(&scope, id).unwrap();
        assert!(done.sign_in_url.is_none());
        let rows = get(root.join("logins.json"));
        if mode == "refused" {
            assert!(matches!(done.state, LoginState::Failed));
            assert!(!done.failure.unwrap().contains("synthetic"));
            assert_eq!(rows, json!([]));
        } else {
            assert!(matches!(done.state, LoginState::Connected));
            assert_eq!(rows[0]["id"], done.account_id);
            assert_eq!(rows[0]["user"], "test@example.invalid");
            assert_eq!(
                rows[0]["auth"]["claudeAiOauth"]["refreshToken"],
                "synthetic-r"
            );
            if mode.starts_with("first") {
                assert_ne!(fs::read(&providers).ok(), before);
            }
            let installed = get(root.join("home/.credentials.json"));
            if mode == "first-changed" {
                assert_eq!(installed, super::accounts::row("b")["auth"]);
                assert!(matches!(
                    host.warning(&scope, id).unwrap(),
                    Some(moepie_core::logins::Warning::NotActivated)
                ));
            } else {
                assert_eq!(installed, rows[0]["auth"]);
                assert!(host.warning(&scope, id).unwrap().is_none());
            }
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(20), listener.accept())
                .await
                .is_err()
        );
        host.shutdown().await;
        assert!(
            fs::read_dir(root.join("claude-accounts"))
                .unwrap()
                .all(|entry| !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("signin-"))
        );
    }
}

#[tokio::test]
async fn canceled_after_cli_success_cannot_commit_a_pending_provider() {
    use moepie_core::fs_store::FileLock;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, scope) = fixture(root, listener.local_addr().unwrap().port(), "first-late");
    let before = fs::read(root.join("v2/providers.json")).unwrap();
    let id = host.add(scope.clone(), None).await.unwrap().login_id;
    let guard = FileLock::take(&root.join("v2/providers.json.lock"), Duration::ZERO).unwrap();
    host.submit(&scope, &id, "sample#only-this-attempt")
        .unwrap();
    // The external flow has yielded the connection, but the common writer
    // cannot claim the attempt while the provider lock is held.
    tokio::time::timeout(Duration::from_secs(5), async {
        while host.status(&scope, &id).unwrap().sign_in_url.is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        host.cancel(&scope, &id).unwrap().state,
        LoginState::Canceled
    ));
    drop(guard);
    host.wait_done(&scope, &id).await.unwrap();
    assert!(matches!(
        host.status(&scope, &id).unwrap().state,
        LoginState::Canceled
    ));
    assert_eq!(get(root.join("logins.json")), json!([]));
    assert_eq!(fs::read(root.join("v2/providers.json")).unwrap(), before);
    assert!(!root.join("home/.credentials.json").exists());
    assert!(futures_util::poll!(Box::pin(listener.accept())).is_pending());
    host.shutdown().await;
}

#[tokio::test]
async fn reauth_uses_the_selected_proxy_and_saves_it_only_on_success() {
    let callback = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rejected_proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let accepted_proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let (host, mut scope) = fixture(root, callback.local_addr().unwrap().port(), "routed");
    scope.target = key("original");
    let mut saved = super::accounts::row("a");
    saved["id"] = "original".into();
    saved["user"] = "test@example.invalid".into();
    saved["profile"] = json!({"accountUuid":"synthetic-uuid","emailAddress":"test@example.invalid","organizationUuid":"personal"});
    put(root.join("logins.json"), &json!([saved]));
    let path = root.join("v2/providers.json");
    let before = fs::read(&path).unwrap();
    let provider = ProviderFile::open(&path).unwrap();
    let revision = provider.snapshot().get("claude").unwrap().revision();
    let mut canceled = None;
    for (proxy, cancel) in [(&rejected_proxy, true), (&accepted_proxy, false)] {
        let url = format!("http://{}", proxy.local_addr().unwrap());
        fs::write(root.join("expected-proxy"), format!("{url}/\n")).unwrap();
        let input = LoginInput {
            method: LoginMethod::Browser,
            proxy: Some(LoginProxy::Custom { url: url.clone() }),
        };
        let (start, ()) = tokio::join!(
            host.start(scope.clone(), revision.clone(), input),
            proxy_probe::respond(proxy),
        );
        let start = start.unwrap();
        assert_eq!(start.proxy_label, "custom");
        let id = &start.login_id;
        assert_eq!(fs::read(&path).unwrap(), before);
        if cancel {
            assert!(matches!(
                host.cancel(&scope, id).unwrap().state,
                LoginState::Canceled
            ));
            canceled = Some(id.clone());
        } else {
            let old_id = canceled.as_deref().unwrap();
            assert_ne!(id, old_id);
            assert!(
                host.submit(&scope, old_id, "sample#only-this-attempt")
                    .is_err()
            );
            host.submit(&scope, id, "sample#only-this-attempt").unwrap();
        }
        if cancel {
            host.wait_done(&scope, id).await.unwrap();
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(
                get(root.join("logins.json"))[0]["auth"],
                super::accounts::row("a")["auth"]
            );
        } else {
            let (done, ()) = tokio::join!(host.wait_done(&scope, id), proxy_probe::respond(proxy));
            done.unwrap();
            let done = host.status(&scope, id).unwrap();
            assert!(matches!(done.state, LoginState::Connected));
            assert_eq!(done.account_id, "original");
            let set = provider.reload().unwrap();
            let raw = &set.get("claude").unwrap().accounts["accountProxies"];
            let choices: serde_json::Value = serde_json::from_str(raw.get()).unwrap();
            assert_eq!(choices, json!({"test@example.invalid":url}));
        }
    }
    assert!(!root.join("home/.credentials.json").exists());
    for listener in [&callback, &rejected_proxy, &accepted_proxy] {
        assert!(futures_util::poll!(Box::pin(listener.accept())).is_pending());
    }
    host.shutdown().await;
}

#[tokio::test]
async fn cancel_missing_and_no_link_never_commit() {
    for mode in ["missing", "silent", "cancel", "expire"] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (host, scope) = fixture(root, listener.local_addr().unwrap().port(), mode);
        let result = host.add(scope.clone(), None).await;
        if matches!(mode, "missing" | "silent") {
            assert!(result.is_err());
        } else {
            let id = result.unwrap().login_id;
            if mode == "expire" {
                tokio::time::pause();
                tokio::time::advance(Duration::from_secs(601)).await;
                assert!(matches!(
                    host.status(&scope, &id).unwrap().state,
                    LoginState::Expired
                ));
                tokio::time::resume();
            } else {
                assert!(matches!(
                    host.cancel(&scope, &id).unwrap().state,
                    LoginState::Canceled
                ));
            }
            assert!(
                host.submit(&scope, &id, "sample#only-this-attempt")
                    .is_err()
            );
            host.wait_done(&scope, &id).await.unwrap();
        }
        host.shutdown().await;
        assert_eq!(get(root.join("logins.json")), json!([]));
        assert_eq!(
            fs::read_dir(root.join("claude-accounts")).unwrap().count(),
            0
        );
    }
}
