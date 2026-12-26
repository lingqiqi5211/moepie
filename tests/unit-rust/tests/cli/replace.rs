use super::*;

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
            let output = run("install --no-web").unwrap();
            assert!(output.contains("not answered"));
            assert!(!run("status").unwrap().contains("Gateway answers"));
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
            assert!(index(&format!("remove {}", old.display())) < index(start));
            ops.pid.set(Some(77));
            assert!(run("install").unwrap().contains("Gateway answers"));
            assert!(run("status").unwrap().contains("Gateway answers"));
            ops.pid.set(Some(0));
            assert!(!run("install").unwrap().contains("Gateway answers"));
        });
    }
}
