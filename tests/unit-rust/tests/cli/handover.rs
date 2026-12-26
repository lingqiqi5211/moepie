//! Stateful manager for a failed request or an interrupted installer at each boundary.
use super::*;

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
            ("systemctl", ["--user", "daemon-reload" | "is-system-running"]) | ("loginctl", _) => {
                ()
            }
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
