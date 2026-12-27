use super::*;
use moepie_core::gateway_settings::{GatewayFile, Inputs};
use moepie_gateway::{live::Subscriptions, plan::Readings};
use moepie_server::live::{Frame, Runtime};

const BAD: &str = r#"[{"auth":"secret-broken""#;
fn setup(root: &Path) -> ProviderFile {
    Inputs::initialize(root, Default::default()).unwrap();
    let file = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
    file.insert(provider()).unwrap();
    file
}
fn read(f: &Frame) -> Readings {
    Subscriptions::new(f.accounts.as_ref().unwrap().clone())
        .read(&f.generation, NOW)
        .unwrap()
}
fn unavailable(f: &Frame) {
    let refusal = planning::route(&f.generation, &read(f), "").err().unwrap();
    assert_eq!(refusal.status, 503);
    assert!(
        refusal
            .message
            .contains("subscription account data unavailable")
    );
    assert!(!refusal.message.contains("secret"));
}
fn stable(runtime: &Runtime) {
    let serial = runtime.pin().generation.serial;
    for _ in 0..3 {
        assert!(!runtime.poll().unwrap());
    }
    assert_eq!(runtime.pin().generation.serial, serial);
}

#[test]
fn cold_damage_is_distinct_from_no_login_and_recovers_without_restart() {
    let home = TestSandbox::new();
    setup(home.home());
    let path = home.path("logins.json");
    fs::write(&path, BAD).unwrap();
    let runtime = Runtime::open(home.home(), clock()).unwrap();
    unavailable(&runtime.pin());
    assert_eq!(
        planning::route_model(
            &runtime.pin().generation,
            &read(&runtime.pin()),
            "",
            "model"
        )
        .err()
        .unwrap()
        .status,
        503
    );
    stable(&runtime);
    let f = runtime.pin();
    let store = f.accounts.as_ref().unwrap();
    assert!(store.edit(set("a", Setting::On), NOW).is_err());
    assert!(store.edit(set("a", Setting::Weight(3)), NOW).is_err());
    let row = to_raw_value(&json!({"agent":"pool","user":"extra"})).unwrap();
    assert!(
        store
            .saved("pool")
            .unwrap()
            .save(
                &[Replacement {
                    previous: None,
                    record: &row,
                    state: None
                }],
                NOW
            )
            .is_err()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), BAD);
    assert!(!home.path("logins.json.bak").exists());
    fs::write(&path, "[]").unwrap();
    assert!(runtime.poll().unwrap());
    let empty = runtime.pin();
    assert_eq!(
        planning::route(&empty.generation, &read(&empty), "")
            .err()
            .unwrap()
            .status,
        404
    );
    fs::write(&path, TWO).unwrap();
    assert!(runtime.poll().unwrap());
    assert_eq!(read(&runtime.pin()).accounts["pool"].len(), 2);
    stable(&runtime);
}

#[test]
fn backup_can_appear_late_but_never_authorizes_gateway_repairs() {
    let home = TestSandbox::new();
    setup(home.home());
    let path = home.path("logins.json");
    fs::write(&path, BAD).unwrap();
    let runtime = Runtime::open(home.home(), clock()).unwrap();
    fs::write(home.path("logins.json.bak"), TWO).unwrap();
    assert!(runtime.poll().unwrap());
    for rt in [&runtime, &Runtime::open(home.home(), clock()).unwrap()] {
        stable(rt);
        let frame = rt.pin();
        let store = frame.accounts.as_ref().unwrap();
        assert_eq!(
            store
                .snapshot(&frame.generation.providers, NOW)
                .unwrap()
                .discovery,
            Discovery::Recovered
        );
        assert_eq!(read(&frame).accounts["pool"].len(), 2);
        assert_eq!(
            store.edit(set("a", Setting::Off), NOW),
            Err(Error::InvalidData)
        );
        assert_eq!(
            store.edit(set("a", Setting::Weight(2)), NOW),
            Err(Error::InvalidData)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), BAD);
    }
    fs::write(&path, TWO).unwrap();
    assert!(runtime.poll().unwrap());
    stable(&runtime);
}

