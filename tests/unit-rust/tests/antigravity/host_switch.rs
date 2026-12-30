use super::{
    Desktop, Fixed, LEGACY, Location, Memory, OLD, PAYLOAD, Platform, SELECTOR, SYSTEM_SELECTOR,
    Slot, SwitchNotice, UNIFIED, put, scene,
};
use moepie_core::{
    accounts::{
        AccountKey, LoginState, Replacement, SavedLogins,
        antigravity::{Entry, EntryOp, Saved, Token, Track, timeline},
        google_project,
    },
    clock::Clock,
    logins::{Error, Secret},
};
use moepie_server::{
    live::Runtime,
    management::account_switch::{Process, ProcessProbe, Processes, Status, SwitchHost},
    signin::Operation,
};
use moepie_unit_tests::TestSandbox;
use serde_json::{Value, json, value::to_raw_value};
use std::{
    fs,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{sync::watch, time::timeout};

#[path = "host_policy.rs"]
mod policy;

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

#[derive(Default)]
struct CountingEntries {
    memory: Memory,
    writes: AtomicUsize,
}

impl Entry for CountingEntries {
    fn read(&self, slot: Slot) -> EntryOp<'_, Option<Secret>> {
        self.memory.read(slot)
    }

    fn change<'a>(
        &'a self,
        slot: Slot,
        expected: Option<&'a [u8]>,
        replacement: Option<&'a [u8]>,
    ) -> EntryOp<'a, ()> {
        self.writes.fetch_add(1, Ordering::Relaxed);
        self.memory.change(slot, expected, replacement)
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

struct DualSwitch {
    home: TestSandbox,
    location: Location,
    host: SwitchHost,
    status: watch::Receiver<Status>,
    selected_legacy: String,
}

impl DualSwitch {
    async fn start(home: TestSandbox, runtime: Arc<Runtime>, key: AccountKey) -> Self {
        put(&home, LEGACY, OLD);
        put(&home, UNIFIED, login("old@example.invalid", "old-unified"));
        put(&home, SELECTOR, "");
        let location = Location::files(home.home());
        let host = SwitchHost::selected(runtime, location.clone(), Probe::new(Desktop::Absent));
        let mut status = host.status();
        let receipt = host.switch(key).await.unwrap();
        assert_eq!(receipt.notice, SwitchNotice::Unified);
        assert_eq!(receipt.timeline_error, None);
        assert_eq!(*status.borrow_and_update(), Status::Watching);
        let selected_legacy = fs::read_to_string(home.path(LEGACY)).unwrap();
        assert_eq!(
            Token::parse(&selected_legacy).unwrap().user(),
            "seat@example.invalid"
        );
        assert_unified_selected(&home, &location).await;
        assert_switch_event(&home, "old@example.invalid");
        Self {
            home,
            location,
            host,
            status,
            selected_legacy,
        }
    }

    fn writeback(&self) -> String {
        let old_unified = login("old@example.invalid", "old-unified");
        put(&self.home, LEGACY, OLD);
        put(&self.home, UNIFIED, &old_unified);
        fs::remove_file(self.home.path(SELECTOR)).unwrap();
        old_unified
    }

    async fn assert_restored(&mut self, unified: &str) {
        self.writeback();
        assert_guard_rechecked(&mut self.status).await;
        assert_eq!(
            fs::read_to_string(self.home.path(LEGACY)).unwrap(),
            self.selected_legacy
        );
        assert_eq!(
            fs::read_to_string(self.home.path(UNIFIED)).unwrap(),
            unified
        );
        assert!(self.home.path(SELECTOR).is_file());
        assert_eq!(
            self.location.active().await.unwrap().unwrap().raw(),
            unified
        );
        assert_switch_event(&self.home, "old@example.invalid");
    }

