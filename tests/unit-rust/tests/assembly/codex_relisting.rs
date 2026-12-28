//! Keep the production host and the real quota GET. Control only the gap
//! between pinning an HTTP turn and asking the host for its readings.
use super::*;
use moepie_gateway::live::{Frame, Subscriptions};

fn pin(rig: &Rig) -> Frame {
    let active = rig.runtime.pin();
    let mut frame = Frame::new(
        active.generation.clone(),
        Some(active.connections.clients.clone()),
    );
    frame.subscriptions = Some(Arc::new(Subscriptions::new(
        active.accounts.clone().unwrap(),
    )));
    frame.plugins = active.plugins.projection.clone();
    frame
}

#[tokio::test]
async fn a_plugin_relist_preserves_pinned_seats_and_refreshes_their_caps() {
    let vendor = Vendor::start(Expiry::None, 91).await;
    let rig = Rig::start(&vendor, true).await;
    let pinned = pin(&rig);
    for id in ["fixture-first", "fixture-second"] {
        rig.runtime.publish_fixture_plugin(id);
        let current = rig.runtime.pin();
        assert!(pinned.generation.providers.get(id).is_none());
        assert!(current.generation.local_inputs.get(id).is_none());
        assert!(Arc::ptr_eq(
            &pinned.generation.local_inputs,
            &current.generation.local_inputs,
        ));
        let now = SystemClock.now();
        let old = pinned
            .subscriptions
            .as_ref()
            .unwrap()
            .snapshot(&pinned.generation, now)
            .unwrap();
        let fresh = pin(&rig);
        assert!(fresh.generation.providers.get(id).is_some());
        let live = fresh
            .subscriptions
            .as_ref()
            .unwrap()
            .snapshot(&fresh.generation, now)
            .unwrap();
        assert!(Arc::ptr_eq(&old, &live));
    }
    let readings = rig
        .accounts
        .frame_readings(&pinned, SystemClock.now())
        .await
        .unwrap();
    let _ = rig.ledger().await;
    assert!(!readings.unavailable_accounts.contains("codex"));
    let pool = &readings.accounts["codex"];
    assert_eq!(
        pool.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        ["one", "two"]
    );
    assert!(pool.iter().all(|a| !a.disabled));
    let limits = &readings.allowances["codex@one"].limits;
    assert_eq!(limits.len(), 2);
    for (seconds, used) in [(18_000, 91.0), (604_800, 7.0)] {
        let window = limits
            .iter()
            .find(|limit| limit.span == Duration::from_secs(seconds))
            .unwrap();
        assert_eq!(window.used, used);
    }
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [("ws-one".into(), "Bearer stale-one".into())]
    );
    assert!(vendor.calls.posts.lock().unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn a_saved_seat_edit_during_discovery_cannot_inherit_the_old_routing_identity() {
    use moepie_core::secrets::Security;
    use std::{os::unix::fs::symlink, path::Path};

    let home = TestSandbox::create();
    Inputs::initialize(home.home(), GatewaySettings::default()).unwrap();
    ProviderFile::open(&home.path("v2/providers.json"))
        .unwrap()
        .insert(codex::provider())
        .unwrap();
    let helper = home.path("security");
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/unit-rust/tests/codex_signin/security-fixture.sh");
    symlink(script, &helper).unwrap();
    let security =
        Security::fixture(&helper, Duration::from_secs(5), Duration::from_secs(3)).unwrap();
    fs::create_dir(home.path(".codex")).unwrap();
    fs::write(
        home.path(".codex/config.toml"),
        "cli_auth_credentials_store='keyring'",
    )
    .unwrap();
    let auth = |seat: &str| {
        json!({"auth_mode":"chatgpt","tokens":{
            "id_token":TEAM,"account_id":seat,"access_token":seat,"refresh_token":"synthetic"
        }})
    };
    fs::write(home.path("item"), auth("ws-one").to_string()).unwrap();
    let mut rows = json!([
        {"id":"one","agent":"codex","user":MAIL,"auth":auth("ws-one"),"on":true},
        {"id":"two","agent":"codex","user":SECOND_USER,"auth":auth("ws-two"),"on":true}
    ]);
    fs::write(home.path("logins.json"), rows.to_string()).unwrap();
    let local = Codex::isolated(home.home(), home.path(".codex"), Some(security));
    let rt = Runtime::with_codex(home.home(), Arc::new(SystemClock), local.clone()).unwrap();
    let pinned = rt.pin();
    let enabled = || {
        let frame = rt.pin();
        let snapshot = frame
            .accounts
            .as_ref()
            .unwrap()
            .snapshot(&frame.generation.local_inputs, SystemClock.now())
            .unwrap();
        snapshot.accounts["codex"]
            .iter()
            .find(|s| s.login.key.id == "two")
            .unwrap()
            .login
            .enabled()
    };
    assert!(enabled());
    // The isolated keychain helper atomically changes only the saved seat,
    // after the initial disk check but before the library is assembled.
    rows[1]["on"] = false.into();
    fs::write(home.path("replace-bookmark-on-recheck"), rows.to_string()).unwrap();
    fs::write(home.path("wrote-item"), []).unwrap();
    fs::write(home.path("observed-item"), []).unwrap();
    local.retry_keychain();
    rt.publish_fixture_plugin("fixture-edit");
    assert!(!home.path("replace-bookmark-on-recheck").exists());
    let changed = rt.pin();
    assert!(!enabled(), "the publication missed the edit");
    assert!(
        !Arc::ptr_eq(
            &pinned.generation.local_inputs,
            &changed.generation.local_inputs
        ),
        "the edited library was published with the old routing identity"
    );
    rt.publish_fixture_plugin("fixture-stable");
    assert!(Arc::ptr_eq(
        &changed.generation.local_inputs,
        &rt.pin().generation.local_inputs
    ));
}

#[tokio::test]
async fn a_relist_during_quota_recovery_keeps_the_renewed_limit_and_one_attempt() {
    let vendor = Vendor::start(Expiry::Usage, 91).await;
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(None);
    let (renewing, release_renewal) = vendor.pause_oauth();
    let (reply, ()) = tokio::join!(rig.turn_before_quota_deadline(&key), async {
        timeout(Duration::from_secs(10), renewing)
            .await
            .unwrap()
            .unwrap();
        rig.runtime.publish_fixture_plugin("fixture-renewing");
        let (checking, release_check) = RequestPause::arm(&vendor.calls.pause_usage);
        release_renewal.send(()).unwrap();
        timeout(Duration::from_secs(10), checking)
            .await
            .unwrap()
            .unwrap();
        // The new credential is visible, but its quota is not known yet.
        let renewed = rig.runtime.pin();
        rig.runtime.publish_fixture_plugin("fixture-rechecking");
        assert!(Arc::ptr_eq(
            &renewed.generation.local_inputs,
            &rig.runtime.pin().generation.local_inputs,
        ));
        release_check.send(()).unwrap();
    });
    assert_eq!(reply.status(), 200);
    assert!(reply.text().await.unwrap().contains("ok"));
    assert_eq!((rig.first_usage)(), Some(91.));
    let rows = rig.ledger().await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].provider_account.as_str(), rows[0].tries),
        (SECOND_USER, 1)
    );
    assert_eq!(vendor.calls.oauth.lock().unwrap().len(), 1);
    assert_eq!(
        *vendor.calls.usage.lock().unwrap(),
        [
            ("ws-one".into(), "Bearer stale-one".into()),
            ("ws-one".into(), "Bearer fresh-one".into()),
        ]
    );
    let posts = vendor.calls.posts.lock().unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].0["chatgpt-account-id"], "ws-two");
}

