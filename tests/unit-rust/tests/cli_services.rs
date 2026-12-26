//! Every host effect is recorded in memory. No real user service manager,
//! startup directory, registry key, process or port can be reached here.
use clap::Parser;
use moepie_cli::{
    Cli, Command, Paths,
    args::{Daemon, Switch},
    log::{Tail, last},
    services::{Actions, Mode, Os, Registry, Reply, User, autostart, daemon, uninstall},
};
use moepie_unit_tests::TestSandbox;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

#[path = "cli/approval.rs"]
mod approval;
#[path = "cli/handover.rs"]
mod handover;
#[path = "cli/uninstall.rs"]
mod removal_tests;
#[path = "cli/replace.rs"]
mod replace;

#[derive(Default)]
struct Fake {
    search: RefCell<Option<std::ffi::OsString>>,
    entries: RefCell<BTreeMap<PathBuf, (String, Mode)>>,
    calls: RefCell<Vec<String>>,
    skip: Cell<&'static str>,
    busy: Cell<bool>,
    disabled: Cell<bool>,
    pid: Cell<Option<u32>>,
    reply: Cell<Option<(&'static str, i32, &'static str)>>,
    checked_tls: RefCell<Vec<moepie_server::tls::Files>>,
    unloaded: RefCell<std::collections::BTreeSet<String>>,
    retirement_blocked: Cell<bool>,
    model: Option<handover::Manager>,
    erased: RefCell<Vec<PathBuf>>,
}
impl Fake {
    fn step(&self, op: &str) -> io::Result<()> {
        self.calls.borrow_mut().push(op.into());
        if let Some(model) = &self.model {
            model.inject(self.calls.borrow().len())?;
        }
        if !self.skip.get().is_empty() && op.contains(self.skip.get()) {
            return Err(io::Error::other("refused"));
        }
        Ok(())
    }
    fn entry(&self, path: &Path) -> String {
        self.entries.borrow()[path].0.clone()
    }
    fn history(&self) -> String {
        self.calls.borrow().join("\n")
    }
}
impl Actions for Fake {
    fn read(&self, path: &Path) -> io::Result<Option<String>> {
        if self.model.is_some() {
            self.step(&format!("read {}", path.display()))?;
        }
        Ok(self.entries.borrow().get(path).map(|v| v.0.clone()))
    }
    fn search_path(&self) -> Option<std::ffi::OsString> {
        self.search.borrow().clone()
    }
    fn executable(&self, path: &Path) -> io::Result<bool> {
        Ok(self.entries.borrow()[path].1 == Mode::Executable)
    }
    fn write(&self, path: &Path, text: &str, mode: Mode) -> io::Result<()> {
        self.step(&format!("write {}", path.display()))?;
        self.entries
            .borrow_mut()
            .insert(path.into(), (text.into(), mode));
        Ok(())
    }
    fn validate_tls(&self, files: moepie_server::tls::Files) -> io::Result<()> {
        self.checked_tls.borrow_mut().push(files);
        self.step("validate TLS")
    }
    fn directory(&self, path: &Path) -> io::Result<()> {
        self.step(&format!("mkdir {}", path.display()))
    }
    fn sync_parent(&self, path: &Path) -> io::Result<()> {
        self.step(&format!("sync parent {}", path.display()))
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        self.step(&format!("remove {}", path.display()))?;
        self.entries.borrow_mut().remove(path);
        Ok(())
    }
    fn registry(&self, name: &str, op: Registry<'_>) -> io::Result<String> {
        let key = Path::new(name);
        match op {
            Registry::Read if self.disabled.get() => return Ok(String::new()),
            Registry::Read | Registry::ReadStored => {
                return Ok(self.read(key)?.unwrap_or_default());
            }
            Registry::Set(cmd) => self.write(key, cmd, Mode::Private)?,
            Registry::Remove => self.remove(key)?,
            Registry::Cleanup(_) => self.step("remove owned protocol")?,
        }
        Ok(String::new())
    }
    fn timed_command(&self, exe: &str, args: &[&str], limit: Duration) -> io::Result<Reply> {
        assert!(!limit.is_zero() && limit <= Duration::from_secs(45));
        let cmd = format!("{exe} {}", args.join(" "));
        self.step(&cmd)?;
        if let Some(model) = &self.model {
            return model.command(exe, args);
        }
        if let Some((prefix, code, text)) = self.reply.get()
            && cmd.starts_with(prefix)
        {
            return Ok(Reply {
                success: false,
                code: Some(code),
                text: text.into(),
            });
        }
        if let ["bootout", label] = args {
            self.unloaded.borrow_mut().insert((*label).into());
        }
        if let ["bootstrap", _, file] = args {
            self.unloaded.borrow_mut().retain(|label| {
                !file.ends_with(&format!("{}.plist", label.split('/').next_back().unwrap()))
            });
        }
        if let Some(label) = cmd.strip_prefix("launchctl print ")
            && self.unloaded.borrow().contains(label)
        {
            if self.retirement_blocked.get()
                && (label.ends_with("magpie.serve")
                    || !self
                        .entries
                        .borrow()
                        .keys()
                        .any(|p| p.ends_with("com.yetone.magpie.serve.plist")))
            {
                return Err(io::ErrorKind::TimedOut.into());
            }
            return Ok(Reply {
                code: Some(113),
                ..Reply::default()
            });
        }
        let text = match exe {
            "id" => "501",
            "launchctl" => "state = running\npid = 77\nlast exit code = 2\nSECRET = do-not-print",
            "systemctl" => "ActiveState=active\nMainPID=77\nUnitFileState=enabled",
            "loginctl" => "no",
            _ => unreachable!(),
        };
        Ok(Reply {
            success: true,
            code: Some(0),
            text: text.into(),
        })
    }
    fn gateway(&self, _: &Path, wait: Duration) -> io::Result<Option<u32>> {
        self.step(&format!("probe {}", wait.as_secs()))?;
        if let Some(model) = &self.model {
            return Ok(model.pid());
        }
        Ok(self.pid.get())
    }
    fn leased(&self, _: &Path) -> io::Result<bool> {
        Ok(self.busy.get())
    }
    fn exclusive<'a>(
        &'a self,
        root: &'a Path,
        paths: &'a [PathBuf],
        wait: Duration,
    ) -> io::Result<moepie_cli::services::Erase<'a>> {
        assert_eq!(root, paths[0]);
        self.step(&format!("exclusive {}", wait.as_secs()))?;
        Ok(Box::new(move || {
            self.step("erase")?;
            *self.erased.borrow_mut() = paths.to_vec();
            Ok(())
        }))
    }
}

