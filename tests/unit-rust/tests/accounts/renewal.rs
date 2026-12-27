use super::*;
use moepie_core::accounts::SavedLogins;

const BAD: &str = "broken-private";
const ARCHIVE: &str = "logins.json.bad-19700101-000000";

fn gateway(home: &TestSandbox) -> Arc<Library> {
    Arc::new(Library::for_gateway(home.home(), clock(), &providers(), NOW, None).unwrap())
}

fn recovered() -> (TestSandbox, Arc<Library>) {
    let home = TestSandbox::new();
    fs::write(home.path("logins.json"), BAD).unwrap();
    fs::write(home.path("logins.json.bak"), TWO).unwrap();
    let store = gateway(&home);
    (home, store)
}

fn rotate(saved: &dyn SavedLogins, old: &SavedLogin) -> Result<(), Error> {
    let auth = to_raw_value(&json!({"token":"rotated"})).unwrap();
    saved.renew(old, &auth, Some("Team"), later())
}

fn round_trip(late: bool) {
    let home = TestSandbox::new();
    let path = home.path("logins.json");
    let backup = home.path("logins.json.bak");
    let good = TWO.replace(
        "North\"",
        "North\",\"lapsed\":\"expired\",\"opaque\":[1e100, 2]",
    );
    fs::write(&path, BAD).unwrap();
    let store = if late {
        let store = gateway(&home);
        fs::write(&backup, &good).unwrap();
        assert!(store.disk_changed().unwrap());
        assert!(store.saved("pool").unwrap().get(&key("a")).is_err());
        store.reload(NOW).unwrap();
        store
    } else {
        fs::write(&backup, &good).unwrap();
        gateway(&home)
    };
    let saved = store.saved("pool").unwrap();
    let original = saved.get(&key("a")).unwrap();
    assert!(original.record.get().contains("private-a"));
    let other = saved.get(&key("b")).unwrap();
    let mut changes = store.subscribe();
    rotate(saved.as_ref(), &original).unwrap();
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    assert_eq!(fs::read_to_string(home.path(ARCHIVE)).unwrap(), BAD);
    assert_eq!(fs::read_to_string(&backup).unwrap(), good);
    let view = store.snapshot(&providers(), later()).unwrap();
    assert_eq!(view.discovery, Discovery::Enabled);
    assert_eq!(view.accounts["pool"][0].login.plan, "Team");
    assert!(view.accounts["pool"][0].login.lapsed.is_none());
    let fresh = gateway(&home).saved("pool").unwrap();
    let row = fresh.get(&key("a")).unwrap();
    assert!(row.record.get().contains("[1e100, 2]"));
    let fields: Value = serde_json::from_str(row.record.get()).unwrap();
    assert_eq!(fields["auth"]["token"], "rotated");
    assert_eq!(fields["renewed"], later().to_string());
    assert_eq!(fields["user"], "North");
    assert_eq!(fields["on"], true);
    assert!(fresh.get(&key("b")).unwrap().record.get() == other.record.get());
    assert_eq!(rotate(saved.as_ref(), &original), Err(Error::Conflict));
    assert!(!changes.has_changed().unwrap());
}