#[tokio::test]
async fn a_plugin_relist_during_a_cold_model_fetch_keeps_the_authorized_turn() {
    let vendor = Vendor::start(Expiry::None, 76).await;
    let rig = Rig::start(&vendor, true).await;
    let key = rig.key(Some("one"));
    let (entered, resume) = RequestPause::arm(&vendor.calls.pause_models);
    let (reply, ()) = tokio::join!(rig.turn(&key, Some("one"), false), async {
        timeout(Duration::from_secs(10), entered)
            .await
            .unwrap()
            .unwrap();
        rig.runtime.publish_fixture_plugin("fixture-models");
        resume.send(()).unwrap();
    });
    let status = reply.status();
    let body = reply.text().await.unwrap();
    let rows = rig.ledger().await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("ok"));
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].status, rows[0].tries), (200, 1));
    assert_eq!(vendor.calls.models.lock().unwrap().len(), 1);
    assert_eq!(vendor.calls.posts.lock().unwrap().len(), 1);
    assert_eq!(vendor.calls.usage.lock().unwrap().len(), 1);
    assert!(vendor.calls.oauth.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_plugin_relist_does_not_hide_changed_credentials_or_proxy() {
    // Change just one input before publishing. No intervening reload may
    // invalidate the old request before the directory notification arrives.
    for change in [".codex/auth.json", "logins.json", "proxy"] {
        let vendor = Vendor::start(Expiry::None, 76).await;
        let rig = Rig::start(&vendor, true).await;
        let pinned = pin(&rig);
        if change == "proxy" {
            let file = moepie_core::gateway_settings::GatewayFile::open(rig.home.home()).unwrap();
            let original = file.snapshot();
            let mut changed = original.settings.clone();
            changed.proxy = "direct".into();
            file.replace(&original.revision(), changed).unwrap();
        } else {
            let file = rig.home.path(change);
            let mut data: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            if change == "logins.json" {
                data[0]["on"] = false.into();
            } else {
                data["tokens"]["access_token"] = "replacement-one".into();
            }
            fs::write(file, data.to_string()).unwrap();
        }
        rig.runtime.publish_fixture_plugin("fixture-next");
        assert_eq!(
            rig.runtime.pin().generation.serial,
            pinned.generation.serial + 1
        );
        let readings = rig
            .accounts
            .frame_readings(&pinned, SystemClock.now())
            .await
            .unwrap();
        let _ = rig.ledger().await;
        assert!(readings.unavailable_accounts.contains("codex"), "{change}");
        assert!(readings.accounts["codex"].is_empty());
        assert!(vendor.calls.usage.lock().unwrap().is_empty());
        assert!(vendor.calls.oauth.lock().unwrap().is_empty());
    }
}
