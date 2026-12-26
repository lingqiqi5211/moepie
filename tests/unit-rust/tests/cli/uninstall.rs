use super::*;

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
