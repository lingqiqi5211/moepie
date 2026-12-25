use moepie_core::{
    migrate::*,
    providers::{ProviderFile, ProviderStore},
    usage::{Filter, Ledger, Record, SqliteLedger},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    time::Duration,
};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn fixture(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let e = entry.unwrap();
        let dest = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            fixture(&e.path(), &dest)
        } else {
            fs::copy(e.path(), dest).unwrap();
        }
    }
}

fn sandbox(name: &str) -> (tempfile::TempDir, Environment) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let env = Environment {
        home: root.join("home"),
        app_data: root.join("app"),
        beside: root.join("bin"),
        config: root.join("xdg"),
        docker: (name == "docker").then(|| root.join("config")),
    };
    let dest = match name {
        "portable" => env.beside.clone(),
        "docker" => root.into(),
        "old-name" => env.config.clone(),
        _ => env.config.join("moepie"),
    };
    fixture(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../fixtures/legacy")
            .join(name),
        &dest,
    );
    (tmp, env)
}

#[test]
fn select_only_one_tree_and_honor_pointer() {
    for (name, expected) in [
        ("standard", "xdg/moepie"),
        ("portable", "bin/data"),
        ("old-name", "xdg/magpie"),
        ("docker", "config/moepie"),
        ("damaged", "xdg/moepie"),
    ] {
        let (tmp, env) = sandbox(name);
        assert_eq!(env.locate().unwrap(), Some(tmp.path().join(expected)));
    }
    let (_tmp, env) = sandbox("portable");
    let pointer = env.beside.join("moepie-data.json");
    fs::write(&pointer, br#"{"version":1,"mode":"installed"}"#).unwrap();
    assert_eq!(env.locate(), Err(Error::Pointer));
    let standard = env.config.join("moepie");
    fs::create_dir_all(&standard).unwrap();
    fs::write(standard.join("settings.json"), "{}").unwrap();
    assert_eq!(env.locate().unwrap(), Some(standard));
    fs::write(&pointer, "bad").unwrap();
    assert_eq!(env.locate(), Err(Error::Pointer));
    fs::remove_file(&pointer).unwrap();
    assert_eq!(env.locate().unwrap(), Some(env.beside.join("data")));
    fs::write(env.beside.join("moepie-data-migration.json"), "{}").unwrap();
    assert_eq!(env.locate(), Err(Error::Moving));
}

#[test]
fn missing_environment_never_reads_host_defaults() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().to_owned();
    for index in 0..4 {
        for invalid in [PathBuf::new(), PathBuf::from("relative")] {
            let mut paths = [path.clone(), path.clone(), path.clone(), path.clone()];
            paths[index] = invalid;
            let [home, app_data, config, beside] = paths;
            let env = Environment {
                home,
                app_data,
                config,
                beside,
                docker: None,
            };
            assert_eq!(env.locate(), Err(Error::Environment));
        }
    }
    assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
}

#[derive(Default)]
struct Control {
    events: RefCell<Vec<&'static str>>,
    stages: RefCell<Vec<Stage>>,
    bytes: RefCell<Vec<(u64, u64)>>,
    fail_at: Cell<usize>,
    crash: Cell<bool>,
    crash_on_rename: Cell<usize>,
    stopped: Cell<bool>,
    full: Cell<bool>,
    busy: Cell<bool>,
}
impl Control {
    fn job<'a>(&'a self, source: &'a Environment) -> Migration<'a> {
        Migration {
            source,
            host: self,
            progress: self,
            credentials: None,
            steps: &[],
        }
    }
}
impl Host for Control {
    fn available(&self, _: &Path) -> Result<u64> {
        Ok(if self.full.get() { 0 } else { u64::MAX })
    }
    fn startup(&self, _: &Path, v: Version) -> Result<Vec<u8>> {
        Ok(vec![v as u8])
    }
    fn stop(&self, _: &Path, v: Version, saved: &[u8], limit: Duration) -> Result<()> {
        assert_eq!(limit, Duration::from_secs(30));
        assert_eq!(saved, &[v as u8]);
        self.stopped.set(true);
        if self.busy.get() {
            return Err(Error::Busy);
        }
        Ok(())
    }
    fn restore(&self, _: &Path, v: Version, saved: &[u8]) -> Result<()> {
        assert_eq!(saved, &[v as u8]);
        self.stopped.set(v != Version::Legacy);
        Ok(())
    }
}
impl Progress for Control {
    fn stage(&self, s: Stage) {
        self.stages.borrow_mut().push(s)
    }
    fn usage(&self, b: u64, t: u64) {
        self.bytes.borrow_mut().push((b, t))
    }
    fn checkpoint(&self, name: &'static str) -> Result<()> {
        self.events.borrow_mut().push(name);
        if name == "rename.after" && self.crash_on_rename.get() > 0 {
            self.crash_on_rename.set(self.crash_on_rename.get() - 1);
            assert_ne!(self.crash_on_rename.get(), 0, "power loss after rename");
        }
        if self.events.borrow().len() == self.fail_at.get() {
            assert!(!self.crash.get(), "power loss at {name}");
            return Err(Error::Storage);
        }
        Ok(())
    }
}