    async fn assert_external_selection(mut self) {
        let old_unified = self.writeback();
        timeout(Duration::from_secs(31), self.status.changed())
            .await
            .expect("guard did not report a recheck")
            .unwrap();
        let status = *self.status.borrow_and_update();
        assert!(
            matches!(
                status,
                Status::Idle | Status::Failed(Error::Conflict | Error::Refused)
            ),
            "guard did not stop: {status:?}"
        );
        assert_eq!(fs::read_to_string(self.home.path(LEGACY)).unwrap(), OLD);
        assert_eq!(
            fs::read_to_string(self.home.path(UNIFIED)).unwrap(),
            old_unified
        );
        assert!(!self.home.path(SELECTOR).exists());
        assert_eq!(self.location.active().await.unwrap().unwrap().raw(), OLD);
        self.host.shutdown().await;
    }
}

fn saved_store(runtime: &Runtime, key: &AccountKey) -> Arc<dyn SavedLogins> {
    runtime
        .pin()
        .accounts
        .as_ref()
        .unwrap()
        .saved(&key.provider)
        .unwrap()
}

fn edit_saved(runtime: &Runtime, key: &AccountKey, patch: Value, state: Option<LoginState>) {
    let store = saved_store(runtime, key);
    let previous = store.get(key).unwrap();
    let patch = to_raw_value(&patch).unwrap();
    let keys = store
        .save(
            &[Replacement {
                previous: Some(&previous),
                record: &patch,
                state,
            }],
            Fixed.now(),
        )
        .unwrap();
    assert_eq!(keys.as_slice(), std::slice::from_ref(key));
}

