use super::accounts::{executable, get, host, key, put, row, setup};
use moepie_core::accounts::{Error, claude::Security};
use serde_json::json;
use std::fs;

#[tokio::test]
async fn replacement_during_last_keychain_read_keeps_new_lock_and_new_files() {
    let (tmp, _) = setup();
    let root = tmp.path();
    let dir = root.join("home");
    put(dir.join(".credentials.json"), &row("a")["auth"]);
    put(
        dir.join(".claude.json"),
        &json!({"oauthAccount":row("a")["profile"]}),
    );
    let original = fs::read(root.join("logins.json")).unwrap();
    let replacement = json!({"oauthAccount":row("c")["profile"],"keep":"replacement"});
    put(root.join("next.json"), &replacement);
    // The second read while all locks are held is the check immediately
    // before install. The replacement happens after the profile was read.
    let bin = executable(
        root,
        "security",
        r#"
root=${0%/*}
lock="$root/home/.claude.json.lock"
[ "$1" = find-generic-password ] || exit 44
if [ -d "$lock" ]; then
  if [ -e "$root/once" ]; then
    mv "$lock" "$root/retired"
    mkdir "$lock"
    mv "$root/next.json" "$root/home/.claude.json"
  else
    : > "$root/once"
  fi
fi
exit 44"#,
    );
    let h = host(root, Some(Security::new(bin, "synthetic")));
    assert_eq!(h.switch(&key("b")).await, Err(Error::Lock));
    assert!(root.join("retired").is_dir());
    assert!(dir.join(".claude.json.lock").is_dir());
    assert_eq!(get(dir.join(".credentials.json")), row("a")["auth"]);
    assert_eq!(get(dir.join(".claude.json")), replacement);
    assert_eq!(fs::read(root.join("logins.json")).unwrap(), original);
}
