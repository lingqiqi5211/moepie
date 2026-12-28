#![cfg(target_os = "macos")]

use super::keychain_security;
use moepie_core::{
    accounts::{
        Library,
        claude::{Claude, Location, View},
    },
    clock::SystemClock,
};
use std::{fs, os::unix::fs::PermissionsExt, sync::Arc};

#[tokio::test]
async fn finds_keychain_account_with_empty_user_and_rejects_unsuitable_names() {
    for (user, system_user, expected) in [
        (Some(""), Some("fallback.user-7"), "fallback.user-7"),
        (None, Some("fallback.user-7"), "fallback.user-7"),
        (Some("signed_in"), None, "signed_in"),
        (Some("invalid/name"), None, "claude-code-user"),
        (None, Some("invalid/name"), "claude-code-user"),
        (None, None, "claude-code-user"),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let program = root.join("fake-security");
        fs::write(&program, format!(
            "#!/bin/sh\n[ \"$*\" = 'find-generic-password -s Claude Code-credentials -a {expected} -w' ] || exit 1\nexit 44\n"
        )).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        let security = keychain_security(program, user.map(str::to_owned), || {
            assert!(user.is_none_or(str::is_empty));
            system_user.map(str::to_owned)
        });
        let clock = Arc::new(SystemClock);
        fs::write(root.join("logins.json"), "[]").unwrap();
        let library =
            Arc::new(Library::new(root, clock.clone(), vec![Arc::new(View::default())]).unwrap());
        let location = Location::home(root, None, Some(security)).unwrap();
        let host = Claude::new(library, location, clock).unwrap();
        assert!(
            !host.discover().await.unwrap().present(),
            "user={user:?}, system_user={system_user:?}"
        );
    }
}
