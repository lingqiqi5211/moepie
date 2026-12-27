use super::*;

#[test]
fn folded_boundaries_protect_every_base_and_nested_candidates() {
    for os in [Os::Windows, Os::Mac] {
        fixture(os, |u, _| {
            let alias = u.paths.config.with_file_name("CONFIG").join("Moepie");
            for index in 0..7 {
                let mut p = u.paths.clone();
                let dir = [
                    &mut p.home,
                    &mut p.program,
                    &mut p.state,
                    &mut p.app_data,
                    &mut p.local,
                    &mut p.cache,
                    &mut p.config,
                ]
                .into_iter()
                .nth(index)
                .unwrap();
                *dir = if index == 0 {
                    alias.clone()
                } else {
                    alias.join("inside")
                };
                let user = User { paths: &p, ..*u };
                assert!(user.validate().is_err(), "{os:?} {index}");
                assert!(uninstall::folders(&user, &p.home).is_err());
            }
            let mut p = u.paths.clone();
            p.program = p.cache.join("MOEPIE/bin/app");
            assert!(uninstall::folders(&User { paths: &p, ..*u }, &p.home).is_err());
            p.program = u.paths.program.clone();
            p.cache = p.config.with_file_name("CONFIG");
            let plan = uninstall::folders(&User { paths: &p, ..*u }, &p.home).unwrap();
            assert_eq!(plan[0], u.root);
            assert_eq!(plan.len(), if os == Os::Mac { 2 } else { 3 });
            p.cache = p.home.join("Library/Caches/MOEPIE/nested");
            if os == Os::Mac {
                assert!(uninstall::folders(&User { paths: &p, ..*u }, &p.home).is_err());
            }
        });
    }
}

#[test]
fn nonadjacent_paths_are_listed_once_and_component_prefixes_are_distinct() {
    fixture(Os::Linux, |u, _| {
        let root = u.paths.config.join("magpie");
        let mut p = u.paths.clone();
        p.state = p.config.join("magpie-other");
        let user = User {
            root: &root,
            paths: &p,
            ..*u
        };
        assert_eq!(
            uninstall::folders(&user, &p.config).unwrap(),
            [root.clone(), user.cache()]
        );
        assert!(uninstall::folders(&user, &user.cache().join("data")).is_err());
    });
}

#[test]
fn unavailable_probe_still_checks_the_lease_and_lock() {
    fixture(Os::Linux, |u, ops| {
        ops.skip.set("probe");
        ops.busy.set(true);
        let run = || uninstall::run(u, &u.paths.home, |_| Ok(true));
        assert!(run().unwrap_err().to_string().contains("Quit"));
        assert!(ops.erased.borrow().is_empty());
        ops.busy.set(false);
        run().unwrap();
        assert!(ops.history().contains("exclusive 0"));
        assert_eq!(ops.erased.borrow()[0], u.root);
    });
}

#[test]
fn cache_alias_preserves_windows_logs_in_preview_and_deletion() {
    fixture(Os::Windows, |user, ops| {
        let mut paths = user.paths.clone();
        paths.local = paths.home.join("LóCaL");
        paths.cache = paths.home.join("lócal");
        let user = User {
            paths: &paths,
            ..*user
        };
        let expected = [
            user.root.to_owned(),
            paths.local.join("moepie/cache"),
            paths.local.join("moepie/webview2"),
        ];
        uninstall::run(&user, &paths.home, |plan| {
            assert_eq!(plan, expected);
            Ok(true)
        })
        .unwrap();
        assert_eq!(*ops.erased.borrow(), expected);
        assert!(expected.iter().all(|p| !user.logs().starts_with(p)));
    });
}

