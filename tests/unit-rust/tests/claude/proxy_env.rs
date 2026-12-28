use super::accounts::{get, key, put, row, setup};
use moepie_core::{accounts::claude, providers::ProviderSet};
use serde_json::{Value, json, value::to_raw_value};
use std::{fs, path::Path};

pub(super) fn routes(root: &Path, entries: Value, global: bool) {
    let mut provider = claude::provider();
    provider.proxy = Some("https://subscription.invalid:8081".into());
    provider
        .accounts
        .insert("accountProxies".into(), to_raw_value(&entries).unwrap());
    if global {
        provider.accounts.insert(
            "accountProxySources".into(),
            to_raw_value(&json!({"me@example.invalid":"global"})).unwrap(),
        );
    }
    let set = ProviderSet {
        version: 1,
        providers: vec![provider],
    };
    fs::create_dir_all(root.join("v2")).unwrap();
    let bytes = serde_json::to_vec(&set).unwrap();
    ProviderSet::parse(&bytes).unwrap();
    fs::write(root.join("v2/providers.json"), bytes).unwrap();
}

#[tokio::test]
async fn only_explicit_http_routes_follow_the_active_seat_and_logout() {
    let (tmp, h) = setup();
    let root = tmp.path();
    let settings = root.join("home/settings.json");
    let record = root.join("claude-proxy-env.json");
    routes(root, json!({}), false);
    h.switch(&key("a")).await.unwrap();
    assert!(!settings.exists() && !record.exists());
    for choice in ["socks5://upstream.invalid:1080", "direct"] {
        routes(root, json!({"me@example.invalid":choice}), false);
        h.discover().await.unwrap();
        assert!(!settings.exists() && !record.exists());
    }
    let own = json!({"me@example.invalid · b":"account.invalid:8080"});
    routes(root, own.clone(), true);
    h.discover().await.unwrap();
    assert!(!settings.exists() && !record.exists());
    routes(root, own, false);
    h.discover().await.unwrap();
    assert_eq!(
        get(&settings)["env"]["HTTPS_PROXY"],
        "https://subscription.invalid:8081"
    );
    h.switch(&key("b")).await.unwrap();
    let env = json!({"HTTP_PROXY":"http://account.invalid:8080","HTTPS_PROXY":"http://account.invalid:8080","NO_PROXY":"localhost,127.0.0.1,::1"});
    assert_eq!(get(&settings)["env"], env);
    assert_eq!(get(&record), env);
    #[cfg(unix)]
    for path in [&settings, &record] {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
    }
    fs::remove_file(root.join("home/.credentials.json")).unwrap();
    h.discover().await.unwrap();
    assert_eq!(get(&settings), json!({"env":{}}));
    assert!(!record.exists());
}

#[tokio::test]
async fn preserves_jsonc_and_yields_to_user_edits_in_either_case() {
    let (tmp, h) = setup();
    let root = tmp.path();
    let settings = root.join("home/settings.json");
    let record = root.join("claude-proxy-env.json");
    let original = "{\r\n // user, ü\r\n \"env\":{/* keep */\"no_proxy\":\"mine\",\"URL\":\"https://x.invalid/a/*b\",}, \"model\": [1,2,],\r\n}\r\n";
    fs::write(&settings, original).unwrap();
    routes(
        root,
        json!({"me@example.invalid":"http://account.invalid:8080"}),
        false,
    );
    h.switch(&key("a")).await.unwrap();
    let updated = fs::read_to_string(&settings).unwrap();
    assert!(updated.contains("\"HTTP_PROXY\":\"http://account.invalid:8080\""));
    assert!(!updated.contains("NO_PROXY"));
    routes(root, json!({}), false);
    h.discover().await.unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap(), original);
    assert!(!record.exists());
    for k in ["HTTPS_PROXY", "http_proxy", "HtTp_Proxy"] {
        put(&settings, &json!({"model":"keep"}));
        routes(
            root,
            json!({"me@example.invalid":"http://account.invalid:8080"}),
            false,
        );
        h.discover().await.unwrap();
        let mut changed = get(&settings);
        changed["env"][k] = "http://user.invalid:8082".into();
        put(&settings, &changed);
        h.switch(&key("b")).await.unwrap();
        assert_eq!(
            get(&settings),
            json!({"env":{(k):"http://user.invalid:8082"},"model":"keep"})
        );
        assert!(!record.exists());
        h.switch(&key("a")).await.unwrap();
        assert!(!record.exists());
    }
}

#[tokio::test]
async fn corrupt_or_unwritable_settings_do_not_undo_the_login() {
    let (tmp, h) = setup();
    let root = tmp.path();
    let settings = root.join("home/settings.json");
    let record = root.join("claude-proxy-env.json");
    routes(
        root,
        json!({"me@example.invalid":"http://account.invalid:8080"}),
        false,
    );
    for invalid in [
        "{",
        "{,}",
        "{\"env\":[]}",
        "{\"env\":{},\"env\":{}}",
        "{/*unfinished",
    ] {
        fs::write(&settings, invalid).unwrap();
        h.switch(&key("a")).await.unwrap();
        assert_eq!(fs::read_to_string(&settings).unwrap(), invalid);
        assert!(!record.exists());
    }
    fs::remove_file(&settings).unwrap();
    for corrupt in [
        "{",
        r#"{"HTTP_PROXY":"a","HTTP_PROXY":"b"}"#,
        r#"{"PATH":"other"}"#,
    ] {
        fs::write(&record, corrupt).unwrap();
        h.switch(&key("b")).await.unwrap();
        assert_eq!(fs::read_to_string(&record).unwrap(), corrupt);
        assert!(!settings.exists());
    }
    fs::remove_file(&record).unwrap();
    fs::create_dir(&record).unwrap();
    h.switch(&key("a")).await.unwrap();
    assert_eq!(get(root.join("home/.credentials.json")), row("a")["auth"]);
    assert!(record.is_dir() && !settings.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn user_write_during_final_identity_check_wins() {
    use super::accounts::{executable, host};
    let (tmp, _) = setup();
    let root = tmp.path();
    routes(
        root,
        json!({"me@example.invalid":"http://account.invalid:8080"}),
        false,
    );
    let settings = root.join("home/settings.json");
    put(&settings, &json!({"model":"before"}));
    put(root.join("home/.credentials.json"), &row("a")["auth"]);
    put(
        root.join("home/.claude.json"),
        &json!({"oauthAccount":row("a")["profile"]}),
    );
    let bin = executable(
        root,
        "security",
        r#"
root=${0%/*}
if [ -f "$root/claude-proxy-env.lock" ]; then
  printf '%s' '{"model":"after"}' > "$root/home/settings.json"
fi
exit 44"#,
    );
    let h = host(root, Some(claude::Security::new(bin, "synthetic")));
    h.discover().await.unwrap();
    assert_eq!(get(settings), json!({"model":"after"}));
    assert!(!root.join("claude-proxy-env.json").exists());
}
