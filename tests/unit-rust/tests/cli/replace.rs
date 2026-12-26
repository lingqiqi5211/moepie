use super::*;

#[test]
fn reinstall_waits_for_current_label_and_directory() {
    for blocked in [true, false] {
        fixture(Os::Mac, |user, ops| {
            let current = daemon::file(user, "moepie");
            ops.write(&current, "current", Mode::Private).unwrap();
            ops.retirement_blocked.set(blocked);
            if !blocked {
                ops.skip.set("exclusive");
            }
            let error = daemon::run(user, action("install"), Default::default())
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("not started") && error.contains("moepie daemon"),
                "{error}"
            );
            let calls = ops.history();
            let after = calls
                .split_once("bootout gui/501/com.yetone.moepie.serve")
                .unwrap()
                .1;
            assert!(after.contains("print gui/501/com.yetone.moepie.serve"));
            assert_eq!(after.contains("exclusive 45"), !blocked);
            assert!(!calls.contains("bootstrap "));
        });
    }
}

#[test]
fn retry_keeps_first_backup_and_stops_current_before_rebinding() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let path = daemon::file(user, "moepie");
            let backup = path.with_added_extension("previous");
            ops.write(&path, "original", Mode::Private).unwrap();
            ops.skip.set("exclusive");
            let run = || daemon::run(user, action("install"), Default::default());
            assert!(run().is_err());
            assert_eq!(ops.entry(&backup), "\0saved\noriginal");
            if os == Os::Linux {
                assert!(ops.history().contains("disable --now moepie.service"));
            }
            ops.skip.set("");
            ops.write(&path, "interrupted", Mode::Private).unwrap();
            ops.pid.set(Some(99));
            assert!(run().unwrap_err().to_string().contains("Restored moepie"));
            assert_eq!(ops.entry(&path), "original");
            assert!(ops.read(&backup).unwrap().is_none());
        });
    }
}

#[test]
fn unknown_backup_never_becomes_a_service_file() {
    for record in [
        "<?xml version=\"1.0\"?>",
        "\0unknown\nsecret",
        "\0absent\nextra",
        "\0saved\n",
        "\0saved\nsecret\0unit",
        "\0moepie\n",
    ] {
        fixture(Os::Mac, |user, ops| {
            let path = daemon::file(user, "moepie");
            let copy = path.with_added_extension("previous");
            ops.write(&copy, record, Mode::Private).unwrap();
            ops.calls.borrow_mut().clear();
            let error = daemon::run(user, action("install"), Default::default()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(!error.to_string().contains("secret"));
            assert!(ops.history().is_empty());
            assert_eq!(ops.entry(&copy), record);
            assert!(ops.read(&path).unwrap().is_none());
        });
    }
}

#[test]
fn orphan_absent_uses_the_current_unit_and_is_removed_on_success() {
    for os in [Os::Mac, Os::Linux] {
        fixture(os, |user, ops| {
            let path = daemon::file(user, "moepie");
            let copy = path.with_added_extension("previous");
            let run = |s| daemon::run(user, action(s), Default::default());
            let orphan = || ops.write(&copy, "\0absent\n", Mode::Private).unwrap();
            orphan();
            run("install --tls-cert first.pem --tls-key first.key").unwrap();
            assert!(ops.read(&copy).unwrap().is_none());
            let first = ops.entry(&path);
            orphan();
            ops.write(&path, "--web=localhost:0", Mode::Private)
                .unwrap();
            assert!(run("install").unwrap_err().to_string().contains("--no-web"));
            ops.write(&path, &first, Mode::Private).unwrap();
            ops.calls.borrow_mut().clear();
            ops.pid.set(Some(88));
            assert!(
                run("install --no-tls")
                    .unwrap_err()
                    .to_string()
                    .contains("Restored moepie")
            );
            assert!(ops.history().contains("exclusive 45"));
            assert_eq!(ops.entry(&path), first);
            orphan();
            ops.pid.set(Some(77));
            run("install").unwrap();
            assert_eq!(ops.entry(&path), first);
            assert!(ops.read(&copy).unwrap().is_none());
        });
    }
}

#[test]
fn unverified_tls_never_overrides_the_last_saved_pair() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let unit = daemon::file(user, "moepie");
            let copy = unit.with_added_extension("previous");
            let run = |s| daemon::run(user, action(s), Default::default());
            run("install --tls-cert original.pem --tls-key original.key").unwrap();
            let original = ops.entry(&unit);
            ops.pid.set(Some(77));
            run("install --tls-cert wrong.pem --tls-key wrong.key").unwrap();
            ops.write(&copy, &format!("\0saved\n{original}"), Mode::Private)
                .unwrap();
            run("install").unwrap();
            assert_eq!(ops.entry(&unit), original);
        });
    }
}

