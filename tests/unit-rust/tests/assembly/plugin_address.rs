//! Pin the order of listener notifications without sleeping or binding a port.
use super::*;

#[tokio::test]
async fn the_first_bind_unblocks_listing_and_only_a_move_changes_the_address() {
    let directory = Directory::default();
    assert!(!directory.serves(None));
    let wait = directory.listening();
    tokio::pin!(wait);
    tokio::select! { biased;
        _ = &mut wait => panic!("host could start before bind"),
        () = std::future::ready(()) => (),
    }
    let before = "127.0.0.1:41003".to_owned();
    directory.bound(before.clone());
    let mut address = wait.await;
    assert_eq!(address.borrow_and_update().as_ref(), Some(&before));
    directory.bound(before.clone());
    assert!(!address.has_changed().unwrap());
    directory.bound("127.0.0.1:41004".to_owned());
    assert!(address.has_changed().unwrap());
    assert_eq!(
        address.borrow_and_update().as_deref(),
        Some("127.0.0.1:41004")
    );
    assert!(!directory.serves(Some(&before)));
    assert!(directory.serves(Some("127.0.0.1:41004")));
}

#[tokio::test]
async fn moving_during_login_invalidates_the_origin_even_when_the_files_match() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let plugin = root.join("fixture.ts");
    std::fs::write(&plugin, "export default () => ({})").unwrap();
    std::fs::write(
        root.join("plugins.json"),
        serde_json::json!({"plugins":[{"spec": plugin}]}).to_string(),
    )
    .unwrap();
    let env = Environment {
        root: root.into(),
        cache: root.join("cache"),
        vars: Vec::new(),
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let store = Arc::new(Store::new(bun::Runtime::new(env, client)));
    let runtime = Runtime::create(
        root,
        Default::default(),
        Arc::new(moepie_core::clock::SystemClock),
    )
    .unwrap();
    runtime.plugins.bound("127.0.0.1:41003".to_owned());
    let files = Files::inspect(&store, &runtime).await.unwrap();
    let origin = Origin {
        store,
        init: files.init,
        targets: files.targets,
        disabled: files.disabled,
    };
    assert!(origin.current(&runtime.plugins).unwrap());
    let message = serde_json::to_value(&origin.init).unwrap();
    assert!(message.get("gateway").is_none());
    runtime.plugins.bound("127.0.0.1:41004".to_owned());
    assert!(!origin.current(&runtime.plugins).unwrap());
}
