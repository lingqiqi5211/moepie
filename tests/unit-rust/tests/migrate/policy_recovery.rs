use super::*;
use std::{path::PathBuf, process::Command};

const SAMPLES: [&str; 5] = ["standard", "portable", "old-name", "docker", "damaged"];
fn setup(kind: &str) -> (tempfile::TempDir, Environment, PathBuf) {
    let (tmp, env) = sandbox(kind);
    let root = env.locate().unwrap().unwrap();
    sample(&root);
    if kind == "damaged" {
        for file in ["settings.json", "providers.json", "caller-keys.json"] {
            fs::copy(root.join(file), root.join(format!("{file}.bak"))).unwrap();
            fs::write(root.join(file), "damaged").unwrap();
        }
    }
    (tmp, env, root)
}
#[test]
fn interrupt() {
    let Some(base) = std::env::var_os("POLICY_FAULT_DIR") else {
        return;
    };
    let base = PathBuf::from(base);
    assert!(base.is_absolute() && base.join("synthetic-t18").is_file());
    let env = Environment {
        home: base.join("home"),
        app_data: base.join("app"),
        beside: base.join("bin"),
        config: base.join("xdg"),
        docker: base.join("config").is_dir().then(|| base.join("config")),
    };
    let c = Control::default();
    c.crash.set(true);
    c.fail_at.set(
        std::env::var("POLICY_FAULT_INDEX")
            .unwrap()
            .parse()
            .unwrap(),
    );
    standard(&c, &env).import_legacy(false).unwrap();
}
fn stop(tmp: &Path, index: usize) {
    fs::write(tmp.join("synthetic-t18"), []).unwrap();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["recovery::interrupt", "--exact", "--test-threads=1"])
        .env("POLICY_FAULT_DIR", tmp)
        .env("POLICY_FAULT_INDEX", index.to_string())
        .output()
        .unwrap();
    assert_eq!(
        child.status.code(),
        Some(CRASHED),
        "{index}: {}",
        String::from_utf8_lossy(&child.stdout)
    );
}
#[test]
fn original_bytes_after_power_loss() {
    for kind in SAMPLES {
        let (_tmp, env, root) = setup(kind);
        let c = Control::default();
        standard(&c, &env).import_legacy(false).unwrap();
        let runtime = Runtime::open(&root, Arc::new(Fixed)).unwrap();
        assert_eq!(runtime.pin().generation.settings.port, 5200);
        assert!(keyring(&root).check("synthetic-owner", Fixed.now()).is_ok());
        assert!(runtime.pin().generation.groups.find("group/main").is_some());
        let events = c.events.into_inner();
        let mut partial = 0;
        for (i, event) in events.iter().enumerate() {
            if *event == "file.partial" {
                partial += 1;
            }
            // Cover all store writes in the damaged tree, plus every upgrade
            // phase in all five layouts. 8a also cuts every filesystem call.
            if !(matches!(
                *event,
                "startup.disabled"
                    | "copy.partial"
                    | "ledger.before_commit"
                    | "verify.extensions"
                    | "pending.after"
                    | "upgraded.after"
                    | "commit.before"
            ) || *event == "file.partial" && kind == "damaged")
            {
                continue;
            }
            let (tmp, env, root) = setup(kind);
            let before = image(&root);
            stop(tmp.path(), i + 1);
            let c = Control::default();
            let job = standard(&c, &env);
            assert!(job.recover().unwrap(), "{kind}/{event}");
            assert_eq!(after_recovery(&root, &before), before, "{kind}/{event}");
        }
        assert!(partial >= 10);
        for event in [
            "startup.disabled",
            "copy.partial",
            "ledger.before_commit",
            "verify.extensions",
            "pending.after",
            "upgraded.after",
            "commit.before",
        ] {
            assert!(events.contains(&event), "{event}");
        }
    }
}
#[test]
fn supplement_requires_both_locks_and_rechecks_the_receipt() {
    use moepie_core::fs_store::FileLock;
    use std::time::Duration;
    let (_tmp, env, root) = setup("standard");
    Control::default().job(&env).import_legacy(false).unwrap();
    let c = Control::default();
    let job = standard(&c, &env);
    for path in [
        root.with_file_name("moepie.moepie-upgrade.lock"),
        root.join(".moepie-runtime/gate"),
    ] {
        let _held = FileLock::take(&path, Duration::ZERO).unwrap();
        assert!(job.import_legacy(true).unwrap().contains("earlier"));
        assert_eq!(job.import_legacy(false), Err(Error::Busy));
        assert!(!root.join("v2/gateway-keys.json").exists());
    }
    let receipt = root.join("v2/migration.json");
    *c.hook.borrow_mut() = Some((
        "gate.locked",
        Box::new(move || {
            let mut saved = json(receipt.clone());
            saved["policy"] = json!({"v2/groups.json":"already-imported"});
            fs::write(receipt, saved.to_string()).unwrap();
        }),
    ));
    assert!(job.import_legacy(false).unwrap().contains("Already"));
    assert!(!root.join("v2/gateway-keys.json").exists());
}

#[test]
fn supplement_restarts_without_replacing_edited_files() {
    let prepare = || {
        let (tmp, env, root) = setup("standard");
        Control::default().job(&env).import_legacy(false).unwrap();
        moepie_core::routes::groups::GroupFile::create(&root.join("v2/groups.json")).unwrap();
        (tmp, env, root)
    };
    let (_tmp, env, _root) = prepare();
    let c = Control::default();
    standard(&c, &env).import_legacy(false).unwrap();
    let events = c.events.into_inner();
    for (i, event) in events.iter().enumerate() {
        if *event != "atomic.after" {
            continue;
        }
        let (tmp, env, root) = prepare();
        let edited = fs::read(root.join("v2/groups.json")).unwrap();
        stop(tmp.path(), i + 1);
        let c = Control::default();
        let job = standard(&c, &env);
        job.import_legacy(false).unwrap();
        assert_eq!(fs::read(root.join("v2/groups.json")).unwrap(), edited);
        assert!(keyring(&root).check("synthetic-child", Fixed.now()).is_ok());
        assert_eq!(
            Runtime::open(&root, Arc::new(Fixed))
                .unwrap()
                .pin()
                .generation
                .settings
                .port,
            5200
        );
    }
    assert!(events.iter().filter(|e| **e == "atomic.after").count() >= 4);
}
