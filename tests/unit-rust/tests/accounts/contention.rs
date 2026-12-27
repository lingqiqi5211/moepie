use super::*;
use moepie_core::fs_store::FileLock;
use std::sync::mpsc;

struct Observed(mpsc::Sender<()>);
impl Source for Observed {
    fn provider(&self) -> &str {
        "pool"
    }
    fn agent(&self) -> &str {
        "pool"
    }
    fn logins(&self, rows: &[SavedLogin], now: Timestamp) -> Result<Vec<Login>, Error> {
        let logins = StoredSource("pool".into()).logins(rows, now)?;
        self.0.send(()).unwrap();
        Ok(logins)
    }
}

#[test]
fn waiting_for_providers_releases_login_writers_and_rechecks_the_user() {
    let (home, _) = fixture();
    let file = ProviderFile::create(&home.path("v2/providers.json")).unwrap();
    file.insert(provider()).unwrap();
    let (observed, entered) = mpsc::channel();
    let store = Library::new(home.home(), clock(), vec![Arc::new(Observed(observed))]).unwrap();
    let lock = FileLock::take(&home.path("v2/providers.json.lock"), Duration::ZERO).unwrap();
    std::thread::scope(|scope| {
        let edit = scope.spawn(|| store.edit(set("a", Setting::Weight(77)), NOW));
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        let account_lock = FileLock::take(&home.path("logins.json.lock"), Duration::from_secs(2));
        if account_lock.is_err() {
            drop(lock);
            let _ = edit.join();
            panic!("preference edit held the login lock while waiting for providers");
        }
        fs::write(
            home.path("logins.json"),
            TWO.replace("North", "Replacement"),
        )
        .unwrap();
        drop(account_lock);
        let (sent, done) = mpsc::channel();
        let shared = &store;
        scope.spawn(move || {
            sent.send(shared.edit(set("b", Setting::Off), NOW)).unwrap();
        });
        let result = done.recv_timeout(Duration::from_secs(3));
        drop(lock);
        result.unwrap().unwrap();
        assert_eq!(edit.join().unwrap(), Err(Error::Conflict));
    });
    assert!(
        !file
            .reload()
            .unwrap()
            .get("pool")
            .unwrap()
            .accounts
            .contains_key("accountWeights")
    );
}

#[test]
fn discovery_disabled_while_waiting_for_providers_aborts_the_preference() {
    let (home, _) = fixture();
    let file = ProviderFile::create(&home.path("v2/providers.json")).unwrap();
    file.insert(provider()).unwrap();
    let (observed, entered) = mpsc::channel();
    let store = Library::new(home.home(), clock(), vec![Arc::new(Observed(observed))]).unwrap();
    let lock = FileLock::take(&home.path("v2/providers.json.lock"), Duration::ZERO).unwrap();
    std::thread::scope(|scope| {
        let edit = scope.spawn(|| store.edit(set("a", Setting::Weight(77)), NOW));
        entered.recv_timeout(Duration::from_secs(3)).unwrap();
        fs::write(home.path("settings.json"), r#"{"noAccountDiscovery":true}"#).unwrap();
        drop(lock);
        assert_eq!(edit.join().unwrap(), Err(Error::DiscoveryOff));
    });
    assert!(
        !file
            .reload()
            .unwrap()
            .get("pool")
            .unwrap()
            .accounts
            .contains_key("accountWeights")
    );
}

#[test]
fn equal_length_replacement_with_the_same_mtime_is_not_missed() {
    let (home, store) = fixture();
    let path = home.path("logins.json");
    let old = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, TWO.replace("North", "South")).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert!(store.disk_changed().unwrap());
}