#[test]
fn discarded_frame_cannot_revive_or_permanently_block_recovery() {
    for reload in [false, true] {
        let (home, store) = recovered();
        let saved = store.saved("pool").unwrap();
        let old = saved.get(&key("a")).unwrap();
        let backup = home.path("logins.json.bak");
        let frame = || {
            Arc::new(
                Library::for_gateway(home.home(), clock(), &providers(), NOW, Some(&store))
                    .unwrap(),
            )
        };
        fs::remove_file(&backup).unwrap();
        let rejected = frame();
        assert_eq!(
            rejected.snapshot(&providers(), NOW).unwrap().discovery,
            Discovery::Unavailable
        );
        drop(rejected);
        fs::write(&backup, TWO).unwrap();
        assert_eq!(saved.get(&key("a")).err(), Some(Error::Conflict));
        assert!(store.disk_changed().unwrap());
        let next = if reload {
            store.reload(NOW).unwrap();
            store.clone()
        } else {
            frame()
        };
        assert!(!next.disk_changed().unwrap());
        let changes = next.subscribe();
        next.reload(NOW).unwrap();
        assert!(!changes.has_changed().unwrap());
        let fresh = next.saved("pool").unwrap();
        let new = fresh.get(&key("a")).unwrap();
        assert_eq!(saved.get(&key("a")).err(), Some(Error::Conflict));
        assert_eq!(rotate(saved.as_ref(), &old), Err(Error::Conflict));
        assert_eq!(rotate(fresh.as_ref(), &old), Err(Error::Conflict));
        assert_eq!(rotate(saved.as_ref(), &new), Err(Error::Conflict));
        rotate(fresh.as_ref(), &new).unwrap();
    }
}

#[test]
fn cold_backup_can_persist_a_rotation() {
    round_trip(false);
}

#[test]
fn late_backup_requires_publication_before_rotation() {
    round_trip(true);
}

#[test]
fn stale_public_rows_never_release_older_credentials() {
    let (home, _) = fixture();
    let store = gateway(&home);
    let saved = store.saved("pool").unwrap();
    let old = saved.get(&key("a")).unwrap();
    let path = home.path("logins.json");
    let backup = home.path("logins.json.bak");
    fs::write(&path, BAD).unwrap();
    fs::write(&backup, TWO).unwrap();
    assert_eq!(saved.get(&key("a")).err(), Some(Error::Conflict));
    assert_eq!(rotate(saved.as_ref(), &old), Err(Error::Conflict));
    fs::write(&backup, TWO.replace("private-a", "older")).unwrap();
    store.reload(NOW).unwrap();
    assert_eq!(
        store.snapshot(&providers(), NOW).unwrap().discovery,
        Discovery::Stale
    );
    for data in [TWO.replace("private-a", "older"), TWO.into()] {
        fs::write(&backup, &data).unwrap();
        assert!(saved.get(&key("a")).is_err());
        assert!(rotate(saved.as_ref(), &old).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), BAD);
        assert!(!store.disk_changed().unwrap());
        store.reload(NOW).unwrap();
        assert_eq!(
            store.snapshot(&providers(), NOW).unwrap().discovery,
            Discovery::Stale
        );
        assert_eq!(fs::read_to_string(&backup).unwrap(), data);
    }
    assert!(!home.path(ARCHIVE).exists());
}

#[test]
fn reload_rechecks_the_backup_even_without_a_new_library() {
    let (home, store) = recovered();
    let saved = store.saved("pool").unwrap();
    let old = saved.get(&key("a")).unwrap();
    let backup = home.path("logins.json.bak");
    fs::write(&backup, TWO.replace("North", "East")).unwrap();
    store.reload(NOW).unwrap();
    assert_eq!(
        store.snapshot(&providers(), NOW).unwrap().accounts["pool"][0]
            .login
            .user,
        "East"
    );
    assert!(saved.get(&key("a")).is_err());
    fs::write(&backup, TWO).unwrap();
    store.reload(NOW).unwrap();
    let current = store.saved("pool").unwrap();
    assert!(saved.get(&key("a")).is_err());
    assert_eq!(rotate(current.as_ref(), &old), Err(Error::Conflict));
    let next = current.get(&key("a")).unwrap();
    rotate(current.as_ref(), &next).unwrap();
}

