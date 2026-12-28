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
        assert!(pinned.generation.providers.get(id).is_none());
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