#[test]
fn backup_replacement_removal_and_return_require_new_checkouts() {
    let home = TestSandbox::new();
    setup(home.home());
    let path = home.path("logins.json");
    let backup = home.path("logins.json.bak");
    fs::write(&path, BAD).unwrap();
    fs::write(&backup, TWO).unwrap();
    let runtime = Runtime::open(home.home(), clock()).unwrap();
    let handle = || {
        runtime
            .pin()
            .accounts
            .as_ref()
            .unwrap()
            .saved("pool")
            .unwrap()
    };
    let old = handle();
    let first = old.get(&key("a")).unwrap();
    let auth = to_raw_value(&json!({"token":"fresh"})).unwrap();
    fs::write(&backup, TWO.replace("South", "North-2")).unwrap();
    assert!(runtime.poll().unwrap());
    stable(&runtime);
    assert_eq!(read(&runtime.pin()).accounts["pool"][1].user, "North-2");
    assert!(old.get(&key("a")).is_err());
    let changed = handle();
    let second = changed.get(&key("a")).unwrap();
    assert_eq!(
        changed.renew(&first, &auth, None, NOW),
        Err(Error::Conflict)
    );
    fs::remove_file(&backup).unwrap();
    assert!(runtime.poll().unwrap());
    unavailable(&runtime.pin());
    stable(&runtime);
    assert!(changed.get(&key("a")).is_err());
    fs::write(&backup, TWO).unwrap();
    assert!(runtime.poll().unwrap());
    stable(&runtime);
    let current = handle();
    assert_eq!(old.get(&key("a")).err(), Some(Error::Conflict));
    assert_eq!(old.renew(&first, &auth, None, NOW), Err(Error::Conflict));
    for row in [&first, &second] {
        assert_eq!(current.renew(row, &auth, None, NOW), Err(Error::Conflict));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), BAD);
    let fresh = current.get(&key("a")).unwrap();
    current.renew(&fresh, &auth, None, NOW).unwrap();
    assert!(fs::read_to_string(&path).unwrap().contains("fresh"));
    assert_eq!(fs::read_to_string(&backup).unwrap(), TWO);
}

#[test]
fn snapshot_error_is_confined_to_subscriptions() {
    let home = TestSandbox::new();
    setup(home.home());
    fs::write(home.path("logins.json"), TWO).unwrap();
    let f = Runtime::open(home.home(), clock()).unwrap().pin();
    let cold = Subscriptions::new(library(home.home()));
    let view = cold.read(&f.generation, NOW).unwrap();
    assert!(view.accounts["pool"].is_empty());
    assert!(view.unavailable_accounts.contains("pool"));
    assert_eq!(
        planning::route(&f.generation, &view, "")
            .err()
            .unwrap()
            .status,
        503
    );
}