type Image = BTreeMap<PathBuf, (Option<Vec<u8>>, fs::Permissions)>;
fn image(root: &Path) -> Image {
    let mut paths = vec![PathBuf::new()];
    let mut files = Image::new();
    while let Some(rel) = paths.pop() {
        let path = root.join(&rel);
        let meta = fs::metadata(&path).unwrap();
        if meta.is_dir() {
            for e in fs::read_dir(&path).unwrap() {
                paths.push(rel.join(e.unwrap().file_name()));
            }
        }
        files.insert(
            rel,
            (
                meta.is_file().then(|| fs::read(path).unwrap()),
                meta.permissions(),
            ),
        );
    }
    files
}
fn sibling(root: &Path, name: &str) -> PathBuf {
    fs::read_dir(root.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_string_lossy().starts_with(name))
        .unwrap()
}
fn json(path: PathBuf) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn official_readers_preserve_counts_cost_and_attribution() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let job = c.job(&env);
    let before = image(root.parent().unwrap());
    let preview = job.import_legacy(true).unwrap();
    assert!(
        preview.contains("Providers: 2. Keys: 2. Isolated: 0."),
        "{preview}"
    );
    assert_eq!(image(root.parent().unwrap()), before);
    assert!(c.events.borrow().is_empty());
    let original = fs::read(root.join("usage.jsonl")).unwrap();
    let report = job.import_legacy(false).unwrap();
    assert!(report.contains("recorded cost 0.5 USD"));
    let v2 = root.join("v2");
    let set = ProviderFile::open(&v2.join("providers.json"))
        .unwrap()
        .snapshot();
    assert_eq!(set.providers.len(), 2);
    let east = &set.providers[0];
    assert_eq!(east.id, "east");
    assert_eq!(east.keys.len(), 2);
    assert!(!east.keys[1].enabled);
    assert!(!set.providers[1].enabled);
    let data = json(v2.join("providers.json"));
    let key = &data["providers"][0]["keys"][0];
    assert_eq!(key["models"][0], "m");
    assert_eq!(key["maxConcurrency"], 0);
    assert_eq!(key["proxy"], "direct");
    assert_eq!(
        key["id"],
        json(v2.join("key-ids.json"))["east"]["53eb0d7e56"]
    );
    assert_eq!(json(v2.join("history.json"))["order"][0], "west");
    let db = SqliteLedger::open(&v2).unwrap();
    let totals = db.totals(&Filter::default()).unwrap();
    assert_eq!(
        (
            totals.requests,
            totals.input,
            totals.output,
            totals.cost_usd
        ),
        (2, 22, 9, Some(0.5))
    );
    let row = db.request(1).unwrap().unwrap();
    assert_eq!(key["id"], row.record.provider_key_id);
    db.close().unwrap();
    assert_eq!(fs::read(root.join("usage.jsonl")).unwrap(), original);
    assert!(
        job.import_legacy(false)
            .unwrap()
            .contains("Already upgraded")
    );
    let ops = c.events.borrow();
    let pos = |s| ops.iter().position(|n| *n == s).unwrap();
    assert!(pos("pending.after") < pos("upgraded.before"));
}

