use super::PAYLOAD;
use moepie_core::{
    accounts::{
        AccountKey, Discovery, Store,
        antigravity::{self, Cli, Saved, Token},
    },
    clock::{Clock, Timestamp},
    gateway_settings::{GatewaySettings, Inputs},
    logins::Error,
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use moepie_server::{
    live::Runtime,
    management::login::{LoginInput, LoginMethod, LoginProxy, LoginState},
    signin::{Hosts, Registry, Scope},
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, sync::Arc, time::Duration};

const LINK: &str = "https://accounts.google.com/o/oauth2/v2/auth?client_id=fixture&redirect_uri=http%3A%2F%2F127.0.0.1%3A49169%2Fcallback&state=fixture-state";
const CALLBACK: &str = "http://127.0.0.1:49169/callback?code=fixture-code&state=fixture-state";
const SCRIPT: &str = r#"#!/bin/sh
set -eu
[ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = 1 ]
[ "$PWD" = "$HOME" ]
[ "$HOME/.config" = "$XDG_CONFIG_HOME" ]
[ "$HOME/.cache" = "$XDG_CACHE_HOME" ]
[ "$HOME/.local/share" = "$XDG_DATA_HOME" ]
[ "$HOME/tmp" = "$TMPDIR" ]
slot="$HOME/.gemini/antigravity-cli/antigravity-oauth-token-unified"
case "$*" in
'--version')
    if [ -f "$0.version" ]; then
        IFS= read -r version < "$0.version"
    else
        version=1.6.4
    fi
    printf 'agy %s\n' "$version"
    ;;
'login --no-browser')
    : > "$0.started"
    IFS= read -r link < "$0.link"
    printf '\033[32m%s\033[0m\n' "$link" >&2
    IFS= read -r code
    [ "$code" = fixture-code ]
    if [ -f "$0.proxy" ]; then
        IFS= read -r proxy < "$0.proxy"
        [ "$HTTPS_PROXY" = "$proxy" ]
        [ "$http_proxy" = "$proxy" ]
    fi
    mkdir -p "${slot%/*}"
    cp "$0.login" "$slot"
    ;;
'usage --json')
    if [ -f "$0.legacy" ]; then
        [ ! -e "$slot-session" ] && [ ! -e "$slot" ] || exit 45
        slot=${slot%-unified}
        cp "$slot" "$0.seed"
    else
        [ -f "$slot-session" ]
    fi
    IFS= read -r seed < "$slot" || [ -n "$seed" ]
    if [ -f "$0.report" ]; then
        case "$seed" in
            *'"access_token":"access-fixture"'*'"expiry":"2030-01-01T07:30:00+05:30"'*) : ;;
            *) exit 44 ;;
        esac
        if [ -f "$0.fresh" ]; then cp "$0.fresh" "$slot"; fi
        printf '{"status":"SUCCESS","command":{"name":"usage","data":{}}}\n'
        exit 0
    fi
    case "$seed" in
        *'"expiry":"2000-01-01T00:00:00Z"'*) : ;;
        *) exit 42 ;;
    esac
    printf 'usage\n' >> "$0.runs"
    if [ -f "$0.hold" ]; then
        while [ -f "$0.hold" ]; do sleep 0.02; done
    fi
    if [ -f "$0.refuse" ]; then
        printf 'invalid_grant: private diagnostic fixture\n' >&2
        exit 1
    fi
    if [ -f "$0.fresh" ]; then cp "$0.fresh" "$slot"; fi
    printf '{"command":{"data":{}}}\n'
    ;;
*) exit 43 ;;
esac
"#;

struct Fixed;
impl Clock for Fixed {
    fn now(&self) -> Timestamp {
        "2029-12-31T00:00:00Z".parse().unwrap()
    }
}

fn setup(rows: Option<Value>) -> (TestSandbox, Arc<Runtime>, Hosts) {
    let h = TestSandbox::new();
    Inputs::initialize(h.home(), GatewaySettings::default()).unwrap();
    if let Some(rows) = rows {
        let disk = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
        disk.insert(antigravity::provider()).unwrap();
        fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    }
    let path = h.path("fake-agy");
    fs::write(&path, SCRIPT).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(h.path("fake-agy.link"), format!("{LINK}\n")).unwrap();
    fs::write(h.path("fake-agy.login"), PAYLOAD).unwrap();
    let rt = Arc::new(
        Runtime::open(h.home(), Arc::new(Fixed))
            .unwrap()
            .with_antigravity(Cli::local(path).unwrap()),
    );
    let hosts = Registry::builtins(&rt).hosts(rt.clone());
    (h, rt, hosts)
}

