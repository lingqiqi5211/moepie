use super::PAYLOAD;
use moepie_core::{
    accounts::{
        AccountKey,
        antigravity::{self, Desktop, Entry, Location, Platform, Slot, Switch, SwitchNotice},
    },
    clock::{Clock, Timestamp},
    gateway_settings::{GatewaySettings, Inputs},
    logins::{Error, Secret},
    providers::{ProviderFile, ProviderStore},
};
use moepie_server::{live::Runtime, signin::antigravity::switch};
use moepie_unit_tests::TestSandbox;
use serde_json::json;
use std::{
    fs,
    sync::{Arc, Mutex},
};

const UNIFIED: &str = ".gemini/antigravity-cli/antigravity-oauth-token-unified";
const LEGACY: &str = ".gemini/antigravity-cli/antigravity-oauth-token";
const SELECTOR: &str = ".gemini/antigravity-cli/antigravity-oauth-token-unified-session";
const SYSTEM_SELECTOR: &str = ".gemini/antigravity-unified-session";
const DESKTOP: &str = ".gemini/antigravity/desktop-credentials.fixture";
const OLD: &str =
    r#"{"token":{"refresh_token":"old-legacy"},"id_token_email":"old@example.invalid"}"#;

struct Fixed;
impl Clock for Fixed {
    fn now(&self) -> Timestamp {
        "2029-12-31T00:00:00Z".parse().unwrap()
    }
}

fn scene(dual: bool) -> (TestSandbox, Arc<Runtime>, AccountKey) {
    let h = TestSandbox::new();
    let key = AccountKey {
        provider: antigravity::ID.into(),
        id: "choice".into(),
    };
    let mut row = json!({
        "id": key.id, "agent": antigravity::ID, "user": "seat@example.invalid", "on": true,
        "auth": { "refresh_token": "saved-legacy" }
    });
    if dual {
        row["agyUnified"] = json!(PAYLOAD);
    }
    Inputs::initialize(h.home(), GatewaySettings::default()).unwrap();
    ProviderFile::open(&h.path("v2/providers.json"))
        .unwrap()
        .insert(antigravity::provider())
        .unwrap();
    fs::write(h.path("logins.json"), json!([row]).to_string()).unwrap();
    let rt = Arc::new(Runtime::open(h.home(), Arc::new(Fixed)).unwrap());
    (h, rt, key)
}

