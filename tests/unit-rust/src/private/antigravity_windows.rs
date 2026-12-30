//! A private WinCred target, with no lookup or enumeration of desktop logins.
use super::{
    Credential, CredentialStoreApi, Entry, Error, HashMap, KeyringError, Slot, Store, Windows,
};

const FIRST: &[u8] = b"{\"fixture\":true}";
const SECOND: &[u8] = b"{\"fixture\":true}\n";

struct Fixture(Credential);

impl Fixture {
    fn check(&self, expected: &[u8]) {
        assert_eq!(self.0.get_secret().unwrap(), expected);
        assert_eq!(self.0.get_attributes().unwrap()["persistence"], "Local");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // The runtime drains dispatched blocking writes before this guard drops.
        if let Ok(value) = self.0.get_secret()
            && (value == FIRST || value == SECOND)
        {
            let _ = self.0.delete_credential();
        }
    }
}

#[test]
#[ignore = "GitHub-hosted Windows only, with a unique synthetic WinCred target"]
fn github_temporary_wincred() {
    assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(
        std::env::var("RUNNER_ENVIRONMENT").as_deref(),
        Ok("github-hosted")
    );
    let prefix = format!("moepie-ci-{:016x}:", getrandom::u64().unwrap());
    let config = HashMap::from([("prefix", prefix.as_str()), ("divider", ""), ("suffix", "")]);
    let store = Store::new_with_configuration(&config).unwrap();
    let slot = Slot::Unified;
    // Verify the exact native target separately from the adapter's name builder.
    let target = format!("{prefix}antigravity-unified");
    let spec = HashMap::from([("target", target.as_str()), ("persistence", "Local")]);
    let raw = store.build("", "", Some(&spec)).unwrap();
    assert!(matches!(raw.get_secret(), Err(KeyringError::NoEntry)));
    let fixture = Fixture(raw);
    let entry = Windows(store);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    runtime.block_on(async {
        assert!(entry.read(slot).await.unwrap().is_none());
        entry.change(slot, None, Some(FIRST)).await.unwrap();
        fixture.check(FIRST);
        assert_eq!(entry.read(slot).await.unwrap().unwrap().0, FIRST);
        assert_eq!(
            entry.change(slot, Some(SECOND), Some(SECOND)).await,
            Err(Error::Conflict)
        );
        fixture.check(FIRST);
        entry.change(slot, Some(FIRST), Some(SECOND)).await.unwrap();
        fixture.check(SECOND);
        assert_eq!(entry.read(slot).await.unwrap().unwrap().0, SECOND);
        entry.change(slot, Some(SECOND), None).await.unwrap();
        assert!(entry.read(slot).await.unwrap().is_none());
        assert!(matches!(fixture.0.get_secret(), Err(KeyringError::NoEntry)));
    });
}