#[test]
fn replaced_backup_invalidates_checkout_and_rotation_even_when_only_a_sibling_changes() {
    for data in [
        TWO.replace("private-b", "changed"),
        TWO.replace("North", "SomeoneElse"),
    ] {
        let (home, store) = recovered();
        let saved = store.saved("pool").unwrap();
        let old = saved.get(&key("a")).unwrap();
        let backup = home.path("logins.json.bak");
        fs::write(&backup, &data).unwrap();
        assert!(saved.get(&key("a")).is_err());
        assert!(rotate(saved.as_ref(), &old).is_err());
        assert_eq!(fs::read_to_string(home.path("logins.json")).unwrap(), BAD);
        assert_eq!(fs::read_to_string(&backup).unwrap(), data);
        assert!(!home.path(ARCHIVE).exists());
    }
}

#[test]
fn recovery_is_not_a_general_write_permission() {
    let (home, store) = recovered();
    let saved = store.saved("pool").unwrap();
    let mut old = saved.get(&key("a")).unwrap();
    let patch = to_raw_value(&json!({"auth":{"token":"update"}})).unwrap();
    let new = to_raw_value(&json!({"agent":"pool","user":"extra"})).unwrap();
    for (previous, record) in [(Some(&old), &patch), (None, &new)] {
        assert_eq!(
            saved.save(
                &[Replacement {
                    previous,
                    record,
                    state: None
                }],
                NOW
            ),
            Err(Error::InvalidData)
        );
    }
    assert_eq!(saved.remove(&old), Err(Error::InvalidData));
    assert_eq!(
        store.edit(set("a", Setting::Off), NOW),
        Err(Error::InvalidData)
    );
    assert_eq!(
        store.edit(set("a", Setting::Weight(3)), NOW),
        Err(Error::InvalidData)
    );
    old.record = saved.get(&key("b")).unwrap().record;
    assert_eq!(rotate(saved.as_ref(), &old), Err(Error::Conflict));
    assert_eq!(fs::read_to_string(home.path("logins.json")).unwrap(), BAD);
    assert_eq!(
        fs::read_to_string(home.path("logins.json.bak")).unwrap(),
        TWO
    );
    assert!(!home.path(ARCHIVE).exists());
}