#[test]
fn retry_inherits_tls_and_web_protection_from_the_original_unit() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let unit = daemon::file(user, "moepie");
            let copy = unit.with_added_extension("previous");
            let run = |s| daemon::run(user, action(s), Default::default());
            run("install --tls-cert first.pem --tls-key first.key").unwrap();
            let first = ops.entry(&unit);
            ops.pid.set(Some(77));
            run("install --tls-cert wrong.pem --tls-key wrong.key").unwrap();
            let candidate = ops.entry(&unit);
            ops.write(
                &copy,
                &format!("\0saved\n{first}\n--web=127.0.0.1:0"),
                Mode::Private,
            )
            .unwrap();
            assert!(run("install").unwrap_err().to_string().contains("--no-web"));
            assert_eq!(ops.entry(&unit), candidate);
            run("install --no-web").unwrap();
            assert_eq!(ops.entry(&unit), first);
        });
    }
}

#[test]
fn a_verified_backup_wins_over_an_interrupted_candidate_and_retired_service() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let unit = daemon::file(user, "moepie");
            let old = daemon::file(user, "magpie");
            let run = |s| daemon::run(user, action(s), Default::default());
            ops.write(&old, "--web=127.0.0.1:0", Mode::Private).unwrap();
            ops.pid.set(Some(77));
            ops.skip.set("daemon-removed");
            let err = run("install --no-web --tls-cert good.pem --tls-key good.key").unwrap_err();
            assert!(err.to_string().contains("Cleanup failed"));
            let verified = ops.entry(&unit);
            ops.skip.set("");
            ops.write(&unit, "interrupted", Mode::Private).unwrap();
            run("install").unwrap();
            assert_eq!(ops.entry(&unit), verified);
            assert!(ops.read(&old).unwrap().is_none());
        });
    }
}

#[test]
fn failed_start_restores_previous_service_file() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let path = daemon::file(user, "moepie");
            ops.write(&path, "original", Mode::Private).unwrap();
            ops.skip.set(if os == Os::Linux {
                "restart moepie.service"
            } else {
                "bootstrap gui/"
            });
            let err = daemon::run(user, action("install"), Default::default()).unwrap_err();
            assert_eq!(ops.entry(&path), "original");
            assert!(err.to_string().contains(if os == Os::Linux {
                "systemctl --user"
            } else {
                "launchctl bootstrap"
            }));
        });
    }
}

#[test]
fn manager_replies_distinguish_degraded_denied_and_unloaded() {
    fixture(Os::Linux, |user, ops| {
        let run = |s| daemon::run(user, action(s), Default::default());
        ops.reply
            .set(Some(("systemctl --user is-system-running", 1, "offline")));
        assert!(
            run("install")
                .unwrap_err()
                .to_string()
                .contains("Cannot reach")
        );
        assert!(ops.entries.borrow().is_empty());
        ops.reply.set(Some((
            "systemctl --user is-system-running",
            1,
            "degraded\n",
        )));
        assert!(run("install").unwrap().contains("Service installed"));
        ops.reply.set(Some(("systemctl --user start", 1, "secret")));
        let err = run("start").unwrap_err().to_string();
        assert!(err.contains("rejected") && !err.contains("secret"));
    });
    fixture(Os::Mac, |user, ops| {
        ops.write(&daemon::file(user, "moepie"), "installed", Mode::Private)
            .unwrap();
        let run = |s| daemon::run(user, action(s), Default::default());
        for code in [3, 113] {
            ops.reply.set(Some(("launchctl print", code, "private")));
            assert!(run("status").unwrap().contains("not loaded"));
        }
        ops.reply.set(Some(("launchctl print", 1, "private")));
        assert!(run("start").unwrap_err().to_string().contains("rejected"));
        assert!(!ops.history().contains("bootstrap"));
    });
}

#[test]
fn service_executable_and_tls_paths_round_trip_special_characters() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |u, ops| {
            let mut paths = u.paths.clone();
            paths.program = paths.home.join("bin %$&<>\"' sep/moepie");
            let user = User {
                paths: &paths,
                ..*u
            };
            let cert = "dir %$&<>\"' sep/cert.pem";
            let key = "dir %$&<>\"' sep/key.pem";
            let env = [
                ("MAGPIE_TLS_CERT".to_owned(), cert.to_owned()),
                ("MAGPIE_TLS_KEY".to_owned(), key.to_owned()),
            ]
            .into();
            daemon::run(&user, action("install"), env).unwrap();
            let path = daemon::file(&user, "moepie");
            let before = ops.entry(&path);
            assert!(
                before.contains(if os == Os::Linux {
                    r#"bin %%$$&<>\"' sep"#
                } else {
                    "bin %$&amp;&lt;&gt;&quot;&apos; sep"
                }),
                "{before}"
            );
            ops.pid.set(Some(77));
            daemon::run(&user, action("install"), Default::default()).unwrap();
            let pair = moepie_server::tls::Files::given(cert, key)
                .unwrap()
                .unwrap();
            assert_eq!(*ops.checked_tls.borrow(), [pair.clone(), pair]);
            assert_eq!(ops.entry(&path), before);
        });
    }
}

