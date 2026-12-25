use moepie_core::routes::groups::*;
use std::fs;
#[test]
fn group_store() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("groups.json");
    let beside = |s: &str| dir.path().join(format!("groups.json{s}"));
    let a = GroupFile::create(&path).unwrap();
    let b = GroupFile::open(&path).unwrap();
    let prior = a.snapshot();
    let old = fs::read(&path).unwrap();
    let mut edit = (*prior).clone();
    edit.groups.push(serde_json::from_str(r#"{"id":"abc","members":null,"match":["a/*"],"rules":[{"use":"a/x","more":["a/y"],"images":true}]}"#).unwrap());
    let next = a.replace(&prior.revision(), edit.clone()).unwrap();
    assert!(prior.groups.is_empty());
    assert_eq!(b.snapshot(), prior);
    assert_eq!(fs::read(beside(".bak")).unwrap(), old);
    assert_eq!(
        b.replace(&prior.revision(), edit.clone()).unwrap_err(),
        Error::Conflict
    );
    assert_eq!(b.reload().unwrap(), next);
    assert_eq!(next.groups[0].rules[0].more, ["a/y"]);
    assert_eq!(
        a.replace(&next.revision(), edit).unwrap().revision(),
        next.revision()
    );
    let back = b.replace(&next.revision(), Config::default()).unwrap();
    assert_ne!(back.revision(), prior.revision());
    assert_eq!(
        a.replace(&prior.revision(), Config::default()).unwrap_err(),
        Error::Conflict
    );
    for (n, bad) in [
        "{bad",
        r#"{"version":1,"groups":[{}]}"#,
        r#"{"version":1,"unknown":true}"#,
        r#"{"version":1,"groups":[{"id":"g","disabeld":true}]}"#,
        r#"{"version":1,"groups":[{"id":"g","rules":[{"toknes":4}]}]}"#,
        r#"{"version":1,"groups":[{"id":"g","rules":[{"time":{"znoe":"UTC"}}]}]}"#,
    ]
    .iter()
    .enumerate()
    {
        fs::write(&path, bad).unwrap();
        assert!(a.reload().is_err());
        assert!(a.replace(&next.revision(), Config::default()).is_err());
        assert_eq!(a.snapshot(), next);
        assert_eq!(fs::read_to_string(&path).unwrap(), *bad);
        assert_eq!(
            fs::read_to_string(beside(&format!(".bad-{}", n + 1))).unwrap(),
            *bad
        )
    }
    fs::write(&path, r#"{"version":2,"groups":false}"#).unwrap();
    assert_eq!(a.reload().unwrap_err(), Error::NewerVersion);
    assert!(!beside(".bad-7").exists());
    fs::write(
        &path,
        "\u{feff}{\"version\":1,\"groups\":null,\"autoGroupSkip\":null}",
    )
    .unwrap();
    assert!(a.reload().unwrap().groups.is_empty());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [path, beside(".bak"), beside(".bad-1")] {
            assert_eq!(
                fs::metadata(file).unwrap().permissions().mode() & 0o777,
                0o600
            )
        }
    }
}
#[test]
fn group_store_race() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("groups.json");
    let f = GroupFile::create(&path).unwrap();
    let rev = f.snapshot().revision();
    let gate = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let run = |id: &str| {
            let file = GroupFile::open(&path).unwrap();
            gate.wait();
            file.replace(
                &rev,
                Config {
                    group_order: vec![id.into()],
                    ..Default::default()
                },
            )
        };
        let first = scope.spawn(move || run("one"));
        let other = run("two");
        let results = [first.join().unwrap(), other];
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        assert!(results.contains(&Err(Error::Conflict)));
    });
    assert_eq!(f.reload().unwrap().group_order.len(), 1);
}