fn fixture(os: Os, test: impl FnOnce(&User<'_>, &Fake)) {
    let home = TestSandbox::new();
    let paths = Paths {
        home: home.path("home"),
        config: home.path("config"),
        app_data: home.path("roaming"),
        cache: home.path("cache"),
        state: home.path("state"),
        local: home.path("local"),
        program: home.path("bin & % '$/moepie"),
        image: None,
        mount: None,
    };
    let ops = Fake::default();
    let root = paths.config.join("moepie");
    test(
        &User {
            paths: &paths,
            root: &root,
            ops: &ops,
            os,
        },
        &ops,
    );
    assert!(!home.path("config").exists());
    assert!(!home.path("home").exists());
}
fn action(input: &str) -> Daemon {
    let cli = Cli::try_parse_from(
        ["moepie", "daemon"]
            .into_iter()
            .chain(input.split_whitespace()),
    )
    .unwrap();
    let Command::Daemon { action } = cli.command else {
        panic!()
    };
    action.unwrap_or_default()
}

#[test]
fn units_use_private_files_and_keep_tls_without_copying_secrets() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let path = daemon::file(user, "moepie");
            let env = daemon::environment(|k| {
                Ok(match k {
                    "MAGPIE_ADDR" => "127.0.0.1:0",
                    "PATH" => "a&b%",
                    "MAGPIE_WEB_KEY" | "API_KEY" => "secret",
                    _ => "",
                }
                .to_owned())
            })
            .unwrap();
            let run = |s| daemon::run(user, action(s), env.clone());
            assert!(run("").unwrap().contains("not installed"));
            assert!(run("start").is_err());
            assert!(run("web on").unwrap_err().to_string().contains("web page"));
            for cmd in [
                "install --web",
                "install --addr 127.0.0.1:0",
                "install --lan",
                "install --tls-cert orphan",
            ] {
                assert!(run(cmd).is_err());
            }
            assert!(ops.entries.borrow().is_empty());
            ops.skip.set("validate TLS");
            assert!(run("install --tls-cert invalid.pem --tls-key private.key").is_err());
            assert!(ops.entries.borrow().is_empty());
            ops.skip.set("");
            let output = run("install --tls-cert cert.pem --tls-key private.key").unwrap();
            assert!(output.contains("installed") && output.contains("not answered"));
            let body = ops.entry(&path);
            assert!(!body.contains("secret"));
            let cert = body
                .lines()
                .find(|line| line.contains("MAGPIE_TLS_CERT"))
                .unwrap();
            let cert = if os == Os::Linux {
                cert.split_once("MAGPIE_TLS_CERT=").unwrap().1
            } else {
                cert.split_once("<string>").unwrap().1
            };
            assert!(Path::new(cert).is_absolute(), "{cert}");
            assert!(
                body.contains("MAGPIE_ADDR")
                    && body.contains("cert.pem")
                    && body.contains("private.key")
            );
            assert_eq!(ops.entries.borrow()[&path].1, Mode::Private);
            let history = ops.history();
            if os == Os::Linux {
                assert_eq!(path, user.paths.config.join("systemd/user/moepie.service"));
                assert!(
                    body.contains("ExecStart=\"")
                        && body.contains("\" serve\n")
                        && body.contains("PATH=a&b%%")
                        && body.contains("Restart=on-failure")
                        && body.contains("\nSuccessExitStatus=129 130 143\n")
                );
                assert!(history.contains("systemctl --user daemon-reload\nsystemctl --user enable moepie.service\nsystemctl --user restart moepie.service"));
            } else {
                assert_eq!(
                    path,
                    user.paths
                        .home
                        .join("Library/LaunchAgents/com.yetone.moepie.serve.plist")
                );
                assert!(
                    body.contains("com.yetone.moepie.serve")
                        && body.contains("<string>serve</string>")
                        && body.contains("a&amp;b%")
                );
                let after = history
                    .split_once("launchctl bootout gui/501/com.yetone.moepie.serve")
                    .unwrap()
                    .1;
                assert!(
                    after
                        .find("launchctl print gui/501/com.yetone.moepie.serve")
                        .unwrap()
                        < after.find("exclusive 45").unwrap()
                );
                assert!(
                    after.find("exclusive 45").unwrap()
                        < after.find("launchctl bootstrap gui/501").unwrap()
                );
            }
            ops.pid.set(Some(77));
            run("install").unwrap();
            assert!(ops.entry(&path).contains("cert.pem"));
            run("install --no-tls").unwrap();
            assert!(!ops.entry(&path).contains("MAGPIE_TLS"));
            ops.pid.set(Some(77));
            assert!(run("restart").unwrap().contains("Gateway answers"));
            assert!(run("start").unwrap().contains("started"));
            assert!(ops.history().contains("probe 5"));
        });
    }
}

