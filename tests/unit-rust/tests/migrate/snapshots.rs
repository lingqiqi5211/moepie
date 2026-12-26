use super::*;
use std::collections::BTreeSet;

const PREFIX: &str = "moepie-0.1.x-";
fn copies(root: &Path) -> BTreeSet<PathBuf> {
    fs::read_dir(root.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(PREFIX))
        .collect()
}
fn index(root: &Path) -> PathBuf {
    root.with_file_name("moepie.moepie-failures.json")
}
fn failed(env: &Environment) -> PathBuf {
    failed_with(env, &Control::default())
}
fn failed_with(env: &Environment, c: &Control) -> PathBuf {
    let root = env.locate().unwrap().unwrap();
    let before = copies(&root);
    let mut job = c.job(env);
    job.steps = &[&Reject];
    assert_eq!(job.import_legacy(false), Err(Error::Verify));
    finished(c, &root);
    let new: Vec<_> = copies(&root).difference(&before).cloned().collect();
    assert_eq!(new.len(), 1);
    new.into_iter().next().unwrap()
}
struct Reject;
impl Step for Reject {
    fn check(&self, _: &Path) -> Result<u64> {
        Ok(0)
    }
    fn install(&self, _: &Path, _: &Path) -> Result<()> {
        Err(Error::Verify)
    }
    fn verify(&self, _: &Path) -> Result<()> {
        unreachable!()
    }
}
#[test]
fn unpublished_snapshot_stays_unregistered_after_two_interruptions() {
    for previous in [false, true] {
        let (tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        if previous {
            failed(&env);
        }
        let prior = fs::read(index(&root)).ok();
        assert_eq!(prior.is_some(), previous);
        let before = copies(&root);
        assert!(run(
            tmp.path(),
            "import",
            import_boundary("rename.before", previous)
        ));
        let work = sibling(&root, "moepie-work-");
        assert!(work.join("snapshot/manifest.json").exists());
        let journal = root.with_file_name("moepie.moepie-upgrade.json");
        assert!(json(journal.clone())["snapshot"].is_object());
        // The only recovery operation before restoring startup is work cleanup.
        assert!(run(tmp.path(), "recover", 2));
        assert!(!work.exists() && journal.exists());
        let c = Control::default();
        assert_eq!(c.job(&env).recover(), Ok(true));
        assert_eq!(copies(&root), before);
        assert_eq!(fs::read(index(&root)).ok(), prior);
        assert!(!c.events.borrow().contains(&"snapshot.cleanup.warning"));
        finished(&c, &root);
    }
}

#[test]
fn missing_failure_leaves_the_index_without_a_warning() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    fs::remove_dir_all(failed(&env)).unwrap();
    let c = Control::default();
    let latest = failed_with(&env, &c);
    let doc = json(index(&root));
    assert_eq!(
        doc["entries"],
        serde_json::json!([json(latest.join("failed.json"))])
    );
    assert_eq!(doc["retiring"], serde_json::json!([]));
    assert_eq!(doc["report"], "Latest failed snapshot retained.");
    assert!(!c.events.borrow().contains(&"snapshot.cleanup.warning"));
}