#[test]
fn pre_lease_launchd_service_must_disappear_before_replacement() {
    fixture(Os::Mac, |user, ops| {
        let old = daemon::file(user, "magpie");
        ops.write(&old, "legacy", Mode::Private).unwrap();
        ops.retirement_blocked.set(true);
        let result = daemon::run(user, action("install"), Default::default());
        assert!(result.unwrap_err().to_string().contains("not started"));
        let history = ops.history();
        let after = history
            .split_once("bootout gui/501/com.yetone.magpie.serve")
            .unwrap()
            .1;
        assert!(after.contains("print gui/501/com.yetone.magpie.serve"));
        assert!(!after.contains("bootstrap "));
        assert_eq!(ops.entry(&old), "legacy");
    });
}

#[test]
fn launchd_bootout_must_release_its_lease_before_bootstrap() {
    fixture(Os::Mac, |user, ops| {
        let old = daemon::file(user, "magpie");
        ops.write(&old, "legacy", Mode::Private).unwrap();
        ops.skip.set("exclusive");
        let error = daemon::run(user, action("install"), Default::default()).unwrap_err();
        assert!(error.to_string().contains("not started"));
        let calls = ops.history();
        assert!(calls.contains("bootout gui/501/com.yetone.magpie.serve"));
        assert!(calls.contains("exclusive 45"));
        assert!(!calls.contains("bootstrap "));
        assert_eq!(ops.entry(&old), "legacy");
    });
}

#[test]
fn replace_old_after_writing_new_before_start_and_verify_owner() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let old = daemon::file(user, "magpie");
            let current = daemon::file(user, "moepie");
            let run = |s| daemon::run(user, action(s), Default::default());
            let (tls, stop, start) = if os == Os::Linux {
                (
                    "Environment=\"MAGPIE_TLS_CERT=cert%%$.pem\"\nEnvironment=\"MAGPIE_TLS_KEY=old.key\"",
                    "disable --now magpie.service",
                    "restart moepie.service",
                )
            } else {
                (
                    "<key>MAGPIE_TLS_CERT</key><string>cert&amp;&lt;.pem</string>\n<key>MAGPIE_TLS_KEY</key><string>old.key</string>",
                    "bootout gui/501/com.yetone.magpie.serve",
                    "bootstrap gui/501",
                )
            };
            ops.write(&old, &format!("--web=localhost:0\n{tls}"), Mode::Private)
                .unwrap();
            assert!(run("install").unwrap_err().to_string().contains("--no-web"));
            assert!(ops.read(&current).unwrap().is_none());
            ops.skip.set("write ");
            assert!(run("install --no-web").is_err());
            assert!(!ops.history().contains(stop));
            ops.skip.set(stop);
            let err = run("install --no-web").unwrap_err().to_string();
            assert!(
                err.contains("magpie") && err.contains("not started"),
                "{err}"
            );
            assert!(ops.entry(&current).contains("old.key"));
            assert!(ops.entry(&old).contains("--web="));
            assert!(!ops.history().contains(start));
            ops.calls.borrow_mut().clear();
            ops.skip.set("");
            ops.pid.set(Some(88));
            let output = run("install --no-web").unwrap_err().to_string();
            assert!(output.contains("Restored magpie"), "{output}");
            assert!(ops.entry(&old).contains("--web="));
            assert!(!run("status").unwrap().contains("Gateway answers"));
            ops.calls.borrow_mut().clear();
            ops.pid.set(Some(77));
            assert!(run("install --no-web").unwrap().contains("Gateway answers"));
            let body = ops.entry(&current);
            assert!(body.contains(if os == Os::Linux {
                "cert%%$.pem"
            } else {
                "cert&amp;&lt;.pem"
            }));
            assert!(ops.read(&old).unwrap().is_none());
            let history = ops.history();
            let index = |s: &str| history.find(s).unwrap();
            assert!(index(&format!("write {}", current.display())) < index(stop));
            assert!(index(stop) < index(&format!("remove {}", old.display())));
            assert!(index(start) < index("probe 5"));
            assert!(index("probe 5") < index(&format!("remove {}", old.display())));
            ops.pid.set(Some(77));
            assert!(run("install").unwrap().contains("Gateway answers"));
            assert!(run("status").unwrap().contains("Gateway answers"));
            ops.pid.set(Some(0));
            assert!(
                run("install")
                    .unwrap_err()
                    .to_string()
                    .contains("Restored moepie")
            );
        });
    }
}