#[tokio::test]
async fn report_keeps_a_live_grant_and_refuses_a_read_after_rotation() {
    let (h, _, _) = setup(None);
    fs::write(h.path("fake-agy.report"), "").unwrap();
    let cli = Cli::local(h.path("fake-agy")).unwrap();
    let token = Token::parse(PAYLOAD).unwrap();
    let home = cli.home(h.home()).unwrap();
    let report = home.report(&token, |command| command).await.unwrap();
    let report: Value = serde_json::from_slice(&report).unwrap();
    assert_eq!(report["command"]["name"], "usage");
    assert_eq!(home.unified().await.unwrap().raw(), token.raw());
    home.close().unwrap();

    fs::write(
        h.path("fake-agy.fresh"),
        PAYLOAD.replace("access-fixture", "rotated-fixture"),
    )
    .unwrap();
    let home = cli.home(h.home()).unwrap();
    assert!(matches!(
        home.report(&token, |command| command).await,
        Err(Error::Conflict)
    ));
    home.close().unwrap();
}

fn key(id: &str) -> AccountKey {
    AccountKey {
        provider: antigravity::ID.into(),
        id: id.into(),
    }
}

fn scope(id: &str) -> Scope {
    Scope {
        session: "requesting-session".into(),
        target: key(id),
    }
}

fn saved(rt: &Runtime, key: &AccountKey) -> moepie_core::accounts::SavedLogin {
    rt.reload().unwrap();
    rt.pin()
        .accounts
        .as_ref()
        .unwrap()
        .saved(antigravity::ID)
        .unwrap()
        .get(key)
        .unwrap()
}

fn row() -> Value {
    json!({
        "id": "old", "agent": "antigravity", "user": "seat@example.invalid", "on": true,
        "plan": "Legacy Plan", "auth": {"refresh_token": "legacy-fixture", "project": "legacy-project"},
        "agyUnified": PAYLOAD, "extra": [7]
    })
}

fn clean(h: &TestSandbox) -> bool {
    fs::read_dir(h.home()).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".agy-")
    })
}

async fn shutdown(hosts: Hosts) {
    hosts.sign_ins.shutdown().await;
    hosts.renewals.shutdown().await;
}

#[tokio::test]
async fn first_add_checks_callback_scope_and_keeps_old_compatible_bytes_on_reopen() {
    let (h, _, hosts) = setup(None);
    let scope = scope("");
    let begin = hosts.sign_ins.add(scope.clone(), None).await.unwrap();
    assert_eq!(begin.sign_in_url.as_deref(), Some(LINK));
    assert!(begin.paste_callback && begin.link_only);
    assert!(begin.callback_port.is_none());
    let other = Scope {
        session: "other".into(),
        ..scope.clone()
    };
    assert!(matches!(
        hosts.sign_ins.submit(&other, &begin.login_id, CALLBACK),
        Err(Error::Missing)
    ));
    let bad = CALLBACK.replace("fixture-state", "wrong");
    assert!(matches!(
        hosts.sign_ins.submit(&scope, &begin.login_id, &bad),
        Err(Error::Callback)
    ));
    hosts
        .sign_ins
        .submit(&scope, &begin.login_id, CALLBACK)
        .unwrap();
    hosts
        .sign_ins
        .wait_done(&scope, &begin.login_id)
        .await
        .unwrap();
    let done = hosts.sign_ins.status(&scope, &begin.login_id).unwrap();
    assert!(matches!(done.state, LoginState::Connected));
    assert!(done.sign_in_url.is_none());
    assert!(clean(&h));
    let reopened = Runtime::open(h.home(), Arc::new(Fixed)).unwrap();
    let row = saved(&reopened, &key(&done.account_id));
    let data = Saved::read(&row).unwrap();
    assert_eq!(data.unified.unwrap().raw(), PAYLOAD);
    assert_eq!(data.auth.unwrap().client, "unified");
    shutdown(hosts).await;
}

