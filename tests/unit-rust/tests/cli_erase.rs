//! Only the filesystem adapter is exercised, entirely inside one synthetic home.
use moepie_cli::{
    Paths,
    services::{Actions, System},
};
use moepie_unit_tests::TestSandbox;
use std::{fs, path::Path, time::Duration};

#[path = "migrate/support.rs"]
mod support;

#[test]
fn uninstall_plan_matches_files_removed_before_and_after_upgrade() {
    use moepie_cli::services::{Os, User, uninstall};
    use moepie_core::migrate::{Data, Upgrade, standard_steps};
    for upgrade in [false, true] {
        sandbox(|system, root| {
            let paths = system.paths;
            let env = paths.environment().unwrap();
            let host = support::Control::default();
            fs::create_dir_all(root).unwrap();
            fs::write(root.join("settings.json"), b"{}").unwrap();
            fs::write(
                root.join("usage.jsonl"),
                include_bytes!("../../fixtures/legacy/standard/usage.jsonl"),
            )
            .unwrap();
            if upgrade {
                let mut job = host.job(&env);
                job.steps = standard_steps();
                job.import_legacy(false).unwrap();
            }
            assert_eq!(
                env.data().unwrap().1,
                if upgrade { Data::Current } else { Data::Legacy }
            );
            let user = User {
                paths,
                root,
                os: Os::Linux,
                ops: system,
            };
            let data = paths.home.join("share");
            let plan = uninstall::folders(&user, &data).unwrap();
            assert_eq!(
                plan,
                [
                    root.to_owned(),
                    paths.cache.join("moepie"),
                    data.join("magpie")
                ]
            );
            for dir in &plan {
                fs::create_dir_all(dir).unwrap();
                fs::write(dir.join("marker"), b"confirmed").unwrap();
            }
            let keep = data.join("other");
            fs::write(&keep, b"keep").unwrap();
            let erase = system.exclusive(root, &plan, Duration::ZERO).unwrap();
            assert!(system.exclusive(root, &plan, Duration::ZERO).is_err());
            assert!(plan.iter().all(|p| p.join("marker").is_file()));
            erase().unwrap();
            assert!(plan.iter().all(|p| !p.exists()));
            assert_eq!(fs::read(keep).unwrap(), b"keep");
        });
    }
}

fn erase(system: &System<'_>, root: &Path) {
    let paths = [root.to_owned()];
    system.exclusive(root, &paths, Duration::ZERO).unwrap()().unwrap();
}

#[cfg(unix)]
#[test]
fn only_exact_dev_null_masks_in_the_service_folder_are_ignored() {
    use std::os::unix::fs::symlink;
    sandbox(|system, _| {
        let dir = system.paths.config.join("systemd/user");
        fs::create_dir_all(&dir).unwrap();
        for name in ["moepie.service", "magpie.service"] {
            let target = dir.join(name);
            symlink("/dev/null", &target).unwrap();
            assert_eq!(system.read(&target).unwrap(), None);
            assert!(system.remove(&target).is_err());
            assert_eq!(fs::read_link(target).unwrap(), Path::new("/dev/null"));
        }
        for path in [
            dir.join("other.service"),
            system.paths.config.join("moepie.service"),
        ] {
            symlink("/dev/null", &path).unwrap();
            assert!(system.read(&path).is_err());
        }
        let other = dir.join("moepie.service");
        fs::remove_file(&other).unwrap();
        symlink(system.paths.home.join("unknown"), &other).unwrap();
        assert!(system.read(&other).is_err());
        fs::remove_file(&other).unwrap();
        symlink("/dev/null", &other).unwrap();
        fs::rename(&dir, dir.with_file_name("real")).unwrap();
        symlink(dir.with_file_name("real"), &dir).unwrap();
        assert!(system.read(&other).is_err());
    });
}

