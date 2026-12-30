use super::{
    Desktop, Fixed, LEGACY, Location, Memory, OLD, PAYLOAD, Platform, SELECTOR, SYSTEM_SELECTOR,
    Slot, SwitchNotice, UNIFIED, put, scene,
};
use moepie_core::{
    accounts::{
        AccountKey,
        antigravity::{Token, Track, timeline},
    },
    clock::Clock,
    logins::Error,
};
use moepie_server::{
    management::account_switch::{Process, ProcessProbe, Processes, Status, SwitchHost},
    signin::Operation,
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json};
use std::{
    fs,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::watch, time::timeout};

struct Probe {
    desktop: Desktop,
    writer: Mutex<Option<Process>>,
}

impl Probe {
    fn new(desktop: Desktop) -> Arc<Self> {
        Arc::new(Self {
            desktop,
            writer: Mutex::new(Some(writer("old"))),
        })
    }
}

impl ProcessProbe for Probe {
    fn observe(&self) -> Operation<'_, Processes> {
        Box::pin(async {
            Ok(Processes {
                desktop: self.desktop,
                writers: self.writer.lock().unwrap().clone().into_iter().collect(),
            })
        })
    }
}

fn writer(started: &str) -> Process {
    Process {
        pid: 42,
        started: started.into(),
    }
}

fn login(user: &str, refresh: &str) -> String {
    PAYLOAD
        .replace("Seat@example.invalid", user)
        .replace("refresh-fixture", refresh)
}

fn assert_legacy_login(raw: &str, user: &str, refresh: &str) {
    let token = Token::parse(raw).unwrap();
    assert_eq!(token.track(), Track::Legacy);
    assert_eq!(token.user(), user);
    assert_eq!(token.auth().refresh_token, refresh);
}

async fn assert_unified_selected(home: &TestSandbox, location: &Location) {
    assert_eq!(fs::read_to_string(home.path(UNIFIED)).unwrap(), PAYLOAD);
    assert!(home.path(SELECTOR).is_file());
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
}

fn assert_switch_event(home: &TestSandbox, previous_user: &str) {
    let history = timeline::read(home.home(), None).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].at, Fixed.now());
    assert_eq!(history[0].prev, previous_user);
    assert_eq!(history[0].user, "Seat@example.invalid");
}

async fn assert_guard_rechecked(status: &mut watch::Receiver<Status>) {
    timeout(Duration::from_secs(31), status.changed())
        .await
        .expect("guard did not report a recheck")
        .unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Watching);
}

