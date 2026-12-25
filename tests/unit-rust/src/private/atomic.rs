use super::*;
use std::sync::atomic::AtomicBool;

#[test]
fn a_name_is_found_while_the_file_is_replaced() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("keys.json");
    let next = home.path().join("next");
    fs::write(&path, "0").unwrap();
    let real = path.canonicalize().unwrap();
    let done = AtomicBool::new(false);
    thread::scope(|s| {
        s.spawn(|| {
            let replaced = (0..1000).try_for_each(|i| {
                fs::write(&next, i.to_string())?;
                patiently(|| fs::rename(&next, &path))
            });
            done.store(true, Ordering::Relaxed);
            replaced.unwrap();
        });
        let mut wrong = Vec::new();
        while !done.load(Ordering::Relaxed) {
            let found = resolve(&path);
            if found.as_ref().ok() != Some(&real) {
                wrong.push(found);
            }
        }
        assert!(wrong.is_empty(), "{} wrong: {:?}", wrong.len(), wrong[0]);
    });
}

#[test]
fn a_missing_file_has_no_name() {
    let home = tempfile::tempdir().unwrap();
    for name in ["keys.json", "folder/keys.json"] {
        let e = resolve(&home.path().join(name)).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::NotFound);
    }
    let dir = home.path().join("folder");
    fs::create_dir(&dir).unwrap();
    assert_eq!(
        resolve(&dir.join("..")).unwrap(),
        home.path().canonicalize().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn links_lead_where_the_system_says() {
    use std::os::unix::fs::symlink;
    let home = tempfile::tempdir().unwrap();
    let at = |name: &str| home.path().join(name);
    fs::create_dir_all(at("real/deep")).unwrap();
    fs::write(at("real/keys.json"), "0").unwrap();
    symlink("real/deep", at("folder")).unwrap();
    // The folder of this link is one itself, so its ".." is real, not home.
    symlink("../keys.json", at("real/deep/second")).unwrap();
    symlink("folder/second", at("first")).unwrap();
    symlink("nowhere", at("dangling")).unwrap();
    symlink("loop", at("loop")).unwrap();
    for name in ["first", "folder/second", "real/keys.json"] {
        let found = resolve(&at(name)).unwrap();
        assert_eq!(found, at("real/keys.json").canonicalize().unwrap());
        assert_eq!(found, at(name).canonicalize().unwrap());
    }
    for name in ["dangling", "loop"] {
        let e = resolve(&at(name)).unwrap_err();
        assert_eq!(e.kind(), at(name).canonicalize().unwrap_err().kind());
    }
}