#[tokio::test]
async fn old_cli_requires_an_upgrade_before_login() {
    let (h, _, hosts) = setup(None);
    fs::write(h.path("fake-agy.version"), "1.5.29\n").unwrap();
    assert!(matches!(
        hosts.sign_ins.add(scope(""), None).await,
        Err(Error::AntigravityUpgrade)
    ));
    assert!(!h.path("fake-agy.started").exists());
    assert!(!h.path("logins.json").exists());
    assert!(clean(&h));
    shutdown(hosts).await;
}

#[tokio::test]
async fn standalone_legacy_is_discovered_and_switches_without_rewriting_config() {
    use moepie_core::accounts::antigravity::{Desktop, Location, SwitchNotice};
    let (h, rt, hosts) = setup(None);
    let provider_file = h.path("v2/providers.json");
    let providers = fs::read(&provider_file).unwrap();
    let mut legacy = row();
    legacy.as_object_mut().unwrap().remove("agyUnified");
    let rows = json!([legacy]).to_string();
    assert!(rt.pin().generation.providers.get(antigravity::ID).is_none());
    fs::write(h.path("logins.json"), &rows).unwrap();
    assert!(rt.poll().unwrap());
    assert!(rt.pin().generation.providers.get(antigravity::ID).is_some());
    let (_, notice) = moepie_server::signin::antigravity::switch(
        rt.clone(),
        key("old"),
        Location::files(h.home()),
        Desktop::Absent,
    )
    .await
    .unwrap();
    assert_eq!(notice, SwitchNotice::Legacy);
    assert_eq!(fs::read(&provider_file).unwrap(), providers);
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), rows);
    let reopened = Runtime::open(h.home(), Arc::new(Fixed)).unwrap();
    assert_eq!(
        saved(&reopened, &key("old")).login.user,
        "seat@example.invalid"
    );
    shutdown(hosts).await;
}

#[tokio::test]
async fn transient_damage_keeps_virtual_provider_until_an_empty_primary_is_confirmed() {
    let (h, rt, hosts) = setup(None);
    let rows = h.path("logins.json");
    let mut legacy = row();
    legacy.as_object_mut().unwrap().remove("agyUnified");
    let original = json!([legacy]).to_string();
    fs::write(&rows, &original).unwrap();
    assert!(rt.poll().unwrap());
    for backup in [false, true] {
        // A prior snapshot takes precedence even if a valid backup is empty.
        if backup {
            fs::write(h.path("logins.json.bak"), "[]").unwrap();
        }
        fs::write(&rows, "[incomplete").unwrap();
        assert!(rt.poll().unwrap());
        let frame = rt.pin();
        assert!(frame.generation.providers.get(antigravity::ID).is_some());
        let snapshot = frame
            .accounts
            .as_ref()
            .unwrap()
            .snapshot(&frame.generation.providers, Fixed.now())
            .unwrap();
        assert_eq!(snapshot.discovery, Discovery::Stale);
        assert_eq!(snapshot.accounts[antigravity::ID][0].login.key, key("old"));
        assert_eq!(fs::read_to_string(&rows).unwrap(), "[incomplete");
        fs::write(&rows, &original).unwrap();
        assert!(rt.poll().unwrap());
    }
    fs::write(&rows, "[]").unwrap();
    assert!(rt.poll().unwrap());
    assert!(rt.pin().generation.providers.get(antigravity::ID).is_none());
    shutdown(hosts).await;
}