#[test]
fn missing_unit_never_suggests_reading_service_logs() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let text = daemon::run(user, action("status"), Default::default()).unwrap();
            assert_eq!(
                text,
                "Service is not installed. Run moepie daemon install.\n"
            );
            assert!(!ops.history().contains("probe"));
        });
    }
}

#[test]
fn status_stop_and_remove_also_see_old_names() {
    for os in [Os::Linux, Os::Mac] {
        fixture(os, |user, ops| {
            let old = daemon::file(user, "magpie");
            ops.write(&old, "fixture", Mode::Private).unwrap();
            let run = |s| daemon::run(user, action(s), Default::default());
            assert!(run("restart").is_err());
            let state = run("status").unwrap();
            assert!(
                state.contains("77") && state.contains("magpie") && !state.contains("do-not-print")
            );
            assert!(ops.history().contains("probe 0"));
            if os == Os::Linux {
                assert!(state.contains("journalctl --user -u magpie -f"));
                assert!(state.contains("loginctl enable-linger"));
            } else {
                assert!(state.contains("Library/Logs/moepie/serve.log"));
            }
            let probes = ops.history().matches("probe ").count();
            assert!(run("stop").unwrap().contains("stopped"));
            assert_eq!(ops.history().matches("probe ").count(), probes);
            assert!(ops.history().contains(if os == Os::Mac {
                "bootout gui/501/com.yetone.magpie.serve"
            } else {
                "--user stop magpie.service"
            }));
            run("remove").unwrap();
            assert!(!ops.entries.borrow().contains_key(&old));
            assert_eq!(ops.entry(&user.root.join("daemon-removed")), "");
            if os == Os::Linux {
                assert!(ops.history().contains("disable --now magpie.service"));
            }
            assert!(run("stop").is_err());
        });
    }
}