#[test]
fn missing_original_does_not_authorize_a_pruning_directory() {
    for redirect in [false, true] {
        let (tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        let old = failed(&env);
        let proof = json(old.join("failed.json"));
        let id = proof["id"].as_str().unwrap();
        let retired = old.with_file_name(format!("moepie-pruning-{id}"));
        let saved = if redirect {
            let outside = tmp.path().join("outside");
            fs::rename(&old, &outside).unwrap();
            link(&outside, &retired);
            outside
        } else {
            fs::rename(&old, &retired).unwrap();
            retired.clone()
        };
        let original = image(&saved);
        let c = Control::default();
        failed_with(&env, &c);
        assert_eq!(image(&saved), original);
        assert_eq!(fs::read_link(retired).is_ok(), redirect);
        assert_eq!(json(index(&root))["entries"][0], proof);
        assert_eq!(json(index(&root))["retiring"], serde_json::json!([]));
        assert!(c.events.borrow().contains(&"snapshot.cleanup.warning"));
        incomplete(&root);
    }
}

#[cfg(unix)]
#[test]
fn unreadable_snapshot_keeps_its_proof() {
    use std::os::unix::fs::PermissionsExt;
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let old = failed(&env);
    let proof = json(old.join("failed.json"));
    let original = image(&old);
    let mode = fs::metadata(&old).unwrap().permissions();
    fs::set_permissions(&old, fs::Permissions::from_mode(0o0)).unwrap();
    let denied = fs::read_dir(&old).is_err();
    let c = Control::default();
    failed_with(&env, &c);
    if denied {
        fs::set_permissions(&old, mode).unwrap();
        assert_eq!(image(&old), original);
        assert_eq!(json(index(&root))["entries"][0], proof);
        assert!(c.events.borrow().contains(&"snapshot.cleanup.warning"));
    } else {
        // A privileged test runner can still verify and delete this copy.
        assert!(!old.exists());
        assert_eq!(json(index(&root))["entries"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn failure_root_case_follows_platform_rules() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let old = failed(&env);
    let mut doc = json(index(&root));
    doc["root"] = root.to_str().unwrap().to_ascii_uppercase().into();
    fs::write(index(&root), doc.to_string()).unwrap();
    let c = Control::default();
    let latest = failed_with(&env, &c);
    assert_eq!(
        c.events.borrow().contains(&"snapshot.cleanup.warning"),
        !cfg!(windows)
    );
    if cfg!(windows) {
        assert!(!old.exists());
        assert_eq!(
            json(index(&root))["entries"],
            serde_json::json!([json(latest.join("failed.json"))])
        );
    } else {
        assert!(old.exists());
        assert_eq!(json(index(&root)), doc);
    }
}

#[test]
fn snapshots_keep_only_the_latest_failure_and_all_successes() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let original = image(&root);
    let old = failed(&env);
    assert_eq!(image(&old.join("data")), original);
    let before = image(&root);
    assert!(root.join(".moepie-runtime/gate").is_file());
    assert_eq!(after_recovery(&root, &original), original);
    let old_image = image(&old);
    let c = Control::default();
    let job = c.job(&env);
    job.import_legacy(false).unwrap();
    let good = copies(&root).into_iter().find(|p| p != &old).unwrap();
    let permanent = image(&good);
    job.rollback().unwrap();
    assert_eq!(image(&old), old_image);
    let second = failed(&env);
    assert!(!old.exists());
    let latest = failed(&env);
    assert!(!second.exists());
    assert_eq!(copies(&root), [good.clone(), latest.clone()].into());
    assert_eq!(image(&latest.join("data")), before);
    assert_eq!(image(&good), permanent);
    assert_eq!(image(&root), before);
    assert_eq!(json(index(&root))["entries"].as_array().unwrap().len(), 1);
}

#[test]
fn snapshots_require_independent_matching_proofs() {
    for name in [
        "rename",
        "manifest.json",
        "startup.json",
        "failed.json",
        "missing",
        "mismatched",
        "syntax",
        "unapproved",
        "data/providers.json",
        "data/cache/extra",
        "unknown",
        "index",
        "owner",
    ] {
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        let mut old = failed(&env);
        match name {
            "rename" => {
                let other = old.with_file_name(format!("{PREFIX}20260101-123456-0123456789abcdef"));
                fs::rename(&old, &other).unwrap();
                old = other;
            }
            "manifest.json" => {
                let path = old.join(name);
                let mut contents = fs::read(&path).unwrap();
                contents.push(b'\n');
                fs::write(&path, contents).unwrap();
                assert!(json(path).is_object());
            }
            "mismatched" => {
                let mut proof = json(old.join("failed.json"));
                proof["id"] = "20260101-123456-0123456789abcdef".into();
                fs::write(old.join("failed.json"), proof.to_string()).unwrap();
            }
            "syntax" => {
                let mut proof = json(old.join("failed.json"));
                let mut doc = json(index(&root));
                let id = "a0260101-123456-0123456789abcdef";
                proof["id"] = id.into();
                doc["entries"][0] = proof.clone();
                fs::write(old.join("failed.json"), proof.to_string()).unwrap();
                fs::write(index(&root), doc.to_string()).unwrap();
                let other = old.with_file_name(format!("{PREFIX}{id}"));
                fs::rename(&old, &other).unwrap();
                old = other;
            }
            "unapproved" => {
                let id = json(old.join("failed.json"))["id"]
                    .as_str()
                    .unwrap()
                    .to_string();
                let other = old.with_file_name(format!("moepie-pruning-{id}"));
                fs::rename(&old, &other).unwrap();
                old = other;
            }
            "missing" => fs::remove_file(old.join("failed.json")).unwrap(),
            "index" => fs::remove_file(index(&root)).unwrap(),
            "owner" => {
                let mut doc = json(index(&root));
                doc["root"] = "elsewhere".into();
                fs::write(index(&root), doc.to_string()).unwrap();
            }
            "data/cache/extra" => {
                fs::create_dir_all(old.join("data/cache")).unwrap();
                fs::write(old.join(name), "not copied").unwrap();
            }
            _ => fs::write(old.join(name), "altered").unwrap(),
        }
        let kept = image(&old);
        let before = image(&root);
        let latest = failed(&env);
        assert_eq!(image(&old), kept, "{name}");
        assert_eq!(image(&root), before);
        assert_eq!(image(&latest.join("data")), before);
        if name == "owner" {
            assert_eq!(json(index(&root))["root"], "elsewhere");
            assert!(!latest.join("failed.json").exists());
        }
    }
}

#[test]
fn snapshots_never_follow_links_or_junctions() {
    for name in [
        "",
        "data",
        "data/library",
        "manifest.json",
        "failed.json",
        "index",
    ] {
        let (tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        fs::create_dir_all(root.join("library")).unwrap();
        fs::write(root.join("library/keep"), "mine").unwrap();
        let old = failed(&env);
        let path = match name {
            "" => old.clone(),
            "index" => index(&root),
            _ => old.join(name),
        };
        let outside = tmp.path().join("outside");
        if path.is_dir() {
            fs::rename(&path, &outside).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
            fs::create_dir(&outside).unwrap();
            fs::write(outside.join("keep"), "mine").unwrap();
        }
        link(&outside, &path);
        let before = image(&outside);
        let original = image(&root);
        failed(&env);
        assert_eq!(image(&outside), before, "{name}");
        assert_eq!(image(&root), original);
        assert!(fs::read_link(path).is_ok());
    }
}

pub(super) fn boundary(event: &str) -> usize {
    import_boundary(event, false)
}

fn import_boundary(event: &str, previous: bool) -> usize {
    let (_tmp, env) = sandbox("standard");
    if previous {
        failed(&env);
    }
    let c = Control::default();
    c.job(&env).import_legacy(false).unwrap();
    1 + c.events.borrow().iter().position(|e| *e == event).unwrap()
}

#[test]
fn snapshots_wait_for_a_complete_replacement_and_recovery() {
    for event in ["copy.partial", "rename.after", "commit.before"] {
        let (tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        let old = failed(&env);
        let before = image(&old);
        let original = image(&root);
        assert!(run(tmp.path(), "import", import_boundary(event, true)));
        let c = Control::default();
        let job = c.job(&env);
        assert_eq!(job.import_legacy(true), Err(Error::Recovery));
        assert_eq!(image(&old), before);
        assert!(job.recover().unwrap());
        assert_eq!(copies(&root).len(), 1);
        assert_eq!(old.exists(), event == "copy.partial");
        assert_eq!(image(&root), original);
    }
}

#[test]
fn snapshots_recheck_new_data_before_pruning() {
    let (tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let old = failed(&env);
    let before = image(&old);
    assert_eq!(
        json(index(&root))["entries"][0],
        json(old.join("failed.json"))
    );
    assert!(run(
        tmp.path(),
        "import",
        import_boundary("commit.before", true)
    ));
    let latest = copies(&root).into_iter().find(|p| p != &old).unwrap();
    fs::write(latest.join("data/providers.json"), "damaged").unwrap();
    let c = Control::default();
    assert!(c.job(&env).recover().unwrap());
    assert_eq!(image(&old), before);
    assert_eq!(
        fs::read(latest.join("data/providers.json")).unwrap(),
        b"damaged"
    );
    assert!(!latest.join("failed.json").exists());
    assert_eq!(
        json(index(&root))["entries"],
        serde_json::json!([json(old.join("failed.json"))])
    );
    assert!(c.events.borrow().contains(&"snapshot.cleanup.warning"));
    incomplete(&root);
}

fn incomplete(root: &Path) {
    assert_eq!(
        json(index(root))["report"],
        "Failed snapshot cleanup incomplete. Check private backups."
    );
}

fn prepare(at: usize) -> (tempfile::TempDir, Environment, PathBuf, PathBuf) {
    let (tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let old = failed(&env);
    assert!(run(tmp.path(), "import", at));
    let new = copies(&root).into_iter().find(|p| p != &old).unwrap();
    (tmp, env, root, new)
}
fn cleanup_events(at: usize) -> Vec<&'static str> {
    let (_tmp, env, _, _) = prepare(at);
    let c = Control::default();
    assert!(c.job(&env).recover().unwrap());
    c.events.into_inner()
}

#[test]
fn snapshots_resume_through_each_cleanup_boundary() {
    let at = import_boundary("commit.before", true);
    let events = cleanup_events(at);
    let first = events.iter().position(|e| *e == "startup.restore").unwrap() + 1;
    assert!(events[first..].contains(&"snapshot.metadata"));
    each(events.len() - first, |n| {
        let (tmp, env, root, new) = prepare(at);
        let original = image(&new.join("data"));
        assert!(run(tmp.path(), "recover", first + n));
        let c = Control::default();
        let job = c.job(&env);
        job.recover().unwrap();
        assert!(!job.recover().unwrap());
        assert_eq!(copies(&root), [new.clone()].into(), "{n}");
        assert_eq!(image(&root), original);
        assert_eq!(image(&new.join("data")), original);
        let failures = json(index(&root));
        assert_eq!(
            failures["entries"],
            serde_json::json!([json(new.join("failed.json"))])
        );
        assert_eq!(failures["retiring"], serde_json::json!([]));
        assert_eq!(failures["report"], "Latest failed snapshot retained.");
        assert!(
            !fs::read_dir(root.parent().unwrap()).unwrap().any(|e| e
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("pruning"))
        );
    });
}

#[test]
fn snapshots_only_resume_matching_survivors() {
    let at = import_boundary("commit.before", true);
    let events = cleanup_events(at);
    let stop = 1 + events.iter().rposition(|e| *e == "cleanup.before").unwrap();
    for change in ["partial", "contents", "foreign", "mode"] {
        let (tmp, env, root, new) = prepare(at);
        assert!(run(tmp.path(), "recover", stop));
        let retired = sibling(&root, "moepie-pruning-");
        fs::remove_file(retired.join("data/usage.jsonl")).unwrap();
        match change {
            "contents" => fs::write(retired.join("data/providers.json"), "unexpected").unwrap(),
            "foreign" => fs::write(retired.join("data/new"), "unexpected").unwrap(),
            "mode" => {
                let data = retired.join("data");
                let mut mode = fs::metadata(&data).unwrap().permissions();
                #[cfg(unix)]
                std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o555);
                #[cfg(windows)]
                mode.set_readonly(true);
                fs::set_permissions(data, mode).unwrap();
            }
            _ => {}
        }
        let corrupt = change != "partial";
        let kept = image(&retired);
        let c = Control::default();
        assert!(c.job(&env).recover().unwrap());
        assert_eq!(retired.exists(), corrupt);
        if corrupt {
            assert_eq!(image(&retired), kept);
            incomplete(&root);
            #[cfg(unix)]
            release(&retired);
        }
        assert_eq!(image(&root), image(&new.join("data")));
    }
}

#[test]
fn snapshots_report_cleanup_errors_without_changing_the_upgrade_error() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let old = failed(&env);
    let before = image(&old);
    let original = image(&root);
    let c = Control::default();
    let mut job = c.job(&env);
    job.steps = &[&Reject];
    let id = json(old.join("failed.json"))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let blocked = old.with_file_name(format!("moepie-pruning-{id}"));
    let obstruction = blocked.clone();
    *c.hook.borrow_mut() = Some((
        "snapshot.retire",
        Box::new(move || fs::write(obstruction, "foreign").unwrap()),
    ));
    assert_eq!(job.import_legacy(false), Err(Error::Verify));
    assert_eq!(fs::read(&blocked).unwrap(), b"foreign");
    assert_eq!(image(&old), before);
    assert!(c.events.borrow().contains(&"snapshot.cleanup.warning"));
    incomplete(&root);
    assert_eq!(json(index(&root))["entries"].as_array().unwrap().len(), 2);
    assert_eq!(json(index(&root))["retiring"], serde_json::json!([id]));
    fs::remove_file(blocked).unwrap();
    let latest = failed(&env);
    assert_eq!(copies(&root), [latest].into());
    assert_eq!(json(index(&root))["retiring"], serde_json::json!([]));
    assert_eq!(image(&root), original);
}