#[tokio::test]
async fn targeted_relogin_preserves_legacy_auth_and_unrelated_raw_rows() {
    let (h, rt, hosts) = setup(Some(json!([row()])));
    let mut codex = ProviderSettings::new("codex");
    codex.account_only = true;
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(codex)
        .unwrap();
    let sibling = r#"{ "agent":"antigravity", "user":"sibling@example.invalid", "offUntil":"2000-01-01T00:00:00Z", "auth":{"refresh_token":"sibling-fixture"} }"#;
    let unrelated = r#"{ "agent":"codex", "user":"A · Team", "offUntil":"2000-01-01T00:00:00Z", "auth":{"tokens":{"account_id":"ws-one"}}, "opaque":1e400 }"#;
    fs::write(
        h.path("logins.json"),
        format!("[{}, {sibling}, {unrelated}]", row()),
    )
    .unwrap();
    rt.reload().unwrap();
    let scope = scope("old");
    let before = fs::read(h.path("logins.json")).unwrap();
    let rev = rt
        .pin()
        .generation
        .providers
        .get(antigravity::ID)
        .unwrap()
        .revision();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = format!("http://user:private@{}", listener.local_addr().unwrap());
    fs::write(h.path("fake-agy.proxy"), format!("{proxy}/\n")).unwrap();
    for correct in [false, true] {
        let payload = if correct {
            PAYLOAD.into()
        } else {
            PAYLOAD.replace("Seat@", "Other@")
        };
        fs::write(h.path("fake-agy.login"), &payload).unwrap();
        let attempt = hosts
            .sign_ins
            .start(
                scope.clone(),
                rev.clone(),
                LoginInput {
                    method: LoginMethod::Browser,
                    proxy: Some(LoginProxy::Custom { url: proxy.clone() }),
                },
            )
            .await
            .unwrap();
        let public = serde_json::to_string(&attempt).unwrap();
        assert!(!public.contains("private"));
        hosts
            .sign_ins
            .submit(&scope, &attempt.login_id, "fixture-code")
            .unwrap();
        hosts
            .sign_ins
            .wait_done(&scope, &attempt.login_id)
            .await
            .unwrap();
        let result = hosts.sign_ins.status(&scope, &attempt.login_id).unwrap();
        if correct {
            assert!(matches!(result.state, LoginState::Connected));
            assert_eq!(result.account_id, "old");
        } else {
            assert!(matches!(result.state, LoginState::Failed));
            assert_eq!(fs::read(h.path("logins.json")).unwrap(), before);
        }
        assert!(clean(&h));
    }
    let after = saved(&rt, &scope.target);
    let fields: Value = serde_json::from_str(after.record.get()).unwrap();
    assert_eq!(fields["auth"], row()["auth"]);
    assert_eq!(fields["agyUnified"], PAYLOAD);
    assert_eq!(fields["plan"], "Legacy Plan");
    assert_eq!(fields["extra"], json!([7]));
    let bytes = fs::read_to_string(h.path("logins.json")).unwrap();
    assert!(bytes.contains(sibling));
    assert!(bytes.contains(unrelated));
    shutdown(hosts).await;
}

#[tokio::test]
async fn cancel_drains_the_credential_home_before_wait_done() {
    let (h, _, hosts) = setup(None);
    let scope = scope("");
    let a = hosts.sign_ins.add(scope.clone(), None).await.unwrap();
    assert!(!clean(&h));
    hosts.sign_ins.cancel(&scope, &a.login_id).unwrap();
    hosts.sign_ins.wait_done(&scope, &a.login_id).await.unwrap();
    assert!(matches!(
        hosts.sign_ins.status(&scope, &a.login_id).unwrap().state,
        LoginState::Canceled
    ));
    assert!(clean(&h));
    assert!(!h.path("logins.json").exists());
    shutdown(hosts).await;
}

#[tokio::test]
async fn revoked_primary_blocks_unified_renewal_unless_it_is_an_independent_grant() {
    for auth in [
        json!(null),
        json!({"client":"unified","refresh_token":"refresh-fixture"}),
        json!({"refresh_token":""}),
        json!({"refresh_token":"refresh-fixture"}),
        row()["auth"].clone(),
    ] {
        let independent = auth == row()["auth"];
        let mut input = row();
        input["auth"] = auth.clone();
        input["refused"] = json!("revoked:invalid_grant");
        let (h, rt, hosts) = setup(Some(json!([input])));
        let key = key("old");
        let old = Token::parse(PAYLOAD).unwrap().observed().unwrap();
        let fresh = PAYLOAD.replace("access-fixture", "fresh-fixture");
        fs::write(h.path("fake-agy.fresh"), &fresh).unwrap();
        let before = fs::read(h.path("logins.json")).unwrap();
        let result = hosts.renewals.renew(key.clone(), old).await;
        if independent {
            assert!(result.is_ok());
            let after: Value = serde_json::from_str(saved(&rt, &key).record.get()).unwrap();
            assert_eq!(after["auth"], auth);
            assert_eq!(after["refused"], "revoked:invalid_grant");
            assert_eq!(after["agyUnified"], fresh);
            assert_eq!(
                fs::read_to_string(h.path("fake-agy.runs")).unwrap(),
                "usage\n"
            );
        } else {
            assert!(matches!(result, Err(Error::Refused)));
            assert!(!h.path("fake-agy.runs").exists());
            assert_eq!(fs::read(h.path("logins.json")).unwrap(), before);
        }
        shutdown(hosts).await;
    }
}