#[test]
fn isolate_bad_entries_without_leaking_secrets() {
    for name in ["damaged", "docker", "portable", "old-name", "standard"] {
        let (_tmp, env) = sandbox(name);
        let root = env.locate().unwrap().unwrap();
        let c = Control::default();
        let job = c.job(&env);
        let preview = job.import_legacy(true).unwrap();
        let report = job.import_legacy(false).unwrap();
        let v2 = root.join("v2");
        assert_eq!(
            fs::read_to_string(v2.join("migration.txt")).unwrap(),
            report
        );
        if name == "damaged" {
            assert!(
                report.contains("providers.json.bak")
                    && report.contains("Isolated: 3")
                    && report.contains("1 records, 2 bad lines"),
                "{report}"
            );
            let set = ProviderFile::open(&v2.join("providers.json"))
                .unwrap()
                .snapshot();
            assert!(set.providers.iter().any(|p| p.enabled && p.id == "ok"));
            assert!(
                set.providers
                    .iter()
                    .filter(|p| p.id != "ok")
                    .all(|p| !p.enabled)
            );
            for i in 0..3 {
                assert_eq!(
                    json(v2.join(format!("disabled/{i}.json"))),
                    json(root.join("providers.json.bak"))["providers"][i]
                );
            }
        }
        if name == "docker" {
            assert!(
                report.contains("dropped Vertex") && report.contains("Isolated: 0"),
                "{report}"
            );
            assert!(
                !fs::read_to_string(v2.join("providers.json"))
                    .unwrap()
                    .contains("synthetic-ignored")
            );
        }
        let back = job.rollback().unwrap();
        let error = job.rollback().unwrap_err();
        let output = format!(
            "{preview}{report}{back}{error:?}{error}{:?}{:?}",
            c.events, c.stages
        );
        for secret in ["synthetic-", "53eb0d7e56", "secret=", "example.invalid"] {
            assert!(!output.contains(secret));
        }
    }
}

struct Refresh;
impl Credentials for Refresh {
    fn changes(&self, _: &Path, _: &Path) -> Result<Vec<Credential>> {
        Ok([
            ("logins.json", 6),
            ("plugin-auth.json", 5),
            ("mcp-signins.json", 4),
        ]
        .map(|(file, rev)| Credential {
            relative: file.into(),
            previous_revision: 5,
            current_revision: rev,
            bytes: b"rotated".to_vec(),
        })
        .into())
    }
}
#[test]
fn rollback_adds_only_new_calls_and_fresher_credentials() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let mut job = c.job(&env);
    job.credentials = Some(&Refresh);
    for name in ["logins.json", "plugin-auth.json", "mcp-signins.json"] {
        fs::write(root.join(name), "old").unwrap();
    }
    fs::create_dir(root.join("cache")).unwrap();
    fs::write(root.join("cache/log-v1.bin"), "discard").unwrap();
    job.import_legacy(false).unwrap();
    let snapshot = sibling(&root, "moepie-0.1.x-");
    assert!(!snapshot.join("data/cache").exists());
    let before = image(&snapshot);
    let db = SqliteLedger::open(&root.join("v2")).unwrap();
    let call = Record {
        time: "2026-01-03T00:00:00Z".into(),
        input: 123,
        ..Default::default()
    };
    db.try_append(call.recorded().unwrap()).unwrap();
    db.close().unwrap();
    let log = fs::read_to_string(root.join("usage.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 3);
    assert!(log.contains("123"));
    fs::write(root.join("v2/providers.json"), "changed").unwrap();
    fs::write(root.join("settings.json"), "custom").unwrap();
    let report = job.rollback().unwrap();
    assert!(report.contains("v2/providers.json") && report.contains("settings.json"));
    let moved = sibling(&root, "moepie-0.2.x-");
    assert_eq!(fs::read(moved.join("settings.json")).unwrap(), b"custom");
    assert!(!root.join("settings.json").exists());
    assert!(!root.join("moepie-upgraded.json").exists());
    assert!(!root.join(".moepie-runtime/pending").exists());
    assert_eq!(fs::read_to_string(root.join("usage.jsonl")).unwrap(), log);
    assert_eq!(fs::read(root.join("logins.json")).unwrap(), b"rotated");
    for file in ["plugin-auth.json", "mcp-signins.json"] {
        assert_eq!(fs::read(root.join(file)).unwrap(), b"old");
    }
    assert_eq!(image(&snapshot), before);
    assert!(!c.stopped.get());

    // Exercise both sides of rollback publication, including recovery while
    // the selected data directory is temporarily absent.
    for published in [false, true] {
        let (_tmp, env) = sandbox("portable");
        let root = env.locate().unwrap().unwrap();
        let original = image(&root);
        let c = Control::default();
        let job = c.job(&env);
        job.import_legacy(false).unwrap();
        let upgraded = image(&root);
        c.events.borrow_mut().clear();
        c.crash_on_rename.set(if published { 2 } else { 1 });
        let crash = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.rollback()));
        assert!(crash.is_err());
        assert_eq!(root.exists(), published);
        assert!(job.recover().unwrap());
        assert!(!job.recover().unwrap());
        assert_eq!(image(&root), if published { original } else { upgraded });
        assert_eq!(c.stopped.get(), !published);
    }
}

