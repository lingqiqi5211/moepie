//! Publish between the guard's forced reload and its final checkout check.
use crate::{
    live::{Frame, Runtime},
    signin::antigravity::switch,
};
use moepie_core::{
    accounts::{
        AccountKey,
        antigravity::{self, Desktop, GuardStatus, Location},
    },
    clock::{Clock, Timestamp},
    gateway_settings::{GatewayFile, GatewaySettings, Inputs},
    logins::Error,
    providers::{ProviderFile, ProviderStore},
};
use serde_json::json;
use std::{
    fs,
    sync::{Arc, Mutex, Weak},
};

struct Publication {
    runtime: Weak<Runtime>,
    before: Arc<Frame>,
    edit_proxy: bool,
}

#[derive(Default)]
struct Relist(Mutex<Option<Publication>>);

impl Clock for Relist {
    fn now(&self) -> Timestamp {
        // The first time read after reload has published the new frame is
        // the availability check on the pinned account. No timing race.
        let pending =
            self.0.lock().unwrap().take_if(|event| {
                !Arc::ptr_eq(&event.before, &event.runtime.upgrade().unwrap().pin())
            });
        if let Some(event) = pending {
            let rt = event.runtime.upgrade().unwrap();
            if event.edit_proxy {
                let file = GatewayFile::open(&rt.root).unwrap();
                let old = file.snapshot();
                let mut new = old.settings.clone();
                new.proxy = "direct".into();
                file.replace(&old.revision(), new).unwrap();
            }
            rt.publish_fixture_plugin("fixture-relisted");
        }
        "2029-12-31T00:00:00Z".parse().unwrap()
    }
}

fn saved_account() -> (tempfile::TempDir, AccountKey) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    Inputs::initialize(root, GatewaySettings::default()).unwrap();
    ProviderFile::open(&root.join("v2/providers.json"))
        .unwrap()
        .insert(antigravity::provider())
        .unwrap();
    let key = AccountKey {
        provider: antigravity::ID.into(),
        id: "chosen".into(),
    };
    let rows = json!([{
        "id": key.id, "agent": key.provider, "user": "chosen@example.invalid",
        "on": true, "auth": {"refresh_token": "fixture-chosen"}
    }]);
    fs::write(root.join("logins.json"), rows.to_string()).unwrap();
    (dir, key)
}

async fn recheck(edit_proxy: bool) {
    let (dir, key) = saved_account();
    let root = dir.path();
    let old = json!({
        "token": {"refresh_token": "fixture-old"}, "id_token_email": "old@example.invalid"
    });
    let slot = root.join(".gemini/antigravity-cli/antigravity-oauth-token");
    fs::create_dir_all(slot.parent().unwrap()).unwrap();
    fs::write(&slot, old.to_string()).unwrap();
    let clock = Arc::new(Relist::default());
    let rt = Arc::new(Runtime::open(root, clock.clone()).unwrap());
    let location = Location::files(root);
    let (mut guard, _) = switch(rt.clone(), key, location.clone(), Desktop::Absent)
        .await
        .unwrap();
    assert!(guard.has_displaced_logins());
    let chosen = fs::read(&slot).unwrap();
    assert_eq!(
        location.active().await.unwrap().unwrap().user(),
        "chosen@example.invalid"
    );
    fs::write(&slot, old.to_string()).unwrap();
    let before = rt.pin();
    *clock.0.lock().unwrap() = Some(Publication {
        runtime: Arc::downgrade(&rt),
        before: before.clone(),
        edit_proxy,
    });
    let result = guard.recheck_observed().await;
    assert!(clock.0.lock().unwrap().is_none());
    let after = rt.pin();
    assert!(after.generation.providers.get("fixture-relisted").is_some());
    assert!(!Arc::ptr_eq(&before.generation, &after.generation));
    assert_eq!(before.same_local_accounts(&after), !edit_proxy);
    if edit_proxy {
        assert_eq!(result, Err(Error::Conflict));
        assert_eq!(fs::read_to_string(&slot).unwrap(), old.to_string());
    } else {
        assert_eq!(result, Ok(GuardStatus::Watching));
        assert_eq!(fs::read(&slot).unwrap(), chosen);
    }
}

#[test]
fn local_account_checkout_rejects_a_replaced_library_with_the_same_inputs() {
    let (dir, key) = saved_account();
    let clock = Arc::new(Relist::default());
    let runtime = Runtime::open(dir.path(), clock.clone()).unwrap();
    let pinned = runtime.pin();
    let mut replacement = Runtime::open(dir.path(), clock).unwrap().pin();
    let replacement = Arc::get_mut(&mut replacement).unwrap();
    // Reuse the provider inputs while keeping the independently assembled library.
    Arc::get_mut(&mut replacement.generation)
        .unwrap()
        .local_inputs = pinned.generation.local_inputs.clone();
    assert!(Arc::ptr_eq(
        &pinned.generation.local_inputs,
        &replacement.generation.local_inputs
    ));
    let original = pinned.accounts.as_ref().unwrap();
    let replaced = replacement.accounts.as_ref().unwrap();
    assert!(!Arc::ptr_eq(original, replaced));
    let checked = original.saved(&key.provider).unwrap().get(&key).unwrap();
    let fresh = replaced.saved(&key.provider).unwrap().get(&key).unwrap();
    assert_eq!(checked.record.get(), fresh.record.get());

    assert!(!pinned.same_local_accounts(replacement));
}

#[tokio::test]
async fn relisting_during_checkout_keeps_the_displaced_writer_guard() {
    recheck(false).await;
}

#[tokio::test]
async fn relisting_during_checkout_cannot_mask_a_local_proxy_edit() {
    recheck(true).await;
}
