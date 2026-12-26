//! Stateful manager for a failed request or an interrupted installer at each boundary.
use super::*;

#[path = "coexist.rs"]
mod coexist;

pub(super) struct Manager {
    running: Cell<Option<&'static str>>,
    enabled: Cell<Option<&'static str>>,
    fault: Cell<usize>,
    crash: bool,
}
impl Manager {
    pub fn inject(&self, step: usize) -> io::Result<()> {
        if self.fault.get() == step {
            self.fault.set(0);
            if self.crash {
                std::panic::panic_any(step);
            }
            return Err(io::Error::other("injected failure"));
        }
        Ok(())
    }
    pub fn pid(&self) -> Option<u32> {
        self.running
            .get()
            .map(|n| if n == "magpie" { 66 } else { 77 })
    }
    pub fn command(&self, exe: &str, args: &[&str]) -> io::Result<Reply> {
        let name = if args
            .iter()
            .any(|arg| arg.contains("magpie.service") || arg.contains(".magpie.serve"))
        {
            "magpie"
        } else {
            "moepie"
        };
        let mut text = String::new();
        match (exe, args) {
            ("id", _) => text.push_str("501"),
            ("launchctl", ["print", _]) if self.running.get() != Some(name) => {
                return Ok(Reply {
                    code: Some(113),
                    ..Default::default()
                });
            }
            ("launchctl", ["print", _]) => text = format!("pid = {}", self.pid().unwrap()),
            ("systemctl", ["--user", "show", ..]) => {
                if self.running.get() == Some(name) {
                    text = format!("MainPID={}", self.pid().unwrap());
                }
            }
            ("systemctl", ["--user", "disable", "--now", _]) | ("launchctl", ["bootout", _]) => {
                if self.running.get() == Some(name) {
                    self.running.set(None);
                }
                if self.enabled.get() == Some(name) {
                    self.enabled.set(None);
                }
            }
            ("systemctl", ["--user", "enable", _]) => self.enabled.set(Some(name)),
            ("launchctl", ["bootstrap", ..])
            | ("systemctl", ["--user", "restart" | "start", _]) => {
                assert!(self.running.get().is_none_or(|n| n == name), "two services");
                if exe == "launchctl" {
                    self.enabled.set(Some(name));
                }
                self.running.set(Some(name));
            }
            ("systemctl", ["--user", "daemon-reload" | "is-system-running"]) | ("loginctl", _) => {}
            _ => panic!("unexpected {exe} {args:?}"),
        }
        Ok(Reply {
            success: true,
            code: Some(0),
            text,
        })
    }
}

fn scenario(os: Os, name: &'static str, fault: usize, crash: bool) -> usize {
    let mut count = 0;
    fixture(os, |u, _| {
        let ops = Fake {
            model: Some(Manager {
                running: Cell::new(Some(name)),
                enabled: Cell::new(Some(name)),
                fault: Cell::new(fault),
                crash,
            }),
            ..Default::default()
        };
        let user = User { ops: &ops, ..*u };
        let path = daemon::file(&user, name);
        ops.entries
            .borrow_mut()
            .insert(path.clone(), ("original".into(), Mode::Private));
        let run = || daemon::run(&user, action("install"), Default::default());
        let model = ops.model.as_ref().unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
        count = ops.calls.borrow().len();
        let check = || {
            let active = model
                .running
                .get()
                .unwrap_or_else(|| panic!("no service after step {fault}: {}", ops.history()));
            assert_eq!(model.enabled.get(), Some(active), "{}", ops.history());
            let file = daemon::file(&user, active);
            assert!(
                ops.entries.borrow().contains_key(&file),
                "{}",
                ops.history()
            );
            if active == "magpie" {
                assert_eq!(ops.entry(&file), "original");
            }
        };
        if fault == 0 {
            result.unwrap().unwrap();
        } else {
            if crash {
                assert_eq!(result.unwrap_err().downcast_ref::<usize>(), Some(&fault));
            } else {
                let _ = result.unwrap();
                check();
            }
            run().unwrap_or_else(|e| panic!("retry failed at {fault}: {e} {}", ops.history()));
        }
        check();
        assert_eq!(model.running.get(), Some("moepie"));
        assert_eq!(ops.entries.borrow().len(), 1, "{}", ops.history());
        assert!(ops.entry(&daemon::file(&user, "moepie")).contains("serve"));
    });
    count
}

#[test]
fn cleanup_failure_never_reverts_a_verified_service() {
    for os in [Os::Linux, Os::Mac] {
        exercise_cleanup(os, "moepie", false);
        exercise_cleanup(os, "magpie", false);
    }
}

#[test]
fn power_loss_never_reactivates_a_retired_legacy_service() {
    for os in [Os::Linux, Os::Mac] {
        exercise_cleanup(os, "magpie", true);
        exercise_cleanup(os, "moepie", true);
    }
}