#[tokio::test]
async fn existing_legacy_login_renews_via_the_cli_without_a_google_fixture() {
    let mut legacy = row();
    legacy.as_object_mut().unwrap().remove("agyUnified");
    legacy["auth"]["ext"] = json!([1, false]);
    let (h, rt, hosts) = setup(Some(json!([legacy])));
    fs::write(h.path("fake-agy.legacy"), "").unwrap();
    let target = key("old");
    let old = saved(&rt, &target);
    let token = Saved::read(&old)
        .unwrap()
        .renewable(&old, Fixed.now())
        .unwrap();
    let before = fs::read(h.path("logins.json")).unwrap();
    let fresh = json!({
        "id_token_email":"Seat@example.invalid", "auth_method":"consumer",
        "token":{"access_token":"rotated-access", "refresh_token":"rotated-refresh",
                 "expiry":"2030-01-01T02:00:00.123Z"}
    });
    let mut wrong_track = fresh.clone();
    wrong_track["unified"] = json!(true);
    let mut wrong_user = fresh.clone();
    wrong_user["id_token_email"] = json!("other@example.invalid");
    let mut expired = fresh.clone();
    expired["token"]["expiry"] = json!("2000-01-01T00:00:00Z");
    for bad in [wrong_track, wrong_user, expired] {
        fs::write(h.path("fake-agy.fresh"), bad.to_string()).unwrap();
        let error = hosts
            .renewals
            .renew(target.clone(), token.observed().unwrap())
            .await
            .err();
        assert_eq!(error, Some(Error::Refused));
        assert_eq!(fs::read(h.path("logins.json")).unwrap(), before);
        assert!(clean(&h));
    }
    fs::write(h.path("fake-agy.fresh"), fresh.to_string()).unwrap();
    hosts
        .renewals
        .renew(target.clone(), token.observed().unwrap())
        .await
        .unwrap();
    shutdown(hosts).await;
    assert!(clean(&h));
    assert!(!h.path("fake-agy.started").exists());
    let seed: Value = serde_json::from_slice(&fs::read(h.path("fake-agy.seed")).unwrap()).unwrap();
    assert_eq!(seed["token"]["refresh_token"], "legacy-fixture");
    assert_eq!(seed["token"]["expiry"], "2000-01-01T00:00:00Z");
    assert!(seed.get("unified").is_none());
    let fields: Value = serde_json::from_str(saved(&rt, &target).record.get()).unwrap();
    legacy["auth"]["access_token"] = json!("rotated-access");
    legacy["auth"]["refresh_token"] = json!("rotated-refresh");
    legacy["auth"]["expiry_date"] = json!(1_893_463_200_123_i64);
    legacy["renewed"] = json!(Fixed.now().to_string());
    assert_eq!(fields, legacy);
}

#[tokio::test]
async fn renewal_is_single_flight_and_commits_only_live_same_seat_readback() {
    let (h, rt, hosts) = setup(Some(json!([row()])));
    let old = Token::parse(PAYLOAD).unwrap().observed().unwrap();
    let key = key("old");
    // A zero exit and usage JSON are insufficient when only the expired seed remains.
    assert!(matches!(
        hosts.renewals.renew(key.clone(), old.clone()).await,
        Err(Error::Refused)
    ));
    fs::write(h.path("fake-agy.fresh"), PAYLOAD.replace("Seat@", "Other@")).unwrap();
    assert!(matches!(
        hosts.renewals.renew(key.clone(), old.clone()).await,
        Err(Error::Refused)
    ));
    fs::write(h.path("fake-agy.refuse"), "").unwrap();
    assert!(matches!(
        hosts.renewals.renew(key.clone(), old.clone()).await,
        Err(Error::Refused)
    ));
    fs::remove_file(h.path("fake-agy.refuse")).unwrap();
    let before = saved(&rt, &key);
    assert_eq!(
        Saved::read(&before).unwrap().unified.unwrap().raw(),
        PAYLOAD
    );
    let fresh = PAYLOAD.replace("access-fixture", "fresh-fixture");
    fs::write(h.path("fake-agy.fresh"), &fresh).unwrap();
    let (a, b) = tokio::join!(
        hosts.renewals.renew(key.clone(), old.clone()),
        hosts.renewals.renew(key.clone(), old)
    );
    assert!(Arc::ptr_eq(&a.unwrap(), &b.unwrap()));
    assert_eq!(
        fs::read_to_string(h.path("fake-agy.runs"))
            .unwrap()
            .lines()
            .count(),
        4
    );
    assert!(clean(&h));
    let reopened = Runtime::open(h.home(), Arc::new(Fixed)).unwrap();
    let record = saved(&reopened, &key);
    let fields: Value = serde_json::from_str(record.record.get()).unwrap();
    assert_eq!(fields["auth"], row()["auth"]);
    assert_eq!(fields["agyUnified"], fresh);
    assert!(fields["renewed"].is_string());
    shutdown(hosts).await;
}

