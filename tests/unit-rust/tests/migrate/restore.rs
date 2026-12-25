use super::*;

pub(super) fn late_gate(c: &Control, env: &Environment) {
    let runtime = env.locate().unwrap().unwrap().join(".moepie-runtime");
    *c.hook.borrow_mut() = Some((
        "startup.disable",
        Box::new(move || {
            fs::create_dir(&runtime).unwrap();
            fs::write(runtime.join("gate"), b"").unwrap();
        }),
    ));
}

#[test]
fn late_gate_survives_interrupted_stop_and_snapshot() {
    let (_tmp, env) = sandbox("standard");
    let probe = Control::default();
    late_gate(&probe, &env);
    probe.job(&env).import_legacy(false).unwrap();
    let events = probe.events.borrow();
    let c = Control::default();
    let start = events
        .iter()
        .position(|&s| s == "startup.disabled")
        .unwrap();
    let end = events.iter().position(|&s| s == "copy.partial").unwrap();
    let mut lost = Vec::new();
    for i in start..=end {
        let (tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        assert!(run(tmp.path(), "late-gate", i + 1));
        let job = c.job(&env);
        assert_eq!(job.recover(), Ok(true));
        if fs::read(root.join(".moepie-runtime/gate")).ok().as_deref() != Some(b"") {
            lost.push(events[i]);
        }
        assert!(!root.join("v2").exists());
    }
    assert_eq!(lost, Vec::<&str>::new());
}

#[test]
fn late_gate_survives_interrupted_gate_acquisition_without_leaving_our_own() {
    let (_tmp, env) = sandbox("standard");
    let probe = Control::default();
    probe.job(&env).import_legacy(false).unwrap();
    let at = 1 + probe
        .events
        .borrow()
        .iter()
        .position(|&e| e == "gate.locked")
        .unwrap();
    let (tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let before = image(&root);
    assert!(run(tmp.path(), "import", at));
    assert!(root.join(".moepie-runtime/gate").exists());
    assert!(Control::default().job(&env).recover().unwrap());
    assert_eq!(image(&root), before);
}

#[test]
fn late_gate_survives_a_refused_stop_with_only_the_directory() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let dir = root.join(".moepie-runtime");
    let c = Control::default();
    *c.hook.borrow_mut() = Some((
        "startup.disable",
        Box::new(move || fs::create_dir(dir).unwrap()),
    ));
    c.busy.set(true);
    assert_eq!(c.job(&env).import_legacy(false), Err(Error::Busy));
    assert_eq!(
        fs::read_dir(root.join(".moepie-runtime")).unwrap().count(),
        0
    );
}

#[test]
fn late_gate_survives_a_refused_stop() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    late_gate(&c, &env);
    c.busy.set(true);
    assert_eq!(c.job(&env).import_legacy(false), Err(Error::Busy));
    assert_eq!(fs::read(root.join(".moepie-runtime/gate")).unwrap(), b"");
    finished(&c, &root);
}

#[test]
fn redirected_runtime_or_gate_is_rejected_before_stopping() {
    for name in [".moepie-runtime", ".moepie-runtime/gate"] {
        let (tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), "untouched").unwrap();
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        link(&outside, &path);
        let c = Control::default();
        assert_eq!(c.job(&env).import_legacy(false), Err(Error::Conflict));
        assert!(!c.events.borrow().contains(&"startup.disable"), "{name}");
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"untouched");
        assert!(fs::read_link(path).is_ok());
        finished(&c, &root);
    }
}

fn protect(path: &Path) -> fs::Permissions {
    let old = fs::metadata(path).unwrap().permissions();
    let mut mode = old.clone();
    #[cfg(unix)]
    std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o400);
    #[cfg(windows)]
    mode.set_readonly(true);
    fs::set_permissions(path, mode).unwrap();
    old
}

#[test]
fn readonly_log_keeps_its_mode_and_the_appended_calls() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let log = root.join("usage.jsonl");
    let writable = protect(&log);
    let mode = fs::metadata(&log).unwrap().permissions();
    let c = Control::default();
    let job = c.job(&env);
    job.import_legacy(false).unwrap();
    let snapshot = sibling(&root, "moepie-0.1.x-");
    let before = image(&snapshot);
    fs::set_permissions(&log, writable).unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(ROW.as_bytes())
        .unwrap();
    let expected = fs::read(&log).unwrap();
    assert!(expected.ends_with(ROW.as_bytes()));
    let report = job.rollback().unwrap();
    assert!(report.contains(&format!("Usage bytes carried back: {}.", ROW.len())));
    assert_eq!(fs::read(&log).unwrap(), expected);
    assert_eq!(fs::metadata(&log).unwrap().permissions(), mode);
    assert_eq!(image(&snapshot), before);
}

const SIGN_INS: [&str; 3] = ["logins.json", "plugin-auth.json", "mcp-signins.json"];
struct Rotate;
impl Credentials for Rotate {
    fn changes(&self, _: &Path, _: &Path) -> Result<Vec<Credential>> {
        Ok(SIGN_INS
            .map(|name| Credential {
                relative: name.into(),
                previous_revision: 1,
                current_revision: 2,
                bytes: format!("new {name}").into_bytes(),
            })
            .into())
    }
}

#[test]
fn readonly_sign_ins_can_also_be_new_files() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let mut job = c.job(&env);
    job.credentials = Some(&Rotate);
    job.import_legacy(false).unwrap();
    for name in SIGN_INS {
        assert!(!root.join(name).exists());
    }
    let report = job.rollback().unwrap();
    assert!(report.contains("Newer credential files: 3."));
    for name in SIGN_INS {
        let path = root.join(name);
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("new {name}"));
        let mode = fs::metadata(path).unwrap().permissions();
        assert!(!mode.readonly());
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
            0o600
        );
    }
}

#[test]
fn readonly_sign_ins_rotate_privately() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let mut job = c.job(&env);
    job.credentials = Some(&Rotate);
    for name in SIGN_INS {
        fs::write(root.join(name), b"old").unwrap();
        protect(&root.join(name));
    }
    job.import_legacy(false).unwrap();
    let snapshot = sibling(&root, "moepie-0.1.x-");
    let before = image(&snapshot);
    let report = job.rollback().unwrap();
    assert!(report.contains("Newer credential files: 3."));
    for name in SIGN_INS {
        assert_eq!(
            fs::read_to_string(root.join(name)).unwrap(),
            format!("new {name}")
        );
        assert!(
            fs::metadata(root.join(name))
                .unwrap()
                .permissions()
                .readonly()
        );
    }
    assert_eq!(image(&snapshot), before);
}