#[test]
fn missing_disabled_or_unlocked_never_spends_a_credential() {
    let (home, store) = recovered();
    let saved = store.saved("pool").unwrap();
    let old = saved.get(&key("a")).unwrap();
    let path = home.path("logins.json");
    let backup = home.path("logins.json.bak");
    let lock = home.path("logins.json.lock");
    let reject = |expected| {
        assert_eq!(rotate(saved.as_ref(), &old), Err(expected));
        assert_eq!(saved.get(&key("a")).err(), Some(expected));
        assert!(!home.path(ARCHIVE).exists());
    };
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    reject(Error::Lock);
    fs::remove_dir(&lock).unwrap();
    fs::remove_file(&path).unwrap();
    reject(Error::NotFound);
    assert!(!path.exists());
    fs::write(&path, BAD).unwrap();
    fs::remove_file(&backup).unwrap();
    reject(Error::InvalidData);
    assert!(!backup.exists());
    fs::write(&backup, BAD).unwrap();
    reject(Error::InvalidData);
    fs::write(&backup, TWO).unwrap();
    fs::write(home.path("settings.json"), r#"{"noAccountDiscovery":true}"#).unwrap();
    reject(Error::DiscoveryOff);
    assert_eq!(fs::read_to_string(&path).unwrap(), BAD);
    assert_eq!(fs::read_to_string(&backup).unwrap(), TWO);
}

#[test]
fn checkout_cannot_cross_publications_or_primary_and_backup() {
    let (home, store) = recovered();
    let saved = store.saved("pool").unwrap();
    let old = saved.get(&key("a")).unwrap();
    let path = home.path("logins.json");
    fs::write(&path, TWO).unwrap();
    assert_eq!(saved.get(&key("a")).err(), Some(Error::Conflict));
    assert_eq!(rotate(saved.as_ref(), &old), Err(Error::Conflict));
    store.reload(NOW).unwrap();
    assert_eq!(rotate(saved.as_ref(), &old), Err(Error::Conflict));
    let current = saved.get(&key("a")).unwrap();
    fs::write(&path, TWO.replace("private-b", "another")).unwrap();
    assert_eq!(saved.get(&key("a")).err(), Some(Error::Conflict));
    store.reload(NOW).unwrap();
    assert_eq!(rotate(saved.as_ref(), &current), Err(Error::Conflict));
    let fresh = saved.get(&key("a")).unwrap();
    rotate(saved.as_ref(), &fresh).unwrap();
    assert!(
        saved
            .get(&key("a"))
            .unwrap()
            .record
            .get()
            .contains("rotated")
    );
    assert!(
        saved
            .get(&key("b"))
            .unwrap()
            .record
            .get()
            .contains("another")
    );
    assert!(!home.path(ARCHIVE).exists());
}

#[test]
fn a_newly_confirmed_backup_cannot_accept_an_earlier_checkout() {
    let (home, store) = recovered();
    let saved = store.saved("pool").unwrap();
    let old = saved.get(&key("a")).unwrap();
    let changed = TWO.replace("private-b", "another");
    fs::write(home.path("logins.json.bak"), &changed).unwrap();
    let next = gateway(&home).saved("pool").unwrap();
    assert_eq!(rotate(next.as_ref(), &old), Err(Error::Conflict));
    assert_eq!(fs::read_to_string(home.path("logins.json")).unwrap(), BAD);
    assert!(!home.path(ARCHIVE).exists());
    let fresh = next.get(&key("a")).unwrap();
    next.renew(
        &fresh,
        &to_raw_value(&json!({"token":"next"})).unwrap(),
        None,
        later(),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(home.path("logins.json.bak")).unwrap(),
        changed
    );
    assert!(
        next.get(&key("b"))
            .unwrap()
            .record
            .get()
            .contains("another")
    );
}

#[test]
fn only_published_gateway_rows_can_be_checked_out() {
    let (home, _) = recovered();
    for data in [
        TWO.replace("North\"", "North\",\"hidden\":\"retired\""),
        TWO.replace("South", ""),
    ] {
        fs::write(home.path("logins.json.bak"), data).unwrap();
        let standalone = library(home.home()).saved("pool").unwrap();
        let old = standalone.get(&key("a")).unwrap();
        let saved = gateway(&home).saved("pool").unwrap();
        assert_eq!(saved.get(&key("a")).err(), Some(Error::NotFound));
        assert_eq!(rotate(saved.as_ref(), &old), Err(Error::NotFound));
    }
    assert_eq!(fs::read_to_string(home.path("logins.json")).unwrap(), BAD);
}

#[test]
fn absent_or_empty_plan_preserves_the_stored_plan() {
    let (home, _) = recovered();
    fs::write(
        home.path("logins.json.bak"),
        TWO.replace("North\"", "North\",\"plan\":\"Paid\""),
    )
    .unwrap();
    let saved = gateway(&home).saved("pool").unwrap();
    for plan in [None, Some("")] {
        let old = saved.get(&key("a")).unwrap();
        let auth = to_raw_value(&json!({"token":"new"})).unwrap();
        saved.renew(&old, &auth, plan, later()).unwrap();
        assert_eq!(saved.get(&key("a")).unwrap().login.plan, "Paid");
    }
}

#[cfg(unix)]
#[test]
fn linked_backup_cannot_be_used_for_gateway_renewal() {
    let (home, store) = recovered();
    let saved = store.saved("pool").unwrap();
    let old = saved.get(&key("a")).unwrap();
    let backup = home.path("logins.json.bak");
    fs::rename(&backup, home.path("target")).unwrap();
    std::os::unix::fs::symlink("target", &backup).unwrap();
    assert_eq!(saved.get(&key("a")).err(), Some(Error::Write));
    assert_eq!(rotate(saved.as_ref(), &old), Err(Error::Write));
    assert_eq!(fs::read_to_string(home.path("logins.json")).unwrap(), BAD);
    assert!(!home.path(ARCHIVE).exists());
}