#[tokio::test(start_paused = true)]
async fn guard_restores_both_slots_and_selector_after_legacy_writeback() {
    let (home, runtime, key) = scene(true);
    let old_unified = login("old-unified@example.invalid", "old-unified");
    put(&home, LEGACY, OLD);
    put(&home, UNIFIED, &old_unified);
    put(&home, SELECTOR, "");
    let location = Location::files(home.home());
    let host = SwitchHost::selected(runtime, location.clone(), Probe::new(Desktop::Absent));
    let mut status = host.status();
    let receipt = host.switch(key).await.unwrap();
    assert_eq!(receipt.notice, SwitchNotice::Unified);
    assert_eq!(receipt.timeline_error, None);
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    let selected_legacy = fs::read_to_string(home.path(LEGACY)).unwrap();
    assert_legacy_login(&selected_legacy, "seat@example.invalid", "saved-legacy");
    assert_unified_selected(&home, &location).await;
    assert_switch_event(&home, "old-unified@example.invalid");

    let renewed_legacy = OLD.replace(
        r#""token":{"#,
        r#""token":{"access_token":"renewed-old","expiry":"2030-01-02T00:00:00Z","#,
    );
    put(&home, LEGACY, renewed_legacy);
    fs::remove_file(home.path(SELECTOR)).unwrap();
    assert_guard_rechecked(&mut status).await;
    assert_eq!(
        fs::read_to_string(home.path(LEGACY)).unwrap(),
        selected_legacy
    );
    assert_unified_selected(&home, &location).await;
    assert_switch_event(&home, "old-unified@example.invalid");
    host.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn switching_to_the_same_account_keeps_its_live_writer_guard() {
    let (home, runtime, key) = scene(true);
    let first = login("a@example.invalid", "a-unified");
    put(&home, UNIFIED, &first);
    put(&home, SELECTOR, "");
    let location = Location::files(home.home());
    let host = SwitchHost::selected(runtime, location.clone(), Probe::new(Desktop::Absent));
    let mut status = host.status();
    let receipt = host.switch(key.clone()).await.unwrap();
    assert_eq!(receipt.notice, SwitchNotice::Unified);
    assert_eq!(receipt.timeline_error, None);
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    let selected_legacy = fs::read_to_string(home.path(LEGACY)).unwrap();
    assert_legacy_login(&selected_legacy, "seat@example.invalid", "saved-legacy");
    assert_unified_selected(&home, &location).await;
    assert_switch_event(&home, "a@example.invalid");

    let receipt = host.switch(key).await.unwrap();
    assert_eq!(receipt.notice, SwitchNotice::Unified);
    assert_eq!(receipt.timeline_error, None);
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    assert_unified_selected(&home, &location).await;
    assert_switch_event(&home, "a@example.invalid");

    put(&home, UNIFIED, first);
    assert_guard_rechecked(&mut status).await;
    assert_eq!(
        fs::read_to_string(home.path(LEGACY)).unwrap(),
        selected_legacy
    );
    assert_unified_selected(&home, &location).await;
    assert_switch_event(&home, "a@example.invalid");
    host.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_legacy_only_switch_keeps_guarding_the_retained_unified_login() {
    let (home, runtime, key) = scene(true);
    let legacy_only = AccountKey {
        provider: key.provider.clone(),
        id: "legacy-only".into(),
    };
    let mut rows: Vec<Value> =
        serde_json::from_slice(&fs::read(home.path("logins.json")).unwrap()).unwrap();
    rows.push(json!({
        "id": legacy_only.id, "agent": legacy_only.provider, "user": "legacy@example.invalid",
        "on": true, "auth": { "refresh_token": "legacy-only-grant" }
    }));
    put(&home, "logins.json", serde_json::to_vec(&rows).unwrap());
    let old_unified = login("old-unified@example.invalid", "old-unified");
    put(&home, LEGACY, OLD);
    put(&home, UNIFIED, &old_unified);
    put(&home, SELECTOR, "");
    let location = Location::files(home.home());
    let host = SwitchHost::selected(
        runtime,
        location.clone(),
        Probe::new(Desktop::PresentOrUnknown),
    );
    let mut status = host.status();
    let receipt = host.switch(key).await.unwrap();
    assert_eq!(receipt.notice, SwitchNotice::Unified);
    assert_eq!(receipt.timeline_error, None);
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    assert_unified_selected(&home, &location).await;
    assert_switch_event(&home, "old-unified@example.invalid");

    let receipt = host.switch(legacy_only).await.unwrap();
    assert_eq!(
        receipt.notice,
        SwitchNotice::DesktopKeepsItsLogin {
            agy_also_keeps_its_login: true
        }
    );
    assert_eq!(receipt.timeline_error, None);
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    let selected_legacy = fs::read_to_string(home.path(LEGACY)).unwrap();
    assert_legacy_login(
        &selected_legacy,
        "legacy@example.invalid",
        "legacy-only-grant",
    );
    assert_unified_selected(&home, &location).await;
    assert_switch_event(&home, "old-unified@example.invalid");

    put(&home, UNIFIED, old_unified);
    assert_guard_rechecked(&mut status).await;
    assert_eq!(
        fs::read_to_string(home.path(LEGACY)).unwrap(),
        selected_legacy
    );
    assert_unified_selected(&home, &location).await;
    assert_switch_event(&home, "old-unified@example.invalid");
    host.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn guard_restores_only_displaced_login_and_records_the_external_selection() {
    let (home, runtime, key) = scene(true);
    let old = login("old@example.invalid", "old-unified");
    put(&home, UNIFIED, &old);
    put(&home, SELECTOR, "");
    let location = Location::files(home.home());
    let host = SwitchHost::selected(runtime, location.clone(), Probe::new(Desktop::Absent));
    let mut status = host.status();
    let receipt = host.switch(key.clone()).await.unwrap();
    assert_eq!(receipt.notice, SwitchNotice::Unified);
    assert_eq!(receipt.timeline_error, None);
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    let history = timeline::read(home.home(), None).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].user, "Seat@example.invalid");
    assert_eq!(history[0].prev, "old@example.invalid");

    let mut missing = key;
    missing.id = "absent".into();
    assert!(host.switch(missing).await.is_err());
    put(&home, UNIFIED, old);
    status.changed().await.unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    assert_eq!(timeline::read(home.home(), None).unwrap().len(), 1);

    let external = login("other@example.invalid", "external-grant");
    put(&home, UNIFIED, &external);
    status.changed().await.unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Idle);
    assert_eq!(location.active().await.unwrap().unwrap().raw(), external);
    let history = timeline::read(home.home(), None).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1].user, "other@example.invalid");
    assert_eq!(history[1].prev, "Seat@example.invalid");
    host.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_reused_pid_cannot_keep_a_guard_alive() {
    let (home, runtime, key) = scene(true);
    let old = login("old@example.invalid", "old-unified");
    put(&home, UNIFIED, &old);
    put(&home, SELECTOR, "");
    let probe = Probe::new(Desktop::Absent);
    let host = SwitchHost::selected(runtime, Location::files(home.home()), probe.clone());
    let mut status = host.status();
    assert!(host.switch(key.clone()).await.is_ok());
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    *probe.writer.lock().unwrap() = Some(writer("new"));
    put(&home, UNIFIED, &old);
    status.changed().await.unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Idle);
    assert_eq!(fs::read_to_string(home.path(UNIFIED)).unwrap(), old);
    assert_eq!(timeline::read(home.home(), None).unwrap().len(), 1);
    host.shutdown().await;
    assert!(matches!(host.switch(key).await, Err(Error::Unavailable)));
}

