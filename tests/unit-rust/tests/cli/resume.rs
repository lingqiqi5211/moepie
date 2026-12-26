use super::*;

#[test]
fn incomplete_first_launch_resumes_without_replacing_existing_bytes() {
    // A stop immediately after each file was published. Leave every preceding
    // file in place, including the opaque, randomly generated key generation.
    let files = [
        "v2/providers.json",
        "v2/groups.json",
        "v2/gateway.json",
        "v2/gateway-keys.json",
        "v2/usage.jsonl",
        "usage.jsonl",
    ];
    for count in 0..=files.len() {
        let (_temp, mut env) = support::sandbox("standard");
        env.config = env.home.join("fresh");
        let root = env.data_root().unwrap();
        let host = Control::default();
        let app = install(&env, &host);
        drop(app.open().unwrap());
        fs::write(root.join(".moepie-runtime/initializing"), b"").unwrap();
        for path in &files[count..] {
            fs::remove_file(root.join(path)).unwrap();
        }
        let before: Vec<_> = files[..count]
            .iter()
            .map(|p| fs::read(root.join(p)).unwrap())
            .collect();
        let open = app
            .open()
            .unwrap_or_else(|e| panic!("after {count} files: {e}"));
        for (i, file) in files.iter().enumerate() {
            let bytes =
                fs::read(root.join(file)).unwrap_or_else(|e| panic!("after {count}: {file} {e}"));
            if i < count {
                assert_eq!(bytes, before[i]);
            }
        }
        assert!(!root.join(".moepie-runtime/initializing").exists());
        fs::write(root.join("usage.jsonl"), b"append").unwrap();
        assert_eq!(fs::read(root.join("v2/usage.jsonl")).unwrap(), b"append");
        drop(open);
        drop(app.open().unwrap());
        assert_eq!(fs::read(root.join("v2/usage.jsonl")).unwrap(), b"append");
    }
}

#[test]
fn an_existing_public_log_is_never_truncated_by_a_retry() {
    let (_temp, mut env) = support::sandbox("standard");
    env.config = env.home.join("fresh");
    let root = env.data_root().unwrap();
    let host = Control::default();
    let app = install(&env, &host);
    drop(app.open().unwrap());
    let marker = root.join(".moepie-runtime/initializing");
    fs::create_dir(&marker).unwrap();
    assert!(app.open().is_err());
    fs::remove_dir(&marker).unwrap();
    fs::write(&marker, b"").unwrap();
    fs::write(root.join("usage.jsonl"), b"kept").unwrap();
    fs::remove_file(root.join("v2/usage.jsonl")).unwrap();
    drop(app.open().unwrap());
    assert_eq!(fs::read(root.join("v2/usage.jsonl")).unwrap(), b"kept");
    assert!(!marker.exists());
}

#[test]
fn interrupted_initialization_retries_after_each_storage_checkpoint() {
    let (_tmp, mut env) = support::sandbox("standard");
    env.config = env.home.join("fresh");
    let host = Control::default();
    drop(install(&env, &host).open().unwrap());
    let events = host.events.borrow();
    assert!(events.contains(&"initializing"));
    for index in 1..=events.len() {
        let (_tmp, mut env) = support::sandbox("standard");
        env.config = env.home.join("fresh");
        let root = env.data_root().unwrap();
        let host = Control::default();
        host.fail_at.set(index);
        let app = install(&env, &host);
        assert!(app.open().is_err(), "{index}");
        host.fail_at.set(0);
        drop(
            app.open()
                .unwrap_or_else(|e| panic!("{index} {}: {e}", events[index - 1])),
        );
        assert!(root.join("v2/gateway.json").is_file());
        assert!(root.join("v2").join(access::FILE_NAME).is_file());
        assert!(root.join("usage.jsonl").is_file());
        assert!(!root.join(".moepie-runtime/initializing").exists());
    }
}