#[tokio::test]
async fn a_fake_wsl_launcher_receives_only_the_isolated_mapping() {
    let (h, _, unused) = setup(None);
    let wrapper = h.path("fake-wsl");
    fs::write(&wrapper, r#"#!/bin/sh
set -eu
[ "$1" = --distribution ] && [ "$2" = fixture ] && [ "$3" = --exec ]
[ "$4" = /private/fake-agy ]
[ "$WSLENV" = 'HOME/p:XDG_CONFIG_HOME/p:XDG_CACHE_HOME/p:XDG_DATA_HOME/p:AGY_CLI_FORCE_FILE_TOKEN_STORAGE:HTTP_PROXY:HTTPS_PROXY:http_proxy:https_proxy:NO_PROXY' ]
[ "$HOME" = "$PWD" ] && [ "$HOME/.config" = "$XDG_CONFIG_HOME" ]
[ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" = 1 ]
[ -z "${GOOGLE_APPLICATION_CREDENTIALS-}" ]
shift 4
TMPDIR="$HOME/tmp" exec "${0%/*}/fake-agy" "$@"
"#).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let cli = Cli::wsl(wrapper, "fixture".into(), "/private/fake-agy".into()).unwrap();
    assert!(!cli.shares_loopback());
    let runtime = Arc::new(
        Runtime::open(h.home(), Arc::new(Fixed))
            .unwrap()
            .with_antigravity(cli),
    );
    let hosts = Registry::builtins(&runtime).hosts(runtime.clone());
    let scope = scope("");
    let begin = hosts.sign_ins.add(scope.clone(), None).await.unwrap();
    hosts
        .sign_ins
        .submit(&scope, &begin.login_id, CALLBACK)
        .unwrap();
    hosts
        .sign_ins
        .wait_done(&scope, &begin.login_id)
        .await
        .unwrap();
    assert!(matches!(
        hosts
            .sign_ins
            .status(&scope, &begin.login_id)
            .unwrap()
            .state,
        LoginState::Connected
    ));
    assert!(clean(&h));
    shutdown(hosts).await;
    shutdown(unused).await;
}

#[tokio::test]
async fn late_renewal_cannot_overwrite_external_edit() {
    let (h, rt, hosts) = setup(Some(json!([row()])));
    let observed = Token::parse(PAYLOAD).unwrap().observed().unwrap();
    fs::write(
        h.path("fake-agy.fresh"),
        PAYLOAD.replace("access-fixture", "late-fixture"),
    )
    .unwrap();
    fs::write(h.path("fake-agy.hold"), "").unwrap();
    let hosts_renewal = hosts.renewals.clone();
    let running = tokio::spawn(async move { hosts_renewal.renew(key("old"), observed).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while !h.path("fake-agy.runs").is_file() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut changed = row();
    changed["paused"] = json!(true);
    changed["agyUnified"] = json!(PAYLOAD.replace("access-fixture", "externally-changed"));
    let external = json!([changed]).to_string();
    fs::write(h.path("logins.json"), &external).unwrap();
    fs::remove_file(h.path("fake-agy.hold")).unwrap();
    assert!(matches!(running.await.unwrap(), Err(Error::Conflict)));
    assert_eq!(fs::read_to_string(h.path("logins.json")).unwrap(), external);
    assert!(clean(&h));
    let paused = saved(&rt, &key("old"));
    assert!(paused.login.paused);
    shutdown(hosts).await;
}