#[tokio::test(start_paused = true)]
async fn a_denied_guard_write_backs_off_then_rechecks_the_same_writer() {
    let (home, runtime, key) = scene(true);
    let old = login("old@example.invalid", "old-unified");
    let backend = Arc::new(Memory::default());
    backend.slots.lock().unwrap()[Slot::Unified as usize] = Some(old.as_bytes().to_vec());
    put(&home, SYSTEM_SELECTOR, "");
    let location = Location::keyring(home.home(), Platform::Linux, backend.clone());
    let host = SwitchHost::selected(runtime, location.clone(), Probe::new(Desktop::Absent));
    let mut status = host.status();
    host.switch(key).await.unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    backend.slots.lock().unwrap()[Slot::Unified as usize] = Some(old.as_bytes().to_vec());
    *backend.fail.lock().unwrap() = Some(Error::Refused);
    timeout(Duration::from_secs(31), status.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        *status.borrow_and_update(),
        Status::BackingOff(Error::Refused)
    );
    *backend.fail.lock().unwrap() = None;
    assert!(
        timeout(Duration::from_secs(31), status.changed())
            .await
            .is_err()
    );
    assert_eq!(location.active().await.unwrap().unwrap().raw(), old);
    timeout(Duration::from_secs(600), status.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    assert_eq!(timeline::read(home.home(), None).unwrap().len(), 1);
    host.shutdown().await;
}

#[tokio::test]
async fn desktop_can_keep_agy_on_its_actual_login() {
    let (home, runtime, key) = scene(false);
    let old = login("old@example.invalid", "old-unified");
    put(&home, LEGACY, OLD);
    put(&home, UNIFIED, &old);
    put(&home, SELECTOR, "");
    let active = Location::files(home.home());
    let probe = Probe::new(Desktop::PresentOrUnknown);
    let host = SwitchHost::selected(runtime, active.clone(), probe);
    let receipt = host.switch(key).await.unwrap();
    assert_eq!(
        receipt.notice,
        SwitchNotice::DesktopKeepsItsLogin {
            agy_also_keeps_its_login: true
        }
    );
    assert_eq!(active.active().await.unwrap().unwrap().raw(), old);
    assert!(timeline::read(home.home(), None).unwrap().is_empty());
    host.shutdown().await;
}

#[tokio::test]
async fn timeline_failure_does_not_reverse_a_verified_switch() {
    let (home, runtime, key) = scene(true);
    put(&home, "agy-active-history.json", "broken timeline");
    let location = Location::files(home.home());
    let host = SwitchHost::selected(runtime, location.clone(), Probe::new(Desktop::Absent));
    let receipt = host.switch(key).await.unwrap();
    assert_eq!(receipt.notice, SwitchNotice::Unified);
    assert!(receipt.timeline_error.is_some());
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    assert_eq!(
        fs::read_to_string(home.path("agy-active-history.json")).unwrap(),
        "broken timeline"
    );
    host.shutdown().await;
}
