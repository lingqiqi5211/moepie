use super::*;
use std::sync::atomic::AtomicBool;

#[cfg(windows)]
mod windows_acl;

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
fn failed_sync_leaves_only_the_original_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("settings.json");
    fs::write(&path, b"old").unwrap();
    let replacement = b"replacement";
    let result = replace(&path, replacement, Access::Private, None, |file| {
        assert_eq!(file.metadata().unwrap().len(), replacement.len() as u64);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        Err(io::Error::other("sync failed"))
    });
    assert_eq!(
        result.err().map(|e| e.to_string()).as_deref(),
        Some("sync failed")
    );
    assert_eq!(fs::read(&path).unwrap(), b"old");
    let files: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|item| item.unwrap().path())
        .collect();
    assert_eq!(files, [path]);
}

#[test]
fn probe_always_closes_before_removing() {
    struct Record<'a>(&'a std::cell::RefCell<Vec<&'static str>>, &'static str);
    impl Drop for Record<'_> {
        fn drop(&mut self) {
            self.0.borrow_mut().push(self.1);
        }
    }
    for fail in [false, true] {
        let events = std::cell::RefCell::default();
        let pair = (Record(&events, "close"), Record(&events, "remove"));
        let result = with_probe(pair, |_| {
            if fail {
                Err(io::Error::other("sync"))
            } else {
                Ok(())
            }
        });
        assert_eq!(result.is_err(), fail);
        assert_eq!(events.into_inner(), ["close", "remove"]);
    }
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

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::fs::{symlink_dir, symlink_file};

    fn linked(result: io::Result<()>) -> bool {
        match result {
            Ok(()) => true,
            Err(e) if e.raw_os_error() == Some(1314) || e.kind() == ErrorKind::PermissionDenied => {
                writeln!(io::stderr(), "SKIP Windows symlink test: {e}").unwrap();
                false
            }
            Err(e) => panic!("cannot make test link: {e}"),
        }
    }

    fn check(path: &Path, root: &Path) {
        let outer = root.join("keys");
        let inner = root.join(r"real\keys");
        fs::write(&outer, "outside").unwrap();
        fs::write(&inner, "inside").unwrap();
        // Ask Windows while both files are stable. A junction and a directory
        // symlink can give different answers for the same relative target.
        let expected = path.canonicalize().unwrap();
        let other = if expected == inner.canonicalize().unwrap() {
            outer
        } else {
            inner
        };
        let untouched = fs::read(&other).unwrap();
        assert_eq!(resolve(path).unwrap(), expected, "{path:?}");
        assert_eq!(link_target(path).unwrap().canonicalize().unwrap(), expected);
        write_atomic(path, b"updated", Access::Private).unwrap();
        assert_eq!(fs::read(&expected).unwrap(), b"updated", "{path:?}");
        assert_eq!(fs::read(path).unwrap(), b"updated");
        assert_eq!(fs::read(other).unwrap(), untouched);
        assert!(path.is_symlink());
    }

    #[test]
    fn directory_links_and_verbatim_names_follow_windows() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path();
        let deep = root.join(r"real\deep");
        fs::create_dir_all(&deep).unwrap();
        let made = std::process::Command::new("cmd.exe")
            .current_dir(root)
            .args(["/d", "/c", "mklink", "/j", "junction", r"real\deep"])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let direct = root.join(r"junction\plain");
        write_atomic(&direct, b"plain", Access::Private).unwrap();
        assert_eq!(
            resolve(&direct).unwrap(),
            deep.join("plain").canonicalize().unwrap()
        );
        if !linked(symlink_file(r"..\keys", deep.join("second"))) {
            return;
        }
        symlink_file(r".\second", deep.join("first")).unwrap();
        if !linked(symlink_dir(&deep, root.join("sym"))) {
            return;
        }
        symlink_dir(r"real\deep", root.join("local")).unwrap();
        // `\dir` starts at the root of the volume, not at the link's folder.
        let plain = root.to_str().unwrap();
        let from_root = Path::new(plain.split_once(':').unwrap().1);
        symlink_dir(from_root.join(r"real\deep"), root.join("rooted")).unwrap();
        let dotted = root.join("dotted");
        symlink_file(from_root.join(r"real\deep\..\keys"), &dotted).unwrap();
        check(&dotted, root);
        let verbatim = root.canonicalize().unwrap();
        assert!(verbatim.as_os_str().to_string_lossy().starts_with(r"\\?\"));
        for (name, dir) in [
            ("direct", r"real\deep"),
            ("junction", "junction"),
            ("sym", "sym"),
            ("local", "local"),
            ("rooted", "rooted"),
        ] {
            let second = Path::new(dir).join("second");
            let relative = format!("relative-{name}");
            let absolute = format!("absolute-{name}");
            symlink_file(&second, root.join(&relative)).unwrap();
            symlink_file(root.join(&second), root.join(&absolute)).unwrap();
            for base in [root, &verbatim] {
                check(&base.join(&second), root);
                check(&base.join(dir).join("first"), root);
                check(&base.join(&relative), root);
                check(&base.join(&absolute), root);
            }
        }
    }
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