fn exercise_cleanup(os: Os, origin: &'static str, crash: bool) {
    fixture(os, |u, _| {
        let ops = Fake {
            model: Some(Manager {
                running: Cell::new(Some(origin)),
                enabled: Cell::new(Some(origin)),
                fault: Cell::new(0),
                crash,
            }),
            ..Default::default()
        };
        let model = ops.model.as_ref().unwrap();
        let user = User { ops: &ops, ..*u };
        let current = daemon::file(&user, "moepie");
        let install = |value: &str| {
            let env = BTreeMap::from([("PATH".to_owned(), value.to_owned())]);
            daemon::run(&user, action("install"), env)
        };
        let reset = || {
            ops.calls.borrow_mut().clear();
            ops.entries.borrow_mut().clear();
            model.running.set(Some(origin));
            model.enabled.set(Some(origin));
            ops.entries.borrow_mut().insert(
                daemon::file(&user, origin),
                ("original".into(), Mode::Private),
            );
        };
        reset();
        install("verified").unwrap();
        let verified = ops.entry(&current);
        let calls = ops.calls.borrow().clone();
        let probe = calls.iter().position(|s| s == "probe 5").unwrap();
        let first = calls
            .iter()
            .enumerate()
            .skip(probe + 1)
            .find(|(_, s)| s.starts_with("sync parent "))
            .unwrap()
            .0;
        assert!(calls[first - 1].starts_with("write ") && calls[first - 1].ends_with(".previous"));
        assert!(calls[first + 1].ends_with("daemon-removed"));
        if origin == "magpie" {
            assert!(calls[first + 2].starts_with("remove ") && calls[first + 2].contains("magpie"));
            assert!(calls[first + 3].starts_with("sync parent "));
        }
        assert!(
            calls.last().unwrap().ends_with(".previous")
                && calls.last().unwrap().starts_with("remove ")
        );
        for (step, call) in calls.iter().enumerate().skip(first) {
            reset();
            model.fault.set(step + 1);
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| install("verified")));
            if crash {
                assert_eq!(
                    result.unwrap_err().downcast_ref::<usize>(),
                    Some(&(step + 1))
                );
            } else {
                assert!(
                    result
                        .unwrap()
                        .unwrap_err()
                        .to_string()
                        .contains("Cleanup failed")
                );
            }
            assert_eq!(model.running.get(), Some("moepie"));
            assert_eq!(ops.entry(&current), verified);
            // Simulate two later candidates failing verification. A leftover legacy
            // unit must not win on the second retry either.
            ops.skip.set("probe 5");
            for _ in 0..2 {
                ops.calls.borrow_mut().clear();
                let err = install("broken").unwrap_err().to_string();
                assert!(err.contains("Restored moepie"), "{call}: {err}");
                if os == Os::Linux && ops.read(&daemon::file(&user, "magpie")).unwrap().is_some() {
                    assert_eq!(
                        ops.history()
                            .matches("disable --now magpie.service")
                            .count(),
                        2
                    );
                }
                assert_eq!(model.running.get(), Some("moepie"));
                assert_eq!(model.enabled.get(), Some("moepie"));
                assert_eq!(ops.entry(&current), verified, "{call}");
            }
            ops.skip.set("");
            install("fixed").unwrap();
            assert!(ops.entry(&current).contains("fixed"));
            assert_eq!(ops.entries.borrow().len(), 1);
        }
    });
}

#[test]
fn interrupted_first_switch_restores_only_the_original_magpie_service() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |u, _| {
            let ops = Fake {
                model: Some(Manager {
                    running: Cell::new(Some("magpie")),
                    enabled: Cell::new(Some("magpie")),
                    fault: Cell::new(0),
                    crash: true,
                }),
                ..Default::default()
            };
            let user = User { ops: &ops, ..*u };
            let model = ops.model.as_ref().unwrap();
            let legacy = daemon::file(&user, "magpie");
            let current = daemon::file(&user, "moepie");
            let backup = current.with_added_extension("previous");
            let reset = || {
                ops.calls.borrow_mut().clear();
                ops.entries.borrow_mut().clear();
                ops.entries
                    .borrow_mut()
                    .insert(legacy.clone(), ("legacy".into(), Mode::Private));
                model.running.set(Some("magpie"));
                model.enabled.set(Some("magpie"));
                ops.skip.set("");
            };
            let install = || daemon::run(&user, action("install"), Default::default());
            reset();
            install().unwrap();
            let calls = ops.calls.borrow().clone();
            let write = format!("write {}", current.display());
            let candidate = calls.iter().position(|s| s == &write).unwrap();
            let record = format!("write {}", backup.display());
            let confirm = calls.iter().rposition(|s| s == &record).unwrap();
            // Include every boundary from the first backup through the last
            // manager query, before the verified record replaces the backup.
            let start = calls.iter().position(|s| s == &record).unwrap();
            assert!(start < candidate && candidate < confirm);
            assert!(calls[start + 1].starts_with("sync parent "));
            for step in (start + 1..=confirm).rev() {
                reset();
                model.fault.set(step + 1);
                let crash = std::panic::catch_unwind(std::panic::AssertUnwindSafe(install));
                assert_eq!(
                    crash.unwrap_err().downcast_ref::<usize>(),
                    Some(&(step + 1))
                );
                ops.skip.set("probe 5");
                let error = install().unwrap_err().to_string();
                assert!(error.contains("Restored magpie"), "{os:?} {step} {error}");
                assert_eq!(model.running.get(), Some("magpie"));
                assert_eq!(model.enabled.get(), Some("magpie"));
                assert_eq!(ops.entry(&legacy), "legacy");
                assert!(
                    !ops.entries.borrow().contains_key(&current),
                    "{os:?} {step}"
                );
                assert!(!ops.entries.borrow().contains_key(&backup));
                let retry = ops.calls.borrow();
                let removal = format!("remove {}", current.display());
                let removed = retry.iter().rposition(|s| s == &removal).unwrap();
                assert!(retry[removed + 1].starts_with("sync parent "));
            }
        });
    }
}

#[test]
fn single_failure_or_interruption_never_leaves_two_services() {
    for os in [Os::Linux, Os::Mac] {
        for name in ["magpie", "moepie"] {
            let count = scenario(os, name, 0, false);
            assert!((8..=60).contains(&count));
            for step in 1..=count {
                for crash in [false, true] {
                    scenario(os, name, step, crash);
                }
            }
        }
    }
}
