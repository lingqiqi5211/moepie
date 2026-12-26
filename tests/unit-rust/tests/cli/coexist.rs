//! A service file is also a login item on macOS. Check files independently of PIDs.
use super::*;

#[test]
fn failed_stop_warns_about_the_pending_unit_before_manual_recovery() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let current = daemon::file(user, "moepie");
            let legacy = daemon::file(user, "magpie");
            ops.write(&legacy, "old", Mode::Private).unwrap();
            ops.write(&current, "original", Mode::Private).unwrap();
            ops.skip.set("exclusive");
            let error = daemon::run(user, action("install"), Default::default())
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("unfinished moepie") && error.contains("moepie daemon install"),
                "{error}"
            );
            assert!(error.contains(&current.display().to_string()));
            assert!(ops.entry(&current).contains("serve"));
            assert_eq!(
                ops.entry(&current.with_added_extension("previous")),
                "\0saved\noriginal"
            );
        });
    }
}

#[test]
fn retry_after_each_disk_boundary_keeps_the_right_service_and_tls() {
    for os in [Os::Mac, Os::Linux] {
        for fail_probe in [true, false] {
            fixture(os, |u, _| exercise(u, fail_probe));
        }
    }
}

fn exercise(u: &User<'_>, fail_probe: bool) {
    let ops = Fake {
        model: Some(Manager {
            running: Cell::new(None),
            enabled: Cell::new(None),
            fault: Cell::new(0),
            crash: true,
        }),
        ..Default::default()
    };
    let model = ops.model.as_ref().unwrap();
    let user = User { ops: &ops, ..*u };
    let old = daemon::file(&user, "magpie");
    let unit = daemon::file(&user, "moepie");
    let backup = unit.with_added_extension("previous");
    let run = |s| daemon::run(&user, action(s), Default::default());
    run("install --tls-cert original.pem --tls-key original.key").unwrap();
    let original = ops.entry(&unit);
    let reset = || {
        ops.entries.borrow_mut().clear();
        ops.write(&old, "legacy", Mode::Private).unwrap();
        ops.write(&unit, &original, Mode::Private).unwrap();
        model.running.set(Some("magpie"));
        model.enabled.set(Some("magpie"));
        ops.calls.borrow_mut().clear();
        ops.skip.set(if fail_probe { "probe 5" } else { "" });
    };
    let install = || run("install --tls-cert candidate.pem --tls-key candidate.key");
    reset();
    assert_eq!(install().is_err(), fail_probe);
    let trace = ops.calls.borrow().clone();
    let confirm = trace
        .iter()
        .rposition(|c| c == &format!("write {}", backup.display()))
        .unwrap();
    let mut cuts = 0;
    for (i, call) in trace.iter().enumerate() {
        if !["write ", "sync parent ", "remove "]
            .iter()
            .any(|prefix| call.starts_with(prefix))
        {
            continue;
        }
        cuts += 1;
        reset();
        model.fault.set(i + 1);
        let crash = std::panic::catch_unwind(std::panic::AssertUnwindSafe(install));
        assert_eq!(crash.unwrap_err().downcast_ref::<usize>(), Some(&(i + 1)));
        let committed = !fail_probe && i > confirm;
        let legacy = ops.read(&old).unwrap().is_some();
        ops.skip.set("probe 5");
        let err = run("install --no-tls").unwrap_err().to_string();
        if committed {
            assert!(err.contains("Restored moepie"), "{call}: {err}");
            if legacy {
                assert!(
                    err.contains("magpie") && err.contains("moepie daemon install"),
                    "{err}"
                );
            }
            assert!(ops.entry(&unit).contains("candidate.key"));
            assert_eq!(model.running.get(), Some("moepie"));
        } else {
            assert!(err.contains("Restored magpie"), "{call}: {err}");
            assert_eq!(model.running.get(), Some("magpie"));
            assert_eq!(ops.entry(&old), "legacy");
            assert!(ops.read(&unit).unwrap().is_none(), "{call}");
            assert_eq!(ops.entry(&backup), format!("\0saved\n{original}"));
        }
        assert_eq!(model.enabled.get(), model.running.get());
        ops.skip.set("");
        run("install").unwrap();
        assert_eq!(ops.entries.borrow().len(), 1);
        assert!(ops.entry(&unit).contains(if committed {
            "candidate.key"
        } else {
            "original.key"
        }));
        assert_eq!(model.running.get(), Some("moepie"));
    }
    assert!(cuts >= 5);
}
