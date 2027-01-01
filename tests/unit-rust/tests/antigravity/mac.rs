use super::{Desktop, Error, Location, OLD, Platform, Slot, TestSandbox, fs, put, scene, switch};
use moepie_core::secrets::Security;
use std::{os::unix::fs::PermissionsExt, sync::Arc, time::Duration};

const SCRIPT: &str = r#"#!/bin/sh
set -efu
case "$1" in
find-generic-password)
    [ "$#" = 6 ] && [ "$6" = -w ] && [ "$4" = -a ]
    item="$0.$5"
    [ -f "$item" ] || exit 44
    od -An -v -tx1 "$item" | tr -d ' \n'
    printf '\n'
    ;;
-l)
    [ "$#" = 3 ] && [ "$2" = JavaScript ] && [ "$3" = - ] || exit 5
    original=$(base64 < "$0.original" | tr -d '\r\n')
    case $(cat) in
        *\"secret\":\""$original"\"*) cp "$0.original" "$0.antigravity"; echo 0;;
        *) echo -1;;
    esac
    ;;
-i)
    [ "$#" = 1 ]
    : > "$0.dispatched"
    IFS= read -r line
    set -- $line
    [ "$1" = add-generic-password ]
    shift
    update=false
    if [ "$1" = -U ]; then update=true; shift; fi
    [ "$#" = 6 ] && [ "$1" = -s ] && [ "$2" = gemini ] && [ "$3" = -a ]
    item="$0.$4"
    if [ "$4" = antigravity-unified ]; then
        printf '%s\n' 'security: fixture refused the unified write' >&2
        exit 0
    fi
    [ "$update" = true ] && [ -f "$item" ]
    [ "$5" = -w ] || exit 3
    printf '%s' "$6" > "$item"
    ;;
*) exit 4 ;;
esac
"#;

fn keychain(h: &TestSandbox, original: &str, has_runner: bool) -> Location {
    let program = h.path("security-fixture");
    fs::write(&program, SCRIPT).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    put(h, "security-fixture.antigravity", original);
    put(h, "security-fixture.original", original);
    let security =
        Security::fixture(&program, Duration::from_secs(5), Duration::from_secs(5)).unwrap();
    let security = if has_runner {
        security.with_script(&program).unwrap()
    } else {
        security
    };
    Location::keyring(h.home(), Platform::Mac, Arc::new(security))
}

#[tokio::test]
async fn rollback_restores_hex_printed_go_keyring_bytes_over_stdin() {
    let (h, rt, key) = scene(true);
    let original = "go-keyring-base64:eyJ0b2tlbiI6eyJyZWZyZXNoX3Rva2VuIjoib2xkLWxlZ2FjeSJ9LCJpZF90b2tlbl9lbWFpbCI6Im9sZEBleGFtcGxlLmludmFsaWQifQ==\n";
    let location = keychain(&h, original, true);
    assert_eq!(
        location.read(Slot::Legacy).await.unwrap().as_deref(),
        Some(OLD)
    );
    assert!(matches!(
        switch(rt, key, location.clone(), Desktop::Absent).await,
        Err(Error::Storage)
    ));
    assert!(h.path("security-fixture.dispatched").exists());
    assert_eq!(
        fs::read(h.path("security-fixture.antigravity")).unwrap(),
        original.as_bytes()
    );
    assert_eq!(
        location.read(Slot::Legacy).await.unwrap().as_deref(),
        Some(OLD)
    );
    assert!(!h.path(super::SYSTEM_SELECTOR).exists());
}

#[tokio::test]
async fn oversized_rollback_is_refused_before_any_keychain_write() {
    let (h, rt, key) = scene(true);
    let raw = OLD.replace("old-legacy", &"a".repeat(2200));
    let hex: String = raw
        .as_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let original = format!("go-keyring-encoded:{hex}");
    let location = keychain(&h, &original, false);
    assert!(matches!(
        switch(rt, key, location, Desktop::Absent).await,
        Err(Error::Storage)
    ));
    assert!(!h.path("security-fixture.dispatched").exists());
    assert!(!h.path("agy-switch-generation").exists());
    assert_eq!(
        fs::read(h.path("security-fixture.antigravity")).unwrap(),
        original.as_bytes()
    );
    assert!(!h.path(super::SYSTEM_SELECTOR).exists());
}