#[test]
fn last_good_accounts_follow_new_settings_and_survive_an_older_backup() {
    let home = TestSandbox::new();
    let providers = setup(home.home());
    let path = home.path("logins.json");
    fs::write(&path, TWO).unwrap();
    fs::write(home.path("logins.json.bak"), "[]").unwrap();
    let runtime = Runtime::open(home.home(), clock()).unwrap();
    let initial = runtime.pin();
    fs::write(&path, BAD).unwrap();
    assert!(runtime.poll().unwrap());
    stable(&runtime);
    let settings = GatewayFile::open(home.home()).unwrap();
    let old = settings.snapshot();
    let mut next = old.settings.clone();
    next.member_model = true;
    settings.replace(&old.revision(), next).unwrap();
    assert!(runtime.poll().unwrap());
    assert!(runtime.pin().generation.settings.member_model);
    let mut second = provider();
    second.id = "another".into();
    providers.insert(second).unwrap();
    let current = providers.snapshot();
    providers
        .update("pool", &current.get("pool").unwrap().revision(), |p| {
            p.accounts.insert(
                "accountWeights".into(),
                to_raw_value(&json!({"north":9})).unwrap(),
            );
            Ok(())
        })
        .unwrap();
    assert!(runtime.poll().unwrap());
    let f = runtime.pin();
    assert!(f.generation.providers.get("another").is_some());
    let view = read(&f);
    assert_eq!(view.accounts["pool"][0].weight, 9);
    assert_eq!(
        planning::route(&f.generation, &view, "pool@b")
            .unwrap()
            .order[0]
            .row
            .key,
        "pool@b"
    );
    assert_eq!(read(&initial).accounts["pool"][0].weight, 1);
    for frame in [&initial, &f] {
        let store = frame.accounts.as_ref().unwrap();
        assert!(store.edit(set("a", Setting::Off), NOW).is_err());
        assert!(store.edit(set("a", Setting::Weight(2)), NOW).is_err());
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), BAD);
    assert_eq!(
        fs::read_to_string(home.path("logins.json.bak")).unwrap(),
        "[]"
    );
    stable(&runtime);
    fs::write(&path, TWO.replace("North", "Recovered")).unwrap();
    assert!(runtime.poll().unwrap());
    assert_eq!(read(&runtime.pin()).accounts["pool"][0].user, "Recovered");
    stable(&runtime);
}

#[test]
fn corrupt_public_settings_do_not_expose_accounts_or_prevent_startup() {
    let home = TestSandbox::new();
    setup(home.home());
    fs::write(home.path("logins.json"), TWO).unwrap();
    fs::write(home.path("settings.json"), BAD).unwrap();
    Inputs::read(home.home(), NOW).unwrap();
    let runtime = Runtime::open(home.home(), clock()).unwrap();
    unavailable(&runtime.pin());
    stable(&runtime);
    fs::write(home.path("settings.json"), "{}").unwrap();
    assert!(runtime.poll().unwrap());
    assert_eq!(read(&runtime.pin()).accounts["pool"].len(), 2);
}

