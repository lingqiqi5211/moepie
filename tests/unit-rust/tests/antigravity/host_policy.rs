//! Recheck the selected grant and its routing state before restoring a slot.
use super::*;

#[tokio::test(start_paused = true)]
async fn paused_or_temporarily_disabled_logins_do_not_restore_displaced_writes() {
    for state in [
        LoginState {
            on: true,
            paused: true,
            off_until: None,
        },
        LoginState {
            on: false,
            paused: false,
            off_until: Some("2030-01-01T00:00:00Z".parse().unwrap()),
        },
    ] {
        let (home, runtime, key) = scene(true);
        let switch = DualSwitch::start(home, runtime.clone(), key.clone()).await;
        edit_saved(&runtime, &key, json!({}), Some(state));
        let login = saved_store(&runtime, &key).get(&key).unwrap().login;
        assert!(login.paused || login.off_until.is_some_and(|at| at > Fixed.now()));
        switch.assert_external_selection().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_renewed_legacy_slot_is_restored_without_changing_the_unified_selection() {
    let (home, runtime, key) = scene(true);
    let mut switch = DualSwitch::start(home, runtime.clone(), key.clone()).await;
    let expiry = Fixed.now().as_millisecond() + 3_600_000;
    edit_saved(
        &runtime,
        &key,
        json!({"auth":{
            "refresh_token":"saved-legacy", "access_token":"new-legacy-access", "expiry_date":expiry
        }}),
        None,
    );
    let current = saved_store(&runtime, &key).get(&key).unwrap();
    let saved = Saved::read(&current).unwrap();
    let auth = saved.auth.unwrap();
    assert_eq!(auth.access_token, "new-legacy-access");
    assert_eq!(auth.expiry_ms, expiry);
    let fresh = auth
        .as_token(&current.login.user, &current.login.plan, Fixed.now())
        .unwrap();
    assert!(fresh.same_login(&Token::parse(&switch.selected_legacy).unwrap()));
    switch.selected_legacy = fresh.raw().to_owned();
    switch.assert_restored(PAYLOAD).await;
    switch.host.shutdown().await;
}