#[test]
fn unsupported_host_and_service_manager_failures_do_not_install() {
    for os in [Os::Windows, Os::Android, Os::Linux] {
        fixture(os, |user, ops| {
            ops.skip.set("is-system-running");
            assert!(daemon::run(user, action("install"), Default::default()).is_err());
            assert!(ops.entries.borrow().is_empty());
            ops.skip.set("");
            autostart::run(user, Some(Switch::On)).unwrap();
            assert!(daemon::run(user, action("install"), Default::default()).is_err());
            assert_eq!(ops.entries.borrow().len(), 1);
        });
    }
}

#[test]
fn login_selection_compares_the_directory_and_captured_config() {
    fixture(Os::Linux, |u, ops| {
        let on = autostart::run(u, Some(Switch::On)).unwrap();
        assert!(on.contains("Warning:") && on.contains("XDG_CONFIG_HOME"));
        assert!(on.contains(u.root.to_str().unwrap()));
        assert!(
            on.contains(
                u.paths
                    .home
                    .join(".config")
                    .join("moepie")
                    .to_str()
                    .unwrap()
            )
        );
        autostart::run(u, Some(Switch::Off)).unwrap();
        let env = BTreeMap::from([(
            "XDG_CONFIG_HOME".into(),
            u.paths.config.display().to_string(),
        )]);
        let same = daemon::run(u, action("install"), env).unwrap();
        assert!(!same.contains("Warning:"));
        assert!(
            ops.entry(&daemon::file(u, "moepie"))
                .contains("XDG_CONFIG_HOME=")
        );
        ops.pid.set(Some(77));
        let other = daemon::run(u, action("install"), Default::default()).unwrap();
        assert!(other.contains("Warning:") && other.contains("XDG_CONFIG_HOME"));
    });
}

#[test]
fn startup_records_on_four_platforms() {
    for os in [Os::Linux, Os::Mac, Os::Windows, Os::Android] {
        fixture(os, |user, ops| {
            assert!(autostart::run(user, None).unwrap().contains("off"));
            let on = autostart::run(user, Some(Switch::On)).unwrap();
            assert!(on.contains("background") && on.contains("No tray"));
            assert!(autostart::enabled(user).unwrap());
            let (path, (text, mode)) = ops
                .entries
                .borrow()
                .first_key_value()
                .map(|(p, v)| (p.clone(), v.clone()))
                .unwrap();
            assert!(text.contains("serve") && !text.contains("tray"));
            match os {
                Os::Windows => {
                    assert_eq!(path, Path::new("moepie"));
                    assert!(text.ends_with("\" --background serve"));
                }
                Os::Android => {
                    assert_eq!(path, user.paths.home.join(".termux/boot/moepie"));
                    assert!(text.contains("'\"'\"'") && text.contains("</dev/null"));
                    assert_eq!(mode, Mode::Executable);
                    assert!(on.contains("Termux:Boot"));
                }
                Os::Mac => {
                    assert!(text.contains("&amp;") && text.contains("RunAtLoad"));
                    assert!(path.ends_with("com.yetone.moepie.plist"));
                }
                Os::Linux => {
                    assert!(
                        text.contains("Exec=\"") && text.contains("\\$") && text.contains("%%")
                    );
                    assert!(path.ends_with("autostart/moepie.desktop"));
                }
            }
            autostart::run(user, Some(Switch::Off)).unwrap();
            assert!(ops.entries.borrow().is_empty());
        });
    }
}

