use super::*;

#[tokio::test]
async fn renewal_rechecks_storage_after_creating_a_local_bookmark() {
    let h = home();
    let local = super::super::security::fixture(&h, "auto");
    let old = auth("ws-one", "first");
    providers(&h)
        .insert(moepie_core::accounts::codex::provider())
        .unwrap();
    put(&h, ".codex", old.clone());
    fs::write(h.path("item"), old.to_string()).unwrap();
    fs::write(h.path("deny-read-after-bookmark"), []).unwrap();
    let rt = Arc::new(Runtime::with_codex(h.home(), Arc::new(SystemClock), local.clone()).unwrap());
    let frame = rt.pin();
    let snapshot = frame
        .accounts
        .as_ref()
        .unwrap()
        .snapshot(&frame.generation.providers, Timestamp::now())
        .unwrap();
    let key = snapshot.accounts["codex"][0].login.key.clone();
    assert!(!h.path("logins.json").exists());
    let vendor = Vendor::serve(vec![rotated()]).await;
    let adapter = Arc::new(
        ChatGpt::fixture(
            local,
            Arc::new(SystemClock),
            vendor.addr,
            vendor.addr.port(),
        )
        .unwrap(),
    );
    let renewals = adapter.renewals(rt);
    let result = renewals.renew(key.clone(), previous()).await;
    renewals.shutdown().await;
    assert!(vendor.calls.lock().unwrap().is_empty());
    assert!(matches!(result, Err(Error::Unavailable)));
    let saved = read(&h, "logins.json");
    assert_eq!(saved[0]["id"], key.id);
    assert_eq!(saved[0]["auth"], old);
    assert_eq!(read(&h, "item"), old);
    assert_eq!(read(&h, ".codex/auth.json"), old);
}