#[test]
fn preflight_and_stop_fail_closed() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let job = c.job(&env);
    for name in ["settings.json", "caller-keys.json", "providers.json"] {
        let path = root.join(name);
        fs::write(&path, "synthetic-value-one").unwrap();
        let before = image(root.parent().unwrap());
        let err = job.import_legacy(false).unwrap_err();
        assert_eq!(err, Error::Config);
        assert!(!err.to_string().contains("synthetic"));
        assert_eq!(image(root.parent().unwrap()), before);
        fs::remove_file(path).unwrap();
    }
    c.full.set(true);
    assert_eq!(job.import_legacy(false), Err(Error::Space));
    assert!(c.events.borrow().is_empty());
    c.full.set(false);
    c.busy.set(true);
    let before = image(&root);
    assert_eq!(job.import_legacy(false), Err(Error::Busy));
    assert!(!c.stopped.get());
    assert_eq!(image(&root), before);
}

#[test]
fn cli_and_extension_are_transactional() {
    use clap::Parser;
    use moepie_cli::{Cli, migration};
    struct Extension;
    impl Step for Extension {
        fn check(&self, src: &Path) -> Result<u64> {
            assert!(src.join("providers.json").exists());
            Ok(12)
        }
        fn install(&self, src: &Path, v2: &Path) -> Result<()> {
            assert!(src.ends_with("data"));
            fs::write(v2.join("extension"), "ready")?;
            Ok(())
        }
        fn verify(&self, v2: &Path) -> Result<()> {
            assert_eq!(fs::read(v2.join("extension"))?, b"ready");
            Err(Error::Verify)
        }
    }
    let (_tmp, env) = sandbox("standard");
    let c = Control::default();
    let mut job = c.job(&env);
    job.steps = &[&Extension];
    let root = env.locate().unwrap().unwrap();
    let before = image(&root);
    let cli = |args: &[&str]| migration(&Cli::try_parse_from(args).unwrap().command, &job).unwrap();
    assert!(
        cli(&["moepie", "import-legacy", "--check"])
            .unwrap()
            .contains("No changes")
    );
    assert!(c.events.borrow().is_empty());
    assert_eq!(cli(&["moepie", "import-legacy"]), Err(Error::Verify));
    assert!(!c.stopped.get());
    assert_eq!(image(&root), before);
    assert_eq!(cli(&["moepie", "rollback"]), Err(Error::NotUpgraded));
    assert!(Cli::try_parse_from(["moepie", "rollback", "--check"]).is_err());
}