#[test]
fn discovery_tracks_the_same_recovered_settings_on_open_poll_and_write() {
    let home = TestSandbox::new();
    setup(home.home());
    let public = home.path("settings.json");
    let backup = home.path("settings.json.bak");
    let path = home.path("logins.json");
    fs::write(&path, TWO).unwrap();
    fs::write(&public, BAD).unwrap();
    fs::write(&backup, r#"{"port":5301,"noAccountDiscovery":false}"#).unwrap();
    let runtime = Runtime::open(home.home(), clock()).unwrap();
    let frame = runtime.pin();
    let store = frame.accounts.as_ref().unwrap();
    assert_eq!(read(&frame).accounts["pool"].len(), 2);
    store.edit(set("a", Setting::Off), NOW).unwrap();
    assert!(runtime.poll().unwrap());
    assert!(read(&runtime.pin()).accounts["pool"][0].disabled);
    let before = fs::read(&path).unwrap();
    // A syntactically valid primary rejected by the policy importer must not
    // override the switch from the generation used by the rest of the import.
    let invalid = r#"{"allowIPs":42,"noAccountDiscovery":false}"#;
    fs::write(&public, invalid).unwrap();
    fs::write(&backup, r#"{"NOACCOUNTDISCOVERY":true}"#).unwrap();
    assert_eq!(
        store.edit(set("a", Setting::On), NOW),
        Err(Error::DiscoveryOff)
    );
    assert!(runtime.poll().unwrap());
    let f = runtime.pin();
    assert_eq!(
        f.accounts
            .as_ref()
            .unwrap()
            .snapshot(&f.generation.providers, NOW)
            .unwrap()
            .discovery,
        Discovery::Disabled
    );
    assert!(read(&f).accounts.is_empty());
    stable(&runtime);
    fs::write(&backup, BAD).unwrap();
    assert!(runtime.poll().unwrap());
    unavailable(&runtime.pin());
    assert_eq!(
        store.edit(set("a", Setting::On), NOW),
        Err(Error::InvalidData)
    );
    assert!(store.saved("pool").unwrap().get(&key("a")).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(fs::read_to_string(&public).unwrap(), invalid);
    stable(&runtime);
    fs::write(&backup, "{}").unwrap();
    assert!(runtime.poll().unwrap());
    assert_eq!(read(&runtime.pin()).accounts["pool"].len(), 2);
    fs::write(&public, r#"{"noAccountDiscovery":"unknown"}"#).unwrap();
    assert!(runtime.poll().unwrap());
    unavailable(&runtime.pin());
    assert_eq!(
        store.edit(set("a", Setting::On), NOW),
        Err(Error::InvalidData)
    );
    fs::write(&public, r#"{"noAccountDiscovery":true}"#).unwrap();
    assert!(runtime.poll().unwrap());
    assert!(read(&runtime.pin()).accounts.is_empty());
}

#[test]
fn invalid_identity_or_preferences_only_affect_their_provider() {
    let home = TestSandbox::new();
    let file = setup(home.home());
    let mut p = provider();
    p.id = "other".into();
    file.insert(p).unwrap();
    let path = home.path("logins.json");
    let good = json!({"agent":"other","user":"Other","on":true,"id":"a"});
    for (id, user) in [("bad/id", "Test"), ("A", "Duplicate"), ("z", " ")] {
        let data = json!([good,{"agent":"pool","user":"North","id":"a"},{"agent":"pool","user":user,"id":id}]);
        fs::write(&path, data.to_string()).unwrap();
        let runtime = Runtime::open(home.home(), clock()).unwrap();
        unavailable(&runtime.pin());
        assert_eq!(read(&runtime.pin()).accounts["other"][0].user, "Other");
        let store = runtime.pin().accounts.clone().unwrap();
        let row = to_raw_value(&json!({"agent":"other","user":"extra"})).unwrap();
        assert_eq!(
            store.saved("other").unwrap().save(
                &[Replacement {
                    previous: None,
                    record: &row,
                    state: None
                }],
                NOW
            ),
            Err(Error::InvalidData)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), data.to_string());
        stable(&runtime);
    }
    fs::write(
        path,
        json!([good,{"agent":"pool","user":"West","id":"b"}]).to_string(),
    )
    .unwrap();
    file.update(
        "pool",
        &file.snapshot().get("pool").unwrap().revision(),
        |p| {
            p.accounts
                .insert("accountWeights".into(), to_raw_value("bad").unwrap());
            Ok(())
        },
    )
    .unwrap();
    let runtime = Runtime::open(home.home(), clock()).unwrap();
    unavailable(&runtime.pin());
    assert_eq!(read(&runtime.pin()).accounts["other"][0].user, "Other");
}

pub(super) fn transitions() {
    let root = Path::new(".");
    let providers = setup(root);
    fs::write("logins.json", TWO).unwrap();
    let runtime = Runtime::open(root, clock()).unwrap();
    fs::write("logins.json", BAD).unwrap();
    assert!(runtime.poll().unwrap());
    stable(&runtime);
    let mut second = provider();
    second.id = "added".into();
    providers.insert(second).unwrap();
    assert!(runtime.poll().unwrap());
    assert_eq!(read(&runtime.pin()).accounts["pool"].len(), 2);
    fs::write("logins.json", TWO).unwrap();
    assert!(runtime.poll().unwrap());
    stable(&runtime);
}

#[tokio::test]
async fn reports_only_transitions_and_never_logs_account_data() {
    let home = TestSandbox::new();
    let result = home
        .helper("log-transitions")
        .output(Duration::from_secs(25))
        .await
        .unwrap();
    let log = String::from_utf8_lossy(&result.stderr);
    assert!(result.status.success(), "{log}");
    assert_eq!(log.matches("gateway: subscription").count(), 2, "{log}");
    assert!(log.contains("using previous") && log.contains("restored"));
    for private in ["secret-broken", "North", "private-a", "South"] {
        assert!(!log.contains(private));
    }
}