#[test]
fn replace_legacy_after_success_only_and_report_remove_failures() {
    fixture(Os::Windows, |user, ops| {
        let old = Path::new("magpie");
        ops.write(old, "old tray", Mode::Private).unwrap();
        let run = |s| autostart::run(user, s);
        assert!(run(None).unwrap().contains("moepie autostart on"));
        ops.skip.set("write moepie");
        assert!(run(Some(Switch::On)).is_err());
        assert_eq!(ops.entry(old), "old tray");
        ops.skip.set("remove magpie");
        assert!(
            run(Some(Switch::On))
                .unwrap_err()
                .to_string()
                .contains("old magpie")
        );
        assert_eq!(ops.entries.borrow().len(), 2);
        ops.skip.set("");
        let msg = run(Some(Switch::On)).unwrap();
        assert!(msg.contains("old tray") && msg.contains("background"));
        assert_eq!(ops.entries.borrow().len(), 1);
        ops.write(old, "old serve", Mode::Private).unwrap();
        ops.disabled.set(true);
        assert!(run(None).unwrap().contains("off"));
        assert!(run(Some(Switch::Off)).unwrap().contains("old serve"));
        assert!(ops.entries.borrow().is_empty());
    });
}

#[test]
fn uninstall_refuses_foreground_and_preserves_foreign_handlers() {
    fixture(Os::Linux, |user, ops| {
        let data = user.paths.home.join("share");
        let handler = data.join("applications/moepie.desktop");
        let run = |yes| uninstall::run(user, &data, |_| Ok(yes));
        assert!(run(false).is_err());
        assert_eq!(ops.history(), "probe 0");
        ops.pid.set(Some(99));
        assert!(run(true).unwrap_err().to_string().contains("Quit"));
        assert!(ops.erased.borrow().is_empty());
        assert!(ops.entries.borrow().is_empty());
        ops.write(&handler, "Exec=foreign %u", Mode::Private)
            .unwrap();
        ops.write(&daemon::file(user, "moepie"), "unit", Mode::Private)
            .unwrap();
        ops.pid.set(Some(77));
        assert!(run(true).unwrap().contains("Kept any Library"));
        assert_eq!(ops.entry(&handler), "Exec=foreign %u");
        assert_eq!(
            &*ops.erased.borrow(),
            &[
                user.root.to_owned(),
                user.paths.cache.join("moepie"),
                data.join("magpie")
            ]
        );
        assert!(ops.history().contains("disable --now moepie.service"));
        assert!(uninstall::folders(user, Path::new("../other")).is_err());
        assert!(uninstall::WARNING.contains("NOT be disconnected"));
    });
}

#[cfg(unix)]
#[test]
fn both_startup_methods_prefer_a_stable_link_to_this_binary_only() {
    use std::os::unix::fs::symlink;
    fixture(Os::Linux, |user, ops| {
        let exe = &user.paths.program;
        let bin = exe.parent().unwrap().with_file_name("stable");
        let link = bin.join("moepie");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(exe, b"current").unwrap();
        *ops.search.borrow_mut() =
            Some(std::env::join_paths([Path::new("relative"), &bin]).unwrap());
        fs::write(&link, b"foreign").unwrap();
        let service = daemon::file(user, "moepie");
        daemon::run(user, action("install"), Default::default()).unwrap();
        assert!(!ops.entry(&service).contains("stable/moepie"));
        fs::remove_file(&link).unwrap();
        symlink(exe, &link).unwrap();
        ops.pid.set(Some(77));
        daemon::run(user, action("install"), Default::default()).unwrap();
        assert!(ops.entry(&service).contains("stable/moepie\" serve"));
        autostart::run(user, Some(Switch::On)).unwrap();
        assert!(
            ops.entry(&user.paths.config.join("autostart/moepie.desktop"))
                .contains("stable/moepie\" serve")
        );
    });
}