#[test]
fn peer_days_are_not_local_exports_and_large_inputs_show_progress() {
    let (_tmp, env) = sandbox("portable");
    let c = Control::default();
    let root = env.locate().unwrap().unwrap();
    let job = c.job(&env);
    fs::write(root.join("usage-computer.json"), r#"{"id":"12345678"}"#).unwrap();
    for id in ["12345678", "abcdef01"] {
        let dir = root.join("usage-others").join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("2026-01-02.json"),
            r#"{"calls":[{"t":"2026-01-02T00:00:00Z","in":77,"cost":0.25},null]}"#,
        )
        .unwrap();
    }
    let report = job.import_legacy(false).unwrap();
    assert!(report.contains("1 records, 1 bad lines"), "{report}");
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    assert_eq!(
        ledger.request(1).unwrap().unwrap().record.computer,
        "abcdef01"
    );
    ledger.close().unwrap();
    assert!(fs::read(root.join("usage.jsonl")).unwrap().is_empty());
    job.rollback().unwrap();
    assert!(!root.join("usage.jsonl").exists());
    fs::write(
        root.join("settings.json"),
        r#"{"usageCleared":[{"at":0},{"at":1767312000000}]}"#,
    )
    .unwrap();
    let line = format!(
        "{{\"t\":\"2026-01-02T00:00:00Z\",\"in\":5,\"extra\":\"{}\"}}\n",
        "a".repeat(1024)
    );
    let text = line.repeat(2049);
    let total = text.len() as u64;
    fs::write(root.join("usage.jsonl"), text.trim_end()).unwrap();
    let report = job.import_legacy(false).unwrap();
    assert!(report.contains("2050 records") && report.contains("Input 10322"));
    assert!(
        c.bytes
            .borrow()
            .iter()
            .any(|(b, t)| *b > 1024 * 1024 && *b < *t)
    );
    assert_eq!(c.bytes.borrow().last(), Some(&(total - 1, total - 1)));
    let db = SqliteLedger::open(&root.join("v2")).unwrap();
    assert_eq!(db.totals(&Filter::default()).unwrap().requests, 0);
    let call = Record {
        time: "2026-01-03T00:00:00Z".into(),
        ..Default::default()
    };
    db.try_append(call.recorded().unwrap()).unwrap();
    db.close().unwrap();
    job.rollback().unwrap();
    assert_eq!(
        fs::read_to_string(root.join("usage.jsonl"))
            .unwrap()
            .lines()
            .count(),
        2050
    );
}

#[test]
fn reject_links_contention_and_changed_snapshot() {
    let (_tmp, env) = sandbox("standard");
    let c = Control::default();
    let root = env.locate().unwrap().unwrap();
    let job = c.job(&env);
    #[cfg(unix)]
    {
        let path = root.join("linked");
        std::os::unix::fs::symlink(root.join("providers.json"), &path).unwrap();
        assert_eq!(job.import_legacy(false), Err(Error::Conflict));
        fs::remove_file(path).unwrap();
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(root.join("providers.json"))
            .unwrap();
        assert_eq!(job.import_legacy(false), Err(Error::Storage));
        drop(held);
    }
    let dir = root.join(".moepie-runtime");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("gate"), b"").unwrap();
    let lease =
        moepie_core::fs_store::FileLock::take(&dir.join("run-test"), Duration::ZERO).unwrap();
    assert_eq!(job.import_legacy(false), Err(Error::Busy));
    drop(lease);
    job.import_legacy(false).unwrap();
    let snapshot = sibling(&root, "moepie-0.1.x-");
    let startup = snapshot.join("startup.json");
    let original = fs::read(&startup).unwrap();
    fs::write(&startup, "[]").unwrap();
    let boundary = c.events.borrow().len();
    assert_eq!(job.rollback(), Err(Error::Verify));
    assert_eq!(c.events.borrow().len(), boundary);
    fs::write(startup, original).unwrap();
    fs::write(snapshot.join("data/providers.json"), "modified").unwrap();
    assert_eq!(job.rollback(), Err(Error::Verify));
    assert!(root.join("moepie-upgraded.json").exists());
}

