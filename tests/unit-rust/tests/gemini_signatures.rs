use moepie_core::fs_store::Signatures;
use moepie_protocol::signature::{key, signed_id, unsigned_id};
use std::{
    fs::{self, File},
    time::{Duration, SystemTime},
};

#[test]
fn length_marks_and_legacy_ids() {
    for (signature, expected) in [
        ("c2ln", "c__ts4__c2ln"),
        ("not base64!", "c__tsr15__bm90IGJhc2U2NCE"),
        ("+/8=", "c__ts3__-_8"),
    ] {
        let id = signed_id("c", signature, false);
        assert_eq!(id, expected);
        let old = id
            .replace("4__", "__")
            .replace("15__", "__")
            .replace("3__", "__");
        for value in [&id, &old] {
            assert_eq!(
                unsigned_id(value, |_| None),
                Some(("c", signature.to_owned()))
            );
        }
        for i in 0..id.len() {
            assert!(unsigned_id(&id[..i], |_| None).is_none());
        }
    }
    assert_eq!(signed_id("call", "", false), "call");
    for bad in [
        "toolu_01__ts__",
        "a__ts04__YWJj",
        "a__tsk__YWJj",
        "a__ts9__Y__ts4__YWJj",
        "a__ts3__+//",
    ] {
        assert!(unsigned_id(bad, |_| None).is_none());
    }
    assert_eq!(
        unsigned_id("a__tsx_b__ts4__YWJj", |_| None),
        Some(("a__tsx_b", "YWJj".into()))
    );
}

#[test]
fn files_are_verified_refreshed_and_pruned() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("gemini-signatures");
    let store = Signatures::new(tmp.path());
    let sig = "abcd".repeat(1600);
    assert_eq!(key("nice"), "4YYCLQkxr-n-BpCF");
    let k = key(&sig);
    assert!(store.keep(&k, &sig));
    let id = signed_id("function-call-7", &sig, true);
    assert_eq!(id, format!("function-call-7__tsk16__{k}"));
    assert!(id.len() <= 64);
    for i in 0..id.len() {
        assert!(unsigned_id(&id[..i], |_| Some(sig.clone())).is_none());
    }
    assert_eq!(fs::read_to_string(dir.join(&k)).unwrap(), sig);
    assert!(!store.keep("../invalid_path_", "x"));
    let read = || unsigned_id(&id, |key| store.load(key));
    fs::write(dir.join(&k), "altered").unwrap();
    assert!(read().is_none());
    fs::remove_file(dir.join(&k)).unwrap();
    assert!(read().is_none());
    assert!(store.keep(&k, &sig));
    let stale = key("old");
    assert!(store.keep(&stale, "old"));
    for path in [&k, &stale] {
        File::options()
            .write(true)
            .open(dir.join(path))
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(91 * 86400))
            .unwrap();
    }
    assert_eq!(read(), Some(("function-call-7", sig.clone())));
    assert!(Signatures::new(tmp.path()).keep(&key("new"), "new"));
    assert!(!dir.join(stale).exists());
    assert!(read().is_some());
    let blocked = Signatures::new(&dir.join(&k));
    let fallback = signed_id("a", &sig, blocked.keep(&k, &sig));
    assert_eq!(unsigned_id(&fallback, |_| None), Some(("a", sig)));
}