#[test]
fn login_uses_the_outer_image_only_for_the_mounted_program() {
    fixture(Os::Linux, |u, _| {
        let mut paths = u.paths.clone();
        let image = paths.home.join("gateway.AppImage");
        paths.image = Some(image.clone());
        paths.mount = Some(paths.program.parent().unwrap().to_owned());
        let exe = |p: &Paths| User { paths: p, ..*u }.executable().unwrap().to_owned();
        assert_eq!(exe(&paths), image.to_str().unwrap());
        paths.mount = Some(paths.home.join("another"));
        assert_eq!(exe(&paths), paths.program.to_str().unwrap());
    });
}

#[test]
fn portable_and_platform_specific_locations() {
    for os in [Os::Mac, Os::Windows, Os::Linux] {
        fixture(os, |u, ops| {
            let portable = u.paths.program.parent().unwrap().join("data");
            let user = User {
                root: &portable,
                os,
                ops,
                paths: u.paths,
            };
            assert_eq!(user.logs(), portable.join("logs"));
            assert_eq!(user.cache(), portable.join("cache"));
            assert_eq!(
                uninstall::folders(&user, &u.paths.home).unwrap(),
                vec![portable]
            );
            let path = match os {
                Os::Mac => u.paths.home.join("Library/Logs/moepie"),
                Os::Windows => u.paths.local.join("moepie/logs"),
                _ => u.paths.state.join("moepie"),
            };
            assert_eq!(u.logs(), path);
            let invalid = User {
                root: &u.paths.home,
                os,
                ops,
                paths: u.paths,
            };
            assert!(autostart::run(&invalid, Some(Switch::On)).is_err());
            assert!(ops.history().is_empty());
        });
    }
}

#[test]
fn startup_rejects_incomplete_records_and_preserves_the_mac_bundle() {
    fixture(Os::Linux, |u, ops| {
        let path = u.paths.config.join("autostart/magpie.desktop");
        for text in [
            "Type=Application",
            "Exec=x tray",
            "Type=Application\nExec=  ",
        ] {
            ops.write(&path, text, Mode::Private).unwrap();
            assert!(!autostart::enabled(u).unwrap());
        }
        ops.write(
            &path,
            "Type=Application\nExec=\"old path\" tray",
            Mode::Private,
        )
        .unwrap();
        assert!(
            autostart::run(u, None)
                .unwrap()
                .contains("moepie autostart on")
        );
        assert!(
            autostart::run(u, Some(Switch::On))
                .unwrap()
                .contains("old path")
        );
        assert!(!ops.entries.borrow().contains_key(&path));
    });
    fixture(Os::Mac, |u, ops| {
        let contents = u.paths.home.join("Moepie.app/Contents");
        let mut paths = u.paths.clone();
        paths.program = contents.join("MacOS/moepie");
        let user = User {
            paths: &paths,
            ..*u
        };
        let path = paths
            .home
            .join("Library/LaunchAgents/com.yetone.moepie.plist");
        ops.write(
            &contents.join("Info.plist"),
            "<key>CFBundleIdentifier</key>\n<string>org.example.gateway</string>",
            Mode::Private,
        )
        .unwrap();
        autostart::run(&user, Some(Switch::On)).unwrap();
        let xml = ops.entry(&path);
        assert!(xml.contains("<key>AbandonProcessGroup</key><true/>"));
        assert!(xml.contains("AssociatedBundleIdentifiers") && xml.contains("org.example.gateway"));
        for bad in [
            xml.replace("<key>Label</key>", ""),
            xml.replace("<string>serve</string>", ""),
        ] {
            ops.write(&path, &bad, Mode::Private).unwrap();
            assert!(!autostart::enabled(&user).unwrap());
        }
    });
}