/// One folder can have two names here: only a path with a link is resolved.
#[test]
fn folders_under_another_name_are_still_protected() {
    let dir = moepie_unit_tests::TestSandbox::new();
    let home = dir.path("home");
    let alias = dir.path("alias");
    std::fs::create_dir(&home).unwrap();
    moepie_unit_tests::link(&home, &alias);
    fixture(Os::Windows, |user, _| {
        let mut paths = user.paths.clone();
        (paths.home, paths.local) = (home.clone(), home.join("local"));
        (paths.config, paths.cache) = (home.join("config"), alias.join("local"));
        let root = paths.config.join("moepie");
        let user = User {
            paths: &paths,
            root: &root,
            ..*user
        };
        assert_eq!(user.cache(), paths.local.join("moepie/cache"));
    });
    // Its cache would be the folder of the settings, Library and all.
    for os in [Os::Windows, Os::Mac, Os::Linux] {
        fixture(os, |user, ops| {
            let mut paths = user.paths.clone();
            (paths.home, paths.config) = (home.clone(), home.join("moepie"));
            paths.cache = alias.clone();
            let root = paths.config.join("moepie");
            let user = User {
                paths: &paths,
                root: &root,
                ..*user
            };
            let denied = uninstall::run(&user, &paths.home, |_| panic!("unsafe plan"));
            assert!(denied.unwrap_err().to_string().contains("Unsafe removal"));
            assert!(ops.erased.borrow().is_empty());
        });
    }
}

#[test]
fn no_confirmation_before_foreground_check_and_no_changes_before_lock() {
    fixture(Os::Linux, |u, ops| {
        let data = u.paths.home.join("share");
        ops.pid.set(Some(99));
        let denied = uninstall::run(u, &data, |_| {
            panic!("foreground gateway must be checked first")
        });
        assert!(denied.unwrap_err().to_string().contains("Quit"));
        ops.pid.set(None);
        ops.busy.set(true);
        let denied = uninstall::run(u, &data, |_| panic!("active lease without service"));
        assert!(denied.unwrap_err().to_string().contains("Quit"));
        ops.busy.set(false);
        ops.skip.set("exclusive");
        assert!(uninstall::run(u, &data, |_| Ok(true)).is_err());
        assert!(!ops.history().contains("remove "));
        assert!(!ops.history().contains("write "));
        assert!(ops.erased.borrow().is_empty());
    });
}

#[test]
fn old_service_has_an_actionable_restart_on_timeout() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let file = daemon::file(user, "magpie");
            ops.write(&file, "old", Mode::Private).unwrap();
            ops.skip.set("exclusive");
            let error = uninstall::run(user, &user.paths.home, |_| Ok(true))
                .unwrap_err()
                .to_string();
            assert!(error.contains(if os == Os::Mac {
                "launchctl bootstrap"
            } else {
                "systemctl --user start magpie.service"
            }));
            assert_eq!(ops.entry(&file), "old");
        });
    }
}

#[test]
fn own_service_waits_for_release_before_any_cleanup() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |u, ops| {
            let path = daemon::file(u, "moepie");
            let data = u.paths.home.join("share");
            let stop = if os == Os::Linux {
                "stop moepie.service"
            } else {
                "bootout gui/501/com.yetone.moepie.serve"
            };
            ops.write(&path, "unit", Mode::Private).unwrap();
            ops.pid.set(Some(77));
            ops.busy.set(true);
            let run = |yes| {
                uninstall::run(u, &data, |_| {
                    ops.step("confirm")?;
                    Ok(yes)
                })
            };
            assert!(run(false).is_err());
            assert!(!ops.history().contains(stop));
            ops.calls.borrow_mut().clear();
            ops.skip.set("exclusive");
            let msg = run(true).unwrap_err().to_string();
            assert!(
                msg.contains("stopped") && msg.contains("moepie daemon start"),
                "{msg}"
            );
            assert_eq!(ops.entry(&path), "unit");
            assert!(!ops.history().contains("remove "));
            assert!(!ops.history().contains("disable "));
            assert!(!ops.history().contains("write "));
            ops.calls.borrow_mut().clear();
            // Simulate the suggested manual restart after the lock timeout.
            ops.unloaded.borrow_mut().clear();
            ops.skip.set("");
            run(true).unwrap();
            let history = ops.history();
            let at = |s: &str| history.find(s).unwrap();
            assert!(at("probe") < at("confirm"));
            assert!(at("confirm") < at(stop));
            assert!(at(stop) < at("exclusive 45"));
            assert!(at("exclusive 45") < at("remove "));
            assert!(at("remove ") < at("erase"));
            assert!(!history.contains("daemon-removed"));
        });
    }
}