#[test]
fn unicode_readonly_long_paths_and_failed_rollback() {
    let (_tmp, env) = sandbox("standard");
    let c = Control::default();
    let root = env.locate().unwrap().unwrap();
    let job = c.job(&env);
    let deep = root
        .join("测试-目录")
        .join("abcde".repeat(32))
        .join("abcdefgh".repeat(16));
    fs::create_dir_all(&deep).unwrap();
    let keep = deep.join("只读");
    fs::write(&keep, "original").unwrap();
    let mut perms = fs::metadata(&keep).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&keep, perms).unwrap();
    let before = image(&root);
    job.import_legacy(false).unwrap();
    let log = root.join("usage.jsonl");
    let bytes = fs::read(&log).unwrap();
    fs::write(&log, "broken").unwrap();
    assert_eq!(job.rollback(), Err(Error::Conflict));
    assert!(root.join("v2").exists());
    assert!(root.join("moepie-upgraded.json").exists());
    fs::write(log, bytes).unwrap();
    job.rollback().unwrap();
    assert_eq!(image(&root), before);
}

#[test]
fn attribution_respects_renames_and_reused_ids() {
    use moepie_core::usage::UsageNames;
    let (_tmp, env) = sandbox("standard");
    let c = Control::default();
    let root = env.locate().unwrap().unwrap();
    let mut doc = json(root.join("providers.json"));
    doc["providers"][0]["was"] = serde_json::json!(["earlier"]);
    doc["providers"][0]["gave"] = serde_json::json!([{"id":"west","until":"2025-06-01T00:00:00Z"}]);
    doc["deleted"] = serde_json::json!([{"id":"east","at":"2025-06-01T00:00:00Z","into":"west","mergedAt":"2025-07-01T00:00:00Z"}]);
    fs::write(root.join("providers.json"), doc.to_string()).unwrap();
    let log = root.join("usage.jsonl");
    let data = fs::read_to_string(&log).unwrap().replace("east", "earlier");
    fs::write(log, data).unwrap();
    c.job(&env).import_legacy(false).unwrap();
    let v2 = root.join("v2");
    let names = Attribution::open(&v2).unwrap();
    let old = "2025-05-31T23:59:59Z".parse().unwrap();
    let now = "2025-06-01T00:00:00Z".parse().unwrap();
    assert_eq!(names.owner("west", old), "east");
    assert_eq!(names.owner("east", old), "east~20250601T000000");
    assert_eq!(names.provider("east", old), "west");
    assert_eq!(names.owner("west", now), "west");
    assert_eq!(names.owner("earlier", now), "east");
    let ledger = SqliteLedger::open(&v2).unwrap();
    let row = ledger.request(1).unwrap().unwrap();
    assert_eq!(row.record.provider, "earlier");
    assert_eq!(
        row.record.provider_key_id,
        json(v2.join("key-ids.json"))["east"]["53eb0d7e56"]
    );
    ledger.close().unwrap();
}

#[test]
fn restart_at_each_storage_boundary() {
    for sample in ["damaged", "portable"] {
        let (_tmp, env) = sandbox(sample);
        let c = Control::default();
        c.job(&env).import_legacy(false).unwrap();
        let events = c.events.into_inner();
        assert!(events.len() > 40);
        eprintln!("{sample}: {} checkpoints", events.len());
        for (index, op) in events.iter().enumerate() {
            let (_tmp, env) = sandbox(sample);
            let root = env.locate().unwrap().unwrap();
            let before = image(&root);
            let c = Control::default();
            c.fail_at.set(index + 1);
            c.crash.set(true);
            let job = c.job(&env);
            let crashed =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.import_legacy(false)));
            assert!(crashed.is_err(), "missed {index}: {op}");
            assert_eq!(c.events.borrow().last(), Some(op));
            c.fail_at.set(0);
            job.recover().unwrap();
            assert!(!job.recover().unwrap());
            assert!(!c.stopped.get());
            assert_eq!(before, image(&root), "{op} at {index}");
            assert!(!fs::read_dir(root.parent().unwrap()).unwrap().any(|e| {
                e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("moepie-work-")
            }));
        }
    }
}