#[tokio::test(start_paused = true)]
async fn guard_restores_dual_selection_after_saved_project_edit() {
    let (home, runtime, key) = scene(true);
    let mut switch = DualSwitch::start(home, runtime, key.clone()).await;
    google_project::Edit::open(
        switch.home.home(),
        Arc::new(Fixed),
        &key.provider,
        "seat@example.invalid",
    )
    .unwrap()
    .set("fixture-project")
    .unwrap();

    switch.assert_restored(PAYLOAD).await;
    switch.host.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn guard_restores_newest_bytes_after_same_grant_renewal() {
    let (home, runtime, key) = scene(true);
    let mut switch = DualSwitch::start(home, runtime.clone(), key.clone()).await;
    let renewed = PAYLOAD
        .replace("access-fixture", "saved-renewal")
        .replace("2030-01-01", "2030-01-02");
    let store = saved_store(&runtime, &key);
    let previous = store.get(&key).unwrap();
    let token = Token::parse(&renewed).unwrap();
    let saved = Saved::read(&previous).unwrap();
    assert!(saved.unified.as_ref().unwrap().same_login(&token));
    let rotation = saved.renewed(&token).unwrap();
    store
        .renew_antigravity(&previous, &rotation, Fixed.now())
        .unwrap();
    let current = store.get(&key).unwrap();
    let record: Value = serde_json::from_str(current.record.get()).unwrap();
    assert_eq!(record["agyUnified"], renewed);
    assert_eq!(record["renewed"], Fixed.now().to_string());

    switch.assert_restored(&renewed).await;

    let newer_live = renewed
        .replace("saved-renewal", "live-renewal")
        .replace("2030-01-02", "2030-01-03");
    put(&switch.home, UNIFIED, &newer_live);
    assert_guard_rechecked(&mut switch.status).await;
    switch.assert_restored(&newer_live).await;
    switch.host.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn guard_waits_for_writeback_before_restoring_newer_saved_bytes() {
    let (home, runtime, key) = scene(true);
    let displaced = [
        Some(OLD.as_bytes().to_vec()),
        Some(login("old@example.invalid", "old-unified").into_bytes()),
    ];
    let backend = Arc::new(CountingEntries::default());
    *backend.memory.slots.lock().unwrap() = displaced.clone();
    put(&home, SYSTEM_SELECTOR, "");
    let location = Location::keyring(home.home(), Platform::Linux, backend.clone());
    let host = SwitchHost::selected(
        runtime.clone(),
        location.clone(),
        Probe::new(Desktop::Absent),
    );
    let mut status = host.status();
    let receipt = host.switch(key.clone()).await.unwrap();
    assert_eq!(receipt.notice, SwitchNotice::Unified);
    assert_eq!(receipt.timeline_error, None);
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    let mut selected = backend.memory.slots.lock().unwrap().clone();
    let writes_after_switch = backend.writes.load(Ordering::Relaxed);

    let renewed = PAYLOAD
        .replace("access-fixture", "saved-renewal")
        .replace("2030-01-01", "2030-01-02");
    let store = saved_store(&runtime, &key);
    let previous = store.get(&key).unwrap();
    let token = Token::parse(&renewed).unwrap();
    let rotation = Saved::read(&previous).unwrap().renewed(&token).unwrap();
    store
        .renew_antigravity(&previous, &rotation, Fixed.now())
        .unwrap();

    assert_guard_rechecked(&mut status).await;
    assert_eq!(backend.writes.load(Ordering::Relaxed), writes_after_switch);
    assert_eq!(*backend.memory.slots.lock().unwrap(), selected);
    assert!(home.path(SYSTEM_SELECTOR).is_file());
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    assert_switch_event(&home, "old@example.invalid");

    *backend.memory.slots.lock().unwrap() = displaced;
    fs::remove_file(home.path(SYSTEM_SELECTOR)).unwrap();
    assert_guard_rechecked(&mut status).await;
    selected[Slot::Unified as usize] = Some(renewed.as_bytes().to_vec());
    assert_eq!(*backend.memory.slots.lock().unwrap(), selected);
    assert!(home.path(SYSTEM_SELECTOR).is_file());
    assert_eq!(location.active().await.unwrap().unwrap().raw(), renewed);
    assert_switch_event(&home, "old@example.invalid");
    host.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn guard_stops_when_saved_login_has_a_new_refresh_grant() {
    let (home, runtime, key) = scene(true);
    let switch = DualSwitch::start(home, runtime.clone(), key.clone()).await;
    let new_grant = PAYLOAD.replace("refresh-fixture", "new-login-grant");
    edit_saved(&runtime, &key, json!({"agyUnified": new_grant}), None);

    switch.assert_external_selection().await;
}

#[tokio::test(start_paused = true)]
async fn guard_stops_when_only_the_saved_legacy_refresh_changes() {
    let (home, runtime, key) = scene(true);
    let switch = DualSwitch::start(home, runtime.clone(), key.clone()).await;
    assert_legacy_login(
        &switch.selected_legacy,
        "seat@example.invalid",
        "saved-legacy",
    );
    edit_saved(
        &runtime,
        &key,
        json!({"auth": {"refresh_token": "new-legacy-grant"}}),
        None,
    );
    let current = saved_store(&runtime, &key).get(&key).unwrap();
    let saved = Saved::read(&current).unwrap();
    assert_eq!(saved.auth.unwrap().refresh_token, "new-legacy-grant");
    assert_eq!(saved.unified.unwrap().raw(), PAYLOAD);

    switch.assert_external_selection().await;
}

#[tokio::test(start_paused = true)]
async fn guard_does_not_restore_a_removed_saved_legacy_grant() {
    let (home, runtime, key) = scene(true);
    let mut switch = DualSwitch::start(home, runtime.clone(), key.clone()).await;
    assert_legacy_login(
        &switch.selected_legacy,
        "seat@example.invalid",
        "saved-legacy",
    );
    edit_saved(&runtime, &key, json!({"auth": null}), None);
    let current = saved_store(&runtime, &key).get(&key).unwrap();
    let saved = Saved::read(&current).unwrap();
    assert!(saved.auth.is_none());
    assert_eq!(saved.unified.unwrap().raw(), PAYLOAD);

    let old_unified = switch.writeback();
    timeout(Duration::from_secs(31), switch.status.changed())
        .await
        .unwrap()
        .unwrap();
    let status = *switch.status.borrow_and_update();
    switch.host.shutdown().await;

    assert_eq!(fs::read_to_string(switch.home.path(LEGACY)).unwrap(), OLD);
    assert_eq!(
        fs::read_to_string(switch.home.path(UNIFIED)).unwrap(),
        old_unified
    );
    assert!(!switch.home.path(SELECTOR).exists());
    assert_eq!(status, Status::Failed(Error::Conflict));
}

#[tokio::test(start_paused = true)]
async fn guard_stops_when_a_saved_grant_matches_the_retained_desktop_slot() {
    let (home, runtime, key) = scene(false);
    let desktop = PAYLOAD.replace("access-fixture", "desktop-access");
    put(&home, LEGACY, OLD);
    put(&home, UNIFIED, &desktop);
    put(&home, SELECTOR, "");
    let location = Location::files(home.home());
    let host = SwitchHost::selected(
        runtime.clone(),
        location,
        Probe::new(Desktop::PresentOrUnknown),
    );
    let mut status = host.status();
    let receipt = host.switch(key.clone()).await.unwrap();
    assert_eq!(
        receipt.notice,
        SwitchNotice::DesktopKeepsItsLogin {
            agy_also_keeps_its_login: true
        }
    );
    assert_eq!(*status.borrow_and_update(), Status::Watching);
    let selected_legacy = fs::read_to_string(home.path(LEGACY)).unwrap();
    assert_legacy_login(&selected_legacy, "seat@example.invalid", "saved-legacy");
    assert_eq!(fs::read_to_string(home.path(UNIFIED)).unwrap(), desktop);

    edit_saved(&runtime, &key, json!({"agyUnified": PAYLOAD}), None);
    let current = saved_store(&runtime, &key).get(&key).unwrap();
    let saved = Saved::read(&current).unwrap();
    assert_eq!(saved.auth.unwrap().refresh_token, "saved-legacy");
    let retained = Token::parse(&desktop).unwrap();
    assert!(saved.unified.unwrap().same_login(&retained));

    put(&home, LEGACY, OLD);
    timeout(Duration::from_secs(31), status.changed())
        .await
        .unwrap()
        .unwrap();
    let observed = *status.borrow_and_update();
    host.shutdown().await;

    assert_eq!(fs::read_to_string(home.path(LEGACY)).unwrap(), OLD);
    assert_eq!(fs::read_to_string(home.path(UNIFIED)).unwrap(), desktop);
    assert!(home.path(SELECTOR).is_file());
    assert_eq!(observed, Status::Failed(Error::Conflict));
}

#[tokio::test(start_paused = true)]
async fn guard_stops_when_saved_login_is_disabled() {
    let (home, runtime, key) = scene(true);
    let switch = DualSwitch::start(home, runtime.clone(), key.clone()).await;
    edit_saved(
        &runtime,
        &key,
        json!({}),
        Some(LoginState {
            on: false,
            paused: false,
            off_until: None,
        }),
    );

    switch.assert_external_selection().await;
}

async fn guard_stops_after_policy_edit(patch: Value) {
    let (home, runtime, key) = scene(true);
    let switch = DualSwitch::start(home, runtime.clone(), key.clone()).await;
    edit_saved(&runtime, &key, patch, None);
    switch.assert_external_selection().await;
}

#[tokio::test(start_paused = true)]
async fn guard_stops_when_the_login_requires_sign_in_again() {
    guard_stops_after_policy_edit(json!({"lapsed": "Sign in again"})).await;
}

#[tokio::test(start_paused = true)]
async fn guard_stops_when_the_grant_becomes_access_only() {
    guard_stops_after_policy_edit(json!({"accessOnly": true})).await;
}

#[tokio::test(start_paused = true)]
async fn guard_stops_when_the_grant_becomes_held() {
    guard_stops_after_policy_edit(json!({"held": true})).await;
}

#[tokio::test(start_paused = true)]
async fn guard_stops_when_saved_grant_is_refused() {
    let (home, runtime, key) = scene(true);
    // A legacy refusal also applies to the unified track when they share a grant.
    edit_saved(
        &runtime,
        &key,
        json!({"auth": {"refresh_token": "refresh-fixture"}}),
        None,
    );
    let switch = DualSwitch::start(home, runtime.clone(), key.clone()).await;
    edit_saved(
        &runtime,
        &key,
        json!({"refused": "revoked:invalid_grant"}),
        None,
    );

    switch.assert_external_selection().await;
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