#[cfg(unix)]
#[test]
fn logs_survive_an_unreadable_service_directory() {
    use moepie_cli::{
        args::Log,
        log,
        services::{Os, User},
    };
    sandbox(|system, root| {
        for os in [Os::Mac, Os::Linux] {
            let user = User {
                paths: system.paths,
                root,
                os,
                ops: system,
            };
            let file = moepie_cli::services::daemon::file(&user, "moepie");
            let dir = file.parent().unwrap();
            fs::create_dir_all(dir.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(system.paths.home.join("other"), dir).unwrap();
            assert!(system.read(&file).is_err());
            log::run(
                &user,
                Log {
                    lines: None,
                    follow: false,
                    path: false,
                },
            )
            .unwrap();
        }
    });
}

#[tokio::test]
async fn clean_signal_shutdown_is_not_a_login_failure() {
    for code in [130, 143] {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        tx.send(code).await.unwrap();
        let err = moepie_cli::signals::drain(false, rx, |stop| async {
            stop.await.unwrap();
            Ok(())
        })
        .await
        .unwrap_err();
        sandbox(|system, root| {
            let log = system.paths.cache.join("moepie/serve.log");
            system.login_failure(root, &err).unwrap();
            assert!(!log.exists());
            system
                .login_failure(root, &moepie_cli::failure(code, "not a signal"))
                .unwrap();
            assert!(log.exists());
        });
    }
}

#[test]
fn login_failure_is_appended_without_the_original_diagnostic() {
    sandbox(|system, root| {
        let log = system.paths.cache.join("moepie/serve.log");
        let err = std::io::Error::new(std::io::ErrorKind::AddrInUse, "https://user:secret@proxy");
        let failure = || system.login_failure(root, &err);
        failure().unwrap();
        failure().unwrap();
        assert_eq!(
            fs::read_to_string(log).unwrap(),
            "Background gateway failed (AddrInUse). Run moepie serve for details.\n".repeat(2)
        );
        assert!(!root.exists());
    });
}

#[test]
fn lease_and_sibling_lock_prevent_cleanup() {
    sandbox(|system, root| {
        let dir = root.join(".moepie-runtime");
        fs::create_dir_all(&dir).unwrap();
        let lease = fs::File::create(dir.join("run-test")).unwrap();
        let paths = [root.to_owned()];
        lease.lock().unwrap();
        assert!(system.leased(&system.paths.home).is_err());
        assert!(
            system
                .exclusive(&system.paths.home, &paths, Duration::ZERO)
                .is_err()
        );
        assert!(system.leased(root).unwrap());
        assert!(system.exclusive(root, &paths, Duration::ZERO).is_err());
        drop(lease);
        assert!(!system.leased(root).unwrap());
        let erase = system.exclusive(root, &paths, Duration::ZERO).unwrap();
        assert!(system.exclusive(root, &paths, Duration::ZERO).is_err());
        drop(erase);
        assert!(dir.is_dir());
    });
}

#[test]
fn failure_removing_other_folders_leaves_the_gate_in_place() {
    sandbox(|system, root| {
        let runtime = root.join(".moepie-runtime");
        fs::create_dir_all(&runtime).unwrap();
        fs::write(root.join("usage.jsonl"), b"").unwrap();
        let file = system.paths.cache.join("moepie");
        fs::create_dir_all(&system.paths.cache).unwrap();
        fs::write(&file, b"not a directory").unwrap();
        let paths = [root.to_owned(), file];
        let erase = system.exclusive(root, &paths, Duration::ZERO).unwrap();
        assert!(erase().is_err());
        assert!(runtime.join("gate").is_file());
    });
}

fn sandbox(test: impl FnOnce(&System<'_>, &Path)) {
    let home = TestSandbox::new();
    let paths = Paths {
        home: home.path("home"),
        config: home.path("config"),
        app_data: home.path("app"),
        cache: home.path("cache"),
        state: home.path("state"),
        local: home.path("local"),
        program: home.path("bin/moepie"),
        image: None,
        mount: None,
    };
    let root = paths.data_root().unwrap();
    assert_eq!(root, home.path("config/moepie"));
    test(&System { paths: &paths }, &root);
}

#[cfg(unix)]
#[test]
fn service_backup_sync_requires_a_real_parent() {
    use moepie_cli::services::Mode;
    sandbox(|system, root| {
        let copy = root.join("unit.previous");
        assert!(system.sync_parent(&copy).is_err());
        system.write(&copy, "original", Mode::Private).unwrap();
        system
            .write(&copy, "\0moepie\nverified", Mode::Private)
            .unwrap();
        system.sync_parent(&copy).unwrap();
        assert_eq!(
            system.read(&copy).unwrap().as_deref(),
            Some("\0moepie\nverified")
        );
        system.remove(&copy).unwrap();
        system.sync_parent(&copy).unwrap();
        assert!(!copy.exists());
        let redirected = root.join("alias");
        std::os::unix::fs::symlink(root, &redirected).unwrap();
        assert!(
            system
                .sync_parent(&redirected.join("unit.previous"))
                .is_err()
        );
    });
}

#[test]
fn initialized_directory_including_gate_can_be_removed() {
    sandbox(|system, root| {
        fs::create_dir_all(root.join("v2")).unwrap();
        fs::write(root.join("usage.jsonl"), b"existing").unwrap();
        fs::create_dir(root.join(".moepie-runtime")).unwrap();
        fs::write(root.join(".moepie-runtime/gate"), b"").unwrap();
        erase(system, root);
        assert!(!root.exists());
    });
}

#[test]
fn v2_without_legacy_files_can_be_removed() {
    sandbox(|system, root| {
        fs::create_dir_all(root.join("v2")).unwrap();
        erase(system, root);
        assert!(!root.exists());
    });
}

#[test]
fn absent_stays_absent_and_empty_is_removed() {
    sandbox(|system, root| {
        erase(system, root);
        assert!(!system.paths.config.exists());
        fs::create_dir_all(root).unwrap();
        let paths = [root.to_owned()];
        let cleanup = system.exclusive(root, &paths, Duration::ZERO).unwrap();
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
        cleanup().unwrap();
        assert!(!root.exists());
    });
}

#[test]
fn installation_selection_is_checked_again_at_deletion() {
    sandbox(|system, root| {
        fs::create_dir_all(root).unwrap();
        fs::write(root.join("usage.jsonl"), b"original").unwrap();
        let plan = [root.to_owned()];
        let remove = system.exclusive(root, &plan, Duration::ZERO).unwrap();
        let portable = system.paths.program.parent().unwrap().join("data");
        fs::create_dir_all(&portable).unwrap();
        assert!(remove().is_err());
        assert_eq!(fs::read(root.join("usage.jsonl")).unwrap(), b"original");
        assert!(portable.is_dir());
    });
}

#[test]
fn offline_rejects_a_later_parent_before_deleting_its_child() {
    sandbox(|system, root| {
        let parent = system.paths.cache.join("moepie");
        let child = parent.join("inside");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("keep"), b"original").unwrap();
        let plan = [root.to_owned(), child.clone(), parent];
        assert!(system.exclusive(root, &plan, Duration::ZERO).is_err());
        assert_eq!(fs::read(child.join("keep")).unwrap(), b"original");
    });
}

#[test]
fn preserve_all_library_spellings_and_reject_redirected_plans() {
    for name in ["Library", "library", "LiBrArY"] {
        sandbox(|system, root| {
            let keep = root.join(name).join("keep");
            fs::create_dir_all(keep.parent().unwrap()).unwrap();
            fs::write(&keep, b"keep").unwrap();
            fs::write(root.join("usage.jsonl"), b"").unwrap();
            let mut plan = vec![root.to_owned()];
            if cfg!(any(windows, target_os = "macos")) {
                plan.push(root.with_file_name("MOEPIE"));
            }
            system.exclusive(root, &plan, Duration::ZERO).unwrap()().unwrap();
            assert_eq!(fs::read(&keep).unwrap(), b"keep");
            assert!(!root.join("usage.jsonl").exists());
        });
    }
}

#[cfg(unix)]
#[test]
fn recheck_all_paths_before_removing_anything() {
    sandbox(|system, root| {
        let first = system.paths.cache.join("moepie");
        let last = system.paths.home.join("second");
        for dir in [root, &first, &system.paths.home] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("untouched"), b"sentinel").unwrap();
        }
        let plan = [root.to_owned(), first.clone(), last.clone()];
        let cleanup = system.exclusive(root, &plan, Duration::ZERO).unwrap();
        std::os::unix::fs::symlink(&system.paths.home, &last).unwrap();
        assert!(cleanup().is_err());
        for dir in [root, &first, &system.paths.home] {
            assert_eq!(fs::read(dir.join("untouched")).unwrap(), b"sentinel");
        }
    });
}

#[test]
fn keep_library_and_do_not_descend_into_directory_links() {
    sandbox(|system, root| {
        let library = root.join(if cfg!(windows) { "Library" } else { "library" });
        let outside = system.paths.home.join("other");
        for dir in [&outside, &library] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("keep"), b"original").unwrap();
        }
        fs::write(root.join("usage.jsonl"), b"").unwrap();
        let link = root.join("shortcut");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_dir(&outside, &link) {
            assert_eq!(e.raw_os_error(), Some(1314));
        }
        erase(system, root);
        assert!(fs::symlink_metadata(link).is_err());
        assert!(!root.join(".moepie-runtime").exists());
        assert!(!root.join("usage.jsonl").exists());
        for dir in [&outside, &library] {
            assert_eq!(fs::read(dir.join("keep")).unwrap(), b"original");
        }
    });
}
