use moepie_core::fs_store::Signatures;
use moepie_protocol::reply::ReplyMeta;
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
fn atomic_write_failure_inlines_the_signature_in_the_reply() {
    use moepie_protocol::{Protocol, reply::Translation};
    let tmp = tempfile::tempdir().unwrap();
    let sig = "abcd".repeat(1600);
    let key_name = key(&sig);
    let parent = tmp.path().to_path_buf();
    #[cfg(unix)]
    let parent = {
        // The limit counts the real name, and macOS reaches its temporary
        // folder through a link.
        let parent = parent.canonicalize().unwrap();
        // Leave room for the real file, but not write_atomic's longer
        // sibling. This also fails for root, unlike directory permissions.
        let limit = if cfg!(target_os = "macos") {
            1024
        } else {
            4096
        };
        let size = limit - 2 - "/gemini-signatures/".len() - key_name.len();
        let mut path = parent;
        while size - path.as_os_str().len() > 200 {
            path.push("p".repeat(180));
        }
        path.push("p".repeat(size - path.as_os_str().len() - 1));
        path
    };
    let dir = parent.join("gemini-signatures");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(&key_name);
    fs::write(&file, "old").unwrap();
    #[cfg(windows)]
    let lock = {
        use std::os::windows::fs::OpenOptionsExt;
        File::options()
            .read(true)
            .share_mode(0)
            .open(&file)
            .unwrap()
    };
    let store = Signatures::new(&parent);
    let mut codec = Translation::new(
        Protocol::Chat,
        Protocol::Gemini,
        ReplyMeta::new("m", "local", 1),
        false,
    )
    .with_signature_sink(move |s| store.keep(&key(s), s));
    let data = serde_json::json!({"candidates":[{"content":{"parts":[{"functionCall":{"id":"id","name":"f","args":{}},"thoughtSignature":sig}]},"finishReason":"STOP"}]});
    let raw = codec.whole(data.to_string().as_bytes()).unwrap();
    #[cfg(windows)]
    drop(lock);
    let response: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    let id = response["choices"][0]["message"]["tool_calls"][0]["id"]
        .as_str()
        .unwrap();
    assert_eq!(id, signed_id("id", &sig, false));
    assert_eq!(unsigned_id(id, |_| None), Some(("id", sig)));
    assert_eq!(fs::read_to_string(file).unwrap(), "old");
}

#[test]
fn prune_preserves_89_days_but_expires_91_days() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("gemini-signatures");
    fs::create_dir(&dir).unwrap();
    let now = SystemTime::now();
    for days in [89, 91] {
        let path = dir.join(key(&days.to_string()));
        File::create(path)
            .unwrap()
            .set_modified(now - Duration::from_secs(days * 86400))
            .unwrap();
    }
    assert!(Signatures::new(tmp.path()).keep(&key("fresh"), "fresh"));
    assert!(dir.join(key("89")).is_file());
    assert!(!dir.join(key("91")).exists());
}

#[test]
fn invalid_keys_cannot_read_or_replace_existing_files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("gemini-signatures");
    fs::create_dir_all(dir.join("sub")).unwrap();
    let store = Signatures::new(tmp.path());
    for k in [
        "../x",
        "../0123456789abc",
        r"..\0123456789abc",
        "sub/123456789012",
        r"sub\123456789012",
        "123456789012345",
        "12345678901234567",
        "123456789012345.",
    ] {
        let file = dir.join(k);
        fs::write(&file, "unchanged").unwrap();
        assert_eq!(store.load(k), None, "read {k}");
        assert!(!store.keep(k, "changed"), "write {k}");
        assert_eq!(fs::read_to_string(&file).unwrap(), "unchanged");
        fs::remove_file(&file).unwrap();
        assert!(!store.keep(k, "create"));
        assert!(!file.exists());
    }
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