fn put(h: &TestSandbox, path: &str, bytes: impl AsRef<[u8]>) {
    let target = h.path(path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(target, bytes).unwrap();
}

#[tokio::test]
async fn dual_switch_backs_up_both_displaced_slots_and_stops_on_external_change() {
    let (h, rt, key) = scene(true);
    let live = PAYLOAD
        .replace("Seat@", "Old@")
        .replace("refresh-fixture", "old-unified");
    put(&h, LEGACY, OLD);
    put(&h, UNIFIED, &live);
    put(&h, SELECTOR, "");
    put(&h, DESKTOP, "desktop fixture");
    let location = Location::files(h.home());
    let logins = fs::read(h.path("logins.json")).unwrap();
    let (guard, status) = switch(rt, key, location.clone(), Desktop::PresentOrUnknown)
        .await
        .unwrap();
    assert_eq!(status, SwitchNotice::Unified);
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    assert_eq!(
        fs::read_to_string(h.path("agy-keyring-backup.json")).unwrap(),
        live
    );
    assert_eq!(
        fs::read_to_string(h.path("agy-keyring-backup-other.json")).unwrap(),
        OLD
    );
    assert_eq!(
        fs::read_to_string(h.path(DESKTOP)).unwrap(),
        "desktop fixture"
    );
    assert_eq!(fs::read(h.path("logins.json")).unwrap(), logins);
    put(&h, UNIFIED, &live);
    let guard = guard.recheck(true).await.unwrap().unwrap();
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    let changed = live.replace("access-fixture", "external-refresh");
    put(&h, UNIFIED, &changed);
    assert!(guard.recheck(true).await.unwrap().is_none());
    assert_eq!(location.active().await.unwrap().unwrap().raw(), changed);
}

#[tokio::test]
async fn legacy_switch_can_keep_the_selected_unified_session_and_obeys_a_later_pause() {
    let (h, rt, key) = scene(false);
    put(&h, LEGACY, OLD);
    put(&h, UNIFIED, PAYLOAD);
    put(&h, SELECTOR, "");
    let location = Location::files(h.home());
    let (guard, status) = switch(
        rt.clone(),
        key.clone(),
        location.clone(),
        Desktop::PresentOrUnknown,
    )
    .await
    .unwrap();
    assert_eq!(
        status,
        SwitchNotice::DesktopKeepsItsLogin {
            agy_also_keeps_its_login: true
        }
    );
    assert_eq!(location.active().await.unwrap().unwrap().raw(), PAYLOAD);
    assert!(
        fs::read_to_string(h.path(LEGACY))
            .unwrap()
            .contains("saved-legacy")
    );
    let mut rows: serde_json::Value =
        serde_json::from_slice(&fs::read(h.path("logins.json")).unwrap()).unwrap();
    rows[0]["paused"] = json!(true);
    fs::write(h.path("logins.json"), rows.to_string()).unwrap();
    put(&h, LEGACY, OLD);
    assert!(matches!(guard.recheck(true).await, Err(Error::Conflict)));
    let reopened = Arc::new(Runtime::open(h.home(), Arc::new(Fixed)).unwrap());
    assert!(matches!(
        switch(reopened, key, location, Desktop::Absent).await,
        Err(Error::Conflict)
    ));
    assert_eq!(fs::read_to_string(h.path(LEGACY)).unwrap(), OLD);
    assert_eq!(fs::read_to_string(h.path(UNIFIED)).unwrap(), PAYLOAD);
}

#[tokio::test]
async fn a_legacy_switch_without_desktop_selects_legacy_and_keeps_unified() {
    let (h, rt, key) = scene(false);
    put(&h, LEGACY, OLD);
    put(&h, UNIFIED, PAYLOAD);
    put(&h, SELECTOR, "");
    let location = Location::files(h.home());
    let (_, notice) = switch(rt, key, location.clone(), Desktop::Absent)
        .await
        .unwrap();
    assert_eq!(notice, SwitchNotice::Legacy);
    assert!(!h.path(SELECTOR).exists());
    assert_eq!(
        location
            .active()
            .await
            .unwrap()
            .unwrap()
            .auth()
            .refresh_token,
        "saved-legacy"
    );
    assert_eq!(fs::read_to_string(h.path(UNIFIED)).unwrap(), PAYLOAD);
}

#[derive(Default)]
struct Memory {
    slots: Mutex<[Option<Vec<u8>>; 2]>,
    fail: Option<Error>,
}

impl Entry for Memory {
    fn read(&self, slot: Slot) -> antigravity::EntryOp<'_, Option<Secret>> {
        Box::pin(async move {
            Ok(self.slots.lock().unwrap()[slot as usize]
                .clone()
                .map(Secret))
        })
    }
    fn write<'a>(&'a self, slot: Slot, secret: &'a Secret) -> antigravity::EntryOp<'a, ()> {
        Box::pin(async move {
            if let Some(error) = self.fail.filter(|_| slot == Slot::Unified) {
                return Err(error);
            }
            self.slots.lock().unwrap()[slot as usize] = Some(secret.0.clone());
            Ok(())
        })
    }
    fn remove(&self, slot: Slot) -> antigravity::EntryOp<'_, ()> {
        Box::pin(async move {
            self.slots.lock().unwrap()[slot as usize] = None;
            Ok(())
        })
    }
}

#[tokio::test]
async fn a_known_partial_write_rolls_back_and_mac_slot_bytes_round_trip() {
    let (h, rt, key) = scene(true);
    let expected = [Some(OLD.as_bytes().to_vec()), None];
    let until = Fixed.now();
    let row = rt
        .pin()
        .accounts
        .as_ref()
        .unwrap()
        .saved(antigravity::ID)
        .unwrap()
        .get(&key)
        .unwrap();
    let failing = Arc::new(Memory {
        slots: Mutex::new(expected.clone()),
        fail: Some(Error::Storage),
    });
    let location = Location::keyring(h.home(), Platform::Mac, failing.clone());
    let change = Switch::prepare(h.home(), location, &row, Desktop::Absent, until)
        .await
        .unwrap();
    assert_eq!(change.apply(async { Ok(()) }).await, Err(Error::Storage));
    assert_eq!(*failing.slots.lock().unwrap(), expected);
    assert!(!h.path(SYSTEM_SELECTOR).exists());

    let backend = Arc::new(Memory::default());
    let source = Location::keyring(h.home(), Platform::Mac, backend.clone());
    let (_, status) = switch(rt, key, source.clone(), Desktop::Absent)
        .await
        .unwrap();
    assert_eq!(status, SwitchNotice::Unified);
    assert!(h.path(SYSTEM_SELECTOR).is_file());
    assert!(!h.path(SELECTOR).exists());
    assert!(
        backend.slots.lock().unwrap()[Slot::Unified as usize]
            .as_ref()
            .unwrap()
            .starts_with(b"go-keyring-base64:")
    );
    assert_eq!(source.active().await.unwrap().unwrap().raw(), PAYLOAD);
}