#[test]
fn service_reinstall_checks_env_and_does_not_drop_an_existing_page() {
    fixture(Os::Linux, |u, ops| {
        let path = daemon::file(u, "moepie");
        ops.write(&path, "ExecStart=m serve --web=127.0.0.1:0", Mode::Private)
            .unwrap();
        assert!(daemon::run(u, action("install"), Default::default()).is_err());
        assert!(ops.entry(&path).contains("--web="));
        for (k, v) in [
            ("PATH", "p\nBad=1"),
            ("MAGPIE_TLS_KEY", "orphan"),
            ("MAGPIE_ADDR", "invalid"),
        ] {
            let env = BTreeMap::from([(k.to_owned(), v.to_owned())]);
            assert!(
                daemon::run(u, action("install --no-web"), env).is_err(),
                "{k}"
            );
            assert!(ops.entry(&path).contains("--web="));
        }
        ops.pid.set(Some(77));
        let text = daemon::run(u, action("install --no-web"), Default::default()).unwrap();
        assert!(text.contains("installed"));
        assert!(!ops.entry(&path).contains("--web="));
    });
}

#[test]
fn owned_handler_and_service_errors_are_reported_before_erasure() {
    fixture(Os::Linux, |u, ops| {
        let data = u.paths.home.join("share");
        let path = data.join("applications/moepie.desktop");
        ops.write(
            &path,
            &format!("Exec={} %u", u.paths.program.display()),
            Mode::Private,
        )
        .unwrap();
        ops.write(&daemon::file(u, "moepie"), "unit", Mode::Private)
            .unwrap();
        ops.skip.set("disable --now");
        assert!(uninstall::run(u, &data, |_| Ok(true)).is_err());
        assert!(ops.erased.borrow().is_empty() && ops.entries.borrow().contains_key(&path));
        ops.skip.set("");
        uninstall::run(u, &data, |_| Ok(true)).unwrap();
        assert!(!ops.entries.borrow().contains_key(&path));
        assert!(ops.history().contains("moepie.png") && ops.history().contains("magpie.png"));
    });
}

#[test]
fn log_tail_wait_append_truncate_and_rotation() {
    for (text, n, want) in [
        ("x\ny\n", 1, "y\n"),
        ("x\ny", 1, "y"),
        ("x\n\n", 1, "\n"),
        ("x\n", 0, ""),
        ("", 10, ""),
        ("x\n", 10, "x\n"),
    ] {
        assert_eq!(last(text.as_bytes(), n), want.as_bytes());
    }
    let home = TestSandbox::new();
    let path = home.path("app.log");
    let mut bytes = Vec::new();
    assert!(Tail::start(&path, 10, false, &mut bytes).is_err());
    let mut tail = Tail::start(&path, 10, true, &mut bytes).unwrap();
    fs::write(&path, "a\nb\n").unwrap();
    tail.poll(&path, &mut bytes).unwrap();
    fs::write(&path, "a\nb\nc\n").unwrap();
    tail.poll(&path, &mut bytes).unwrap();
    assert_eq!(bytes, b"a\nb\nc\n");
    fs::write(&path, "c\n").unwrap();
    tail.poll(&path, &mut bytes).unwrap();
    fs::write(&path, "c\nd\n").unwrap();
    fs::rename(&path, home.path("app.old.log")).unwrap();
    fs::write(&path, "end").unwrap();
    tail.poll(&path, &mut bytes).unwrap();
    assert_eq!(&bytes, b"a\nb\nc\nc\nd\nend");
    bytes.clear();
    let _ = Tail::start(&home.path("app.old.log"), 1, false, &mut bytes).unwrap();
    assert_eq!(&bytes, b"d\n");
}