#[tokio::test]
async fn an_unknown_native_write_stops_without_issuing_rollback_writes() {
    let (h, rt, key) = scene(true);
    let backend = Arc::new(Memory {
        slots: Mutex::new([Some(OLD.as_bytes().to_vec()), None]),
        fail: Some(Error::Timeout),
    });
    let location = Location::keyring(h.home(), Platform::Windows, backend.clone());
    assert!(matches!(
        switch(rt, key, location, Desktop::Absent).await,
        Err(Error::Recovery)
    ));
    let slots = backend.slots.lock().unwrap();
    let legacy = slots[Slot::Legacy as usize].as_deref().unwrap();
    assert!(
        std::str::from_utf8(legacy)
            .unwrap()
            .contains("saved-legacy")
    );
    assert!(slots[Slot::Unified as usize].is_none());
    assert!(!h.path(SYSTEM_SELECTOR).exists());
    assert_eq!(
        fs::read_to_string(h.path("agy-keyring-backup.json")).unwrap(),
        OLD
    );
}

#[tokio::test]
async fn a_selector_only_edit_ends_the_guard() {
    let (h, rt, key) = scene(true);
    put(&h, LEGACY, OLD);
    let (guard, _) = switch(rt, key, Location::files(h.home()), Desktop::Absent)
        .await
        .unwrap();
    fs::remove_file(h.path(SELECTOR)).unwrap();
    assert!(guard.recheck(true).await.unwrap().is_none());
    assert!(!h.path(SELECTOR).exists());
    assert_eq!(fs::read_to_string(h.path(UNIFIED)).unwrap(), PAYLOAD);
}

#[tokio::test]
async fn a_later_unchanged_switch_still_invalidates_the_old_guard() {
    let (h, rt, key) = scene(true);
    let old = PAYLOAD.replace("Seat@", "Old@");
    put(&h, UNIFIED, &old);
    put(&h, SELECTOR, "");
    let location = Location::files(h.home());
    let (first, _) = switch(rt.clone(), key.clone(), location.clone(), Desktop::Absent)
        .await
        .unwrap();
    switch(rt, key, location.clone(), Desktop::Absent)
        .await
        .unwrap();
    put(&h, UNIFIED, &old);
    assert!(first.recheck(true).await.unwrap().is_none());
    assert_eq!(location.active().await.unwrap().unwrap().raw(), old);
}

#[tokio::test]
async fn disabled_discovery_survives_restart_and_keeps_both_slots() {
    let (h, _, key) = scene(true);
    put(&h, "settings.json", r#"{"noAccountDiscovery":true}"#);
    put(&h, LEGACY, OLD);
    put(&h, UNIFIED, PAYLOAD);
    let original = fs::read(h.path("logins.json")).unwrap();
    let runtime = Arc::new(Runtime::open(h.home(), Arc::new(Fixed)).unwrap());
    assert!(matches!(
        switch(runtime, key, Location::files(h.home()), Desktop::Absent).await,
        Err(Error::Storage)
    ));
    assert_eq!(fs::read(h.path("logins.json")).unwrap(), original);
    assert_eq!(fs::read_to_string(h.path(LEGACY)).unwrap(), OLD);
    assert_eq!(fs::read_to_string(h.path(UNIFIED)).unwrap(), PAYLOAD);
    assert!(!h.path(SELECTOR).exists());
}

#[tokio::test]
async fn windows_and_linux_adapters_receive_raw_utf8() {
    for platform in [Platform::Windows, Platform::Linux] {
        let (h, rt, key) = scene(true);
        let backend = Arc::new(Memory::default());
        let source = Location::keyring(h.home(), platform, backend.clone());
        switch(rt, key, source.clone(), Desktop::Absent)
            .await
            .unwrap();
        assert_eq!(
            backend.slots.lock().unwrap()[Slot::Unified as usize].as_deref(),
            Some(PAYLOAD.as_bytes())
        );
        assert_eq!(source.active().await.unwrap().unwrap().raw(), PAYLOAD);
    }
}

#[test]
fn native_key_targets_match_the_old_slot_names() {
    assert_eq!(Slot::Legacy.windows_target(), "gemini:antigravity");
    assert_eq!(Slot::Unified.windows_target(), "gemini:antigravity-unified");
    assert_eq!(
        Slot::Unified.linux_attributes(),
        [("service", "gemini"), ("username", "antigravity-unified")]
    );
}
