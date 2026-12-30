//! Interruptions, writers that were not expected and what must come back.
use moepie_core::{
    migrate::*,
    usage::{Record, SqliteLedger},
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime},
};

#[path = "migrate/restore.rs"]
mod restore;
#[path = "migrate/snapshots.rs"]
mod snapshots;
#[path = "migrate/support.rs"]
mod support;
use support::*;

const ROW: &str = "{\"t\":\"2026-01-04T00:00:00Z\",\"in\":41}\n";

fn environment(base: &Path) -> Environment {
    Environment {
        home: base.join("home"),
        app_data: base.join("app"),
        beside: base.join("bin"),
        config: base.join("xdg"),
        docker: None,
    }
}

/// Runs only as a process of its own, started by `run`. It ends without
/// unwinding at the chosen storage boundary.
#[test]
fn child() {
    let Ok(order) = std::env::var("MIGRATE_FAULT") else {
        return;
    };
    let base = std::env::var_os("MIGRATE_BASE").map(PathBuf::from).unwrap();
    let env = environment(&base);
    let (action, at) = order.split_once(' ').unwrap();
    let login = base.join("login");
    let c = Control {
        login: login.is_dir().then_some(login),
        ..Default::default()
    };
    c.fail_at.set(at.parse().unwrap());
    c.crash.set(true);
    let job = c.job(&env);
    match action {
        "late-gate" => {
            restore::late_gate(&c, &env);
            drop(job.import_legacy(false).unwrap());
        }
        "import" => drop(job.import_legacy(false).unwrap()),
        "rollback" => drop(job.rollback().unwrap()),
        _ => drop(job.recover().unwrap()),
    }
}

/// Whether the child was cut off. It must otherwise finish normally.
fn run(base: &Path, action: &str, at: usize) -> bool {
    // Only the exit status carries the fault result. Let the child report a
    // panic directly. Reading both pipes can fail in iDroid before we wait.
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["child", "--exact", "--test-threads=1", "--nocapture"])
        .env("MIGRATE_FAULT", format!("{action} {at}"))
        .env("MIGRATE_BASE", base)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .unwrap();
    match status.code() {
        Some(CRASHED) => true,
        Some(0) => false,
        _ => panic!("{action} {at}: {status}"),
    }
}

fn each(count: usize, check: impl Fn(usize) + Sync) {
    let next = std::sync::atomic::AtomicUsize::new(1);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if at > count {
                        break;
                    }
                    check(at);
                }
            });
        }
    });
}

fn transaction_files_removed(root: &Path) {
    let job_files = ["moepie-work-", ".moepie-upgrade.json"];
    for entry in fs::read_dir(root.parent().unwrap()).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        assert!(!job_files.iter().any(|part| name.contains(part)), "{name}");
    }
}

fn finished(c: &Control, root: &Path) {
    transaction_files_removed(root);
    assert!(!c.stopped.get());
}

/// Folder, empty folder, read-only and Unicode names, runtime files and calls
/// beside the usual fixture.
fn filled(sample: &str) -> (tempfile::TempDir, Environment, PathBuf) {
    let (tmp, env) = sandbox(sample);
    let root = env.locate().unwrap().unwrap();
    fs::create_dir_all(root.join("library/空/empty")).unwrap();
    fs::create_dir(root.join(".moepie-runtime")).unwrap();
    fs::write(root.join(".moepie-runtime/run-stale"), "").unwrap();
    let locked = root.join("library/只读.md");
    fs::write(&locked, "keep").unwrap();
    let mut mode = fs::metadata(&locked).unwrap().permissions();
    mode.set_readonly(true);
    fs::set_permissions(locked, mode).unwrap();
    (tmp, env, root)
}

#[test]
fn killed_upgrade_leaves_the_original_folder() {
    let (_tmp, env, _root) = filled("damaged");
    let c = Control::default();
    c.job(&env).import_legacy(false).unwrap();
    let events = c.events.into_inner();
    assert!(events.len() > 100, "{}", events.len());
    for part in [
        "file.partial",
        "copy.partial",
        "ledger.before_commit",
        "rename.after",
        "pending.after",
        "upgraded.after",
        "commit.before",
    ] {
        assert!(events.contains(&part), "{part}");
    }
    each(events.len(), |at| {
        let op = events[at - 1];
        let (tmp, env, root) = filled("damaged");
        let before = image(&root);
        assert!(run(tmp.path(), "import", at), "missed {at}: {op}");
        let c = Control::default();
        let job = c.job(&env);
        // Removing the record is the commit. Only its last boundary is later.
        if at == events.len() {
            assert!(!job.recover().unwrap());
            assert!(job.import_legacy(false).unwrap().contains("Already"));
            job.rollback().unwrap();
        } else {
            // Locked, or cut off before anything was written: nothing to undo.
            let undone = job.recover().unwrap();
            assert!(undone || at <= 2, "{at}: {op}");
        }
        assert!(!job.recover().unwrap());
        finished(&c, &root);
        assert_eq!(before, after_recovery(&root, &before), "{op} at {at}");
    });
}

#[test]
fn killed_retired_publication_recovers_fresh_and_current_roots() {
    for current in [false, true] {
        let prepare = || {
            let (tmp, env, root) = filled("portable");
            if current {
                Control::default().job(&env).import_legacy(false).unwrap();
            }
            fs::create_dir_all(root.join("grok/fixture")).unwrap();
            fs::write(
                root.join("grok/fixture/auth.json"),
                r#"{"xai":{"key":"fake-grok","email":"person@example.invalid"}}"#,
            )
            .unwrap();
            fs::write(
                root.join("logins.json"),
                r#"[{"agent":"grok","home":"grok/fixture","user":"person@example.invalid","on":true}]"#,
            )
            .unwrap();
            fs::write(root.join("plugins.json"), r#"{"plugins":[]}"#).unwrap();
            fs::write(root.join("plugin-auth.json"), "{}\n").unwrap();
            (tmp, env, root)
        };
        let (_tmp, env, _) = prepare();
        let c = Control::default();
        c.job(&env).import_legacy(false).unwrap();
        let events = c.events.into_inner();
        let boundaries: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, op)| op.starts_with("retired."))
            .collect();
        assert_eq!(boundaries.len(), 10, "{boundaries:?}");
        for (i, op) in boundaries {
            let (tmp, env, root) = prepare();
            let before = image(&root);
            assert!(run(tmp.path(), "import", i + 1), "{current}: {op}");
            let c = Control::default();
            let job = c.job(&env);
            assert!(job.recover().unwrap(), "{current}: {op}");
            assert!(!job.recover().unwrap());
            transaction_files_removed(&root);
            assert_eq!(c.stopped.get(), current, "{current}: {op}");
            assert_eq!(before, after_recovery(&root, &before), "{current}: {op}");
        }
    }
}

#[test]
fn failed_writes_undo_themselves() {
    let (_tmp, env, _root) = filled("portable");
    let c = Control::default();
    c.job(&env).import_legacy(false).unwrap();
    let events = c.events.into_inner();
    let samples: Vec<_> = events.iter().enumerate().collect();
    for (index, op) in &samples[..samples.len() - 1] {
        let (_tmp, env, root) = filled("portable");
        let before = image(&root);
        let c = Control::default();
        c.fail_at.set(index + 1);
        assert!(c.job(&env).import_legacy(false).is_err(), "{op} at {index}");
        finished(&c, &root);
        assert_eq!(before, after_recovery(&root, &before), "{op} at {index}");
    }
}

#[test]
fn killed_recovery_can_be_repeated() {
    let (tmp, env, _root) = filled("portable");
    let c = Control::default();
    c.job(&env).import_legacy(false).unwrap();
    let last = c.events.borrow().len() - 2;
    drop((tmp, env));
    // Everything is published at that point, so recovery has the most to do.
    let (tmp, env, _root) = filled("portable");
    assert!(run(tmp.path(), "import", last));
    let c = Control::default();
    assert!(c.job(&env).recover().unwrap());
    let undo = c.events.into_inner();
    assert!(undo.len() > 8, "{undo:?}");
    each(undo.len(), |at| {
        let (tmp, env, root) = filled("portable");
        let before = image(&root);
        assert!(run(tmp.path(), "import", last));
        assert!(run(tmp.path(), "recover", at), "{at}");
        let c = Control::default();
        c.job(&env).recover().unwrap();
        finished(&c, &root);
        assert_eq!(
            before,
            after_recovery(&root, &before),
            "{} at {at}",
            undo[at - 1]
        );
    });
}

#[test]
fn killed_rollback_ends_on_one_side_with_every_call() {
    let prepare = || {
        let (tmp, env, root) = filled("standard");
        let mut expected = image(&root);
        let c = Control::default();
        c.job(&env).import_legacy(false).unwrap();
        append(&root);
        let log = PathBuf::from("usage.jsonl");
        expected.get_mut(&log).unwrap().0 = Some(fs::read(root.join(&log)).unwrap());
        (tmp, env, root, expected)
    };
    let (_tmp, env, root, expected) = prepare();
    let c = Control::default();
    c.job(&env).rollback().unwrap();
    assert_eq!(image(&root), expected);
    let events = c.events.into_inner();
    assert!(events.len() > 45, "{}", events.len());
    each(events.len(), |at| {
        let op = events[at - 1];
        let (tmp, env, root, expected) = prepare();
        assert!(run(tmp.path(), "rollback", at), "missed {at}: {op}");
        let c = Control::default();
        let job = c.job(&env);
        let recovered = job.recover().unwrap();
        assert!(!job.recover().unwrap());
        if root.join("moepie-upgraded.json").exists() {
            assert!(root.join("v2/usage.sqlite3").exists(), "{op} at {at}");
            assert_eq!(c.stopped.get(), recovered);
            job.rollback().unwrap();
        }
        finished(&c, &root);
        assert_eq!(expected, image(&root), "{op} at {at}");
    });
}

fn append(root: &Path) {
    let db = SqliteLedger::open(&root.join("v2")).unwrap();
    let call = Record {
        time: "2026-01-03T00:00:00Z".into(),
        input: 123,
        ..Default::default()
    };
    db.try_append(call.recorded().unwrap()).unwrap();
    db.close().unwrap();
}

#[test]
fn old_version_opened_after_an_interruption_loses_nothing() {
    let (tmp, env) = sandbox("portable");
    let c = Control::default();
    let root = env.locate().unwrap().unwrap();
    c.job(&env).import_legacy(false).unwrap();
    let events = c.events.into_inner();
    let at = 1 + events.iter().position(|e| *e == "pending.before").unwrap();
    drop(tmp);
    let (tmp, env) = sandbox("portable");
    assert_eq!(env.locate().unwrap().unwrap().file_name(), root.file_name());
    let root = env.locate().unwrap().unwrap();
    assert!(run(tmp.path(), "import", at));
    // The log is there and linked already. 0.1.x adds its own calls to it and
    // leaves a lease in the folder that the upgrade had made.
    fs::write(root.join("usage.jsonl"), ROW).unwrap();
    fs::write(root.join(".moepie-runtime/run-old"), "").unwrap();
    let c = Control::default();
    assert!(c.job(&env).recover().unwrap());
    assert!(!c.job(&env).recover().unwrap());
    assert_eq!(fs::read_to_string(root.join("usage.jsonl")).unwrap(), ROW);
    assert!(!root.join("v2").exists());
    let report = c.job(&env).import_legacy(false).unwrap();
    assert!(report.contains("1 records"), "{report}");
}

struct Late(&'static str);
impl Step for Late {
    fn check(&self, _: &Path) -> Result<u64> {
        Ok(0)
    }
    fn install(&self, _: &Path, _: &Path) -> Result<()> {
        Ok(())
    }
    fn verify(&self, v2: &Path) -> Result<()> {
        fs::write(v2.with_file_name(self.0), ROW)?;
        Ok(())
    }
}

#[test]
fn writes_during_the_upgrade_cancel_it_and_stay() {
    for name in ["usage.jsonl", "settings.json"] {
        let (_tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        let c = Control::default();
        let mut job = c.job(&env);
        let late = Late(name);
        let steps: [&dyn Step; 1] = [&late];
        job.steps = &steps;
        assert_eq!(job.import_legacy(false), Err(Error::Busy), "{name}");
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), ROW);
        assert!(!root.join("v2").exists() && !root.join("moepie-upgraded.json").exists());
        finished(&c, &root);
    }
}

#[test]
fn first_calls_written_beside_the_new_log_cancel_the_upgrade() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let log = root.join("usage.jsonl");
    assert!(!log.exists());
    let c = Control::default();
    let late = log.clone();
    let write = move || {
        let mut file = fs::OpenOptions::new().append(true).open(late).unwrap();
        file.write_all(ROW.as_bytes()).unwrap();
    };
    *c.hook.borrow_mut() = Some(("export.linked", Box::new(write)));
    let job = c.job(&env);
    assert_eq!(job.import_legacy(false), Err(Error::Busy));
    assert_eq!(fs::read_to_string(&log).unwrap(), ROW);
    assert!(!root.join("v2").exists() && !root.join("moepie-upgraded.json").exists());
    finished(&c, &root);
    assert!(job.import_legacy(false).unwrap().contains("1 records"));
}

#[test]
fn calls_missing_from_the_public_log_still_go_back() {
    let (_tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let c = Control::default();
    let job = c.job(&env);
    job.import_legacy(false).unwrap();
    append(&root);
    let log = root.join("usage.jsonl");
    let whole = fs::read(&log).unwrap();
    // Killed between the database commit and the export, part of the way in.
    let cut = fs::read(sibling(&root, "moepie-0.1.x-").join("data/usage.jsonl")).unwrap();
    fs::write(&log, &whole[..cut.len() + 9]).unwrap();
    // The notice an old version shows names this file. Deleting it by hand
    // must not close the way back.
    fs::remove_file(root.join(".moepie-runtime/pending")).unwrap();
    // 0.2.0 registers like any other writer.
    let lease = moepie_core::fs_store::FileLock::take(
        &root.join(".moepie-runtime/run-test"),
        Duration::ZERO,
    )
    .unwrap();
    assert_eq!(job.rollback(), Err(Error::Busy));
    drop(lease);
    job.rollback().unwrap();
    assert_eq!(fs::read(&log).unwrap(), whole);

    // A tool saved the public log as a new file. Later calls reach only the
    // ledger's name for it.
    job.import_legacy(false).unwrap();
    fs::remove_file(&log).unwrap();
    fs::write(&log, &whole).unwrap();
    append(&root);
    let latest = fs::read(root.join("v2/usage.jsonl")).unwrap();
    assert!(latest.len() > whole.len());
    job.rollback().unwrap();
    assert_eq!(fs::read(&log).unwrap(), latest);

    // An old build that knows no guard may append directly. Its rows stay and
    // no exported call is repeated.
    job.import_legacy(false).unwrap();
    append(&root);
    let mut bytes = fs::read(&log).unwrap();
    bytes.extend_from_slice(ROW.as_bytes());
    fs::write(&log, &bytes).unwrap();
    append(&root);
    let text = fs::read_to_string(&log).unwrap();
    assert!(text.as_bytes().starts_with(&bytes));
    assert_eq!(text.lines().count(), 7);
    assert_eq!(text.matches(ROW).count(), 1);
    job.rollback().unwrap();
    assert_eq!(fs::read_to_string(&log).unwrap(), text);
}

#[test]
fn rollback_never_takes_another_folder_for_its_own() {
    let (tmp, env) = sandbox("standard");
    let c = Control::default();
    c.job(&env).import_legacy(false).unwrap();
    let root = env.locate().unwrap().unwrap();
    let upgraded = image(&root);
    // The path is free from the first rename on. Something fills it again.
    assert!(run(tmp.path(), "rollback", 6) || !root.exists());
    let mut at = 6;
    while root.exists() {
        c.job(&env).recover().unwrap();
        at += 1;
        assert!(run(tmp.path(), "rollback", at));
    }
    fs::create_dir(&root).unwrap();
    fs::write(root.join("settings.json"), "{}").unwrap();
    assert_eq!(c.job(&env).recover(), Err(Error::Recovery));
    assert_eq!(fs::read(root.join("settings.json")).unwrap(), b"{}");
    let moved = sibling(&root, "moepie-0.2.x-");
    assert_eq!(image(&moved).len(), upgraded.len());
    fs::remove_dir_all(&root).unwrap();
    assert!(c.job(&env).recover().unwrap());
    assert!(root.join("v2/providers.json").exists());

    // 0.1.17 looks at `pending` only after making its gate in the folder.
    let c = Control::default();
    let (probe_tmp, probe) = sandbox("standard");
    c.job(&probe).import_legacy(false).unwrap();
    c.events.borrow_mut().clear();
    c.job(&probe).rollback().unwrap();
    let events = c.events.into_inner();
    drop(probe_tmp);
    let at = 1 + events.iter().rposition(|e| *e == "rename.after").unwrap();
    assert!(run(tmp.path(), "rollback", at));
    fs::write(root.join(".moepie-runtime/gate"), "").unwrap();
    let c = Control::default();
    assert!(c.job(&env).recover().unwrap());
    assert!(!root.join("moepie-upgraded.json").exists());
    assert!(!root.join("v2").exists());
}

fn link(target: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    // A junction, which 0.1.x makes for users who may not make symlinks.
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let line = format!(
            "/D /C mklink /J \"{}\" \"{}\"",
            at.display(),
            target.display()
        );
        let out = Command::new("cmd").raw_arg(line).output().unwrap();
        assert!(out.status.success());
    }
}

#[test]
fn links_and_times_return_and_targets_are_not_touched() {
    let (tmp, env) = sandbox("standard");
    let root = env.locate().unwrap().unwrap();
    let skill = tmp.path().join("my skill");
    fs::create_dir(&skill).unwrap();
    fs::write(skill.join("SKILL.md"), "mine").unwrap();
    fs::create_dir_all(root.join("library/skills")).unwrap();
    link(&skill, &root.join("library/skills/mine"));
    #[cfg(unix)]
    for (target, name) in [("../gone", "dangling"), (".", "loop")] {
        std::os::unix::fs::symlink(target, root.join("library").join(name)).unwrap();
    }
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let config = root.join("providers.json");
    fs::File::options()
        .write(true)
        .open(&config)
        .unwrap()
        .set_modified(old)
        .unwrap();
    let (before, outside) = (image(&root), image(&skill));
    let c = Control::default();
    let job = c.job(&env);
    job.import_legacy(false).unwrap();
    let manifest = fs::read_to_string(sibling(&root, "moepie-0.1.x-").join("manifest.json"));
    assert!(manifest.unwrap().contains("my skill"));
    let report = job.rollback().unwrap();
    assert!(!report.contains("by hand"), "{report}");
    assert_eq!(after_recovery(&root, &before), before);
    assert_eq!(image(&skill), outside);
    assert_eq!(fs::metadata(&config).unwrap().modified().unwrap(), old);

    // A failed upgrade removes its own copy of the link, not what it names.
    let linked = {
        c.events.borrow_mut().clear();
        job.import_legacy(false).unwrap();
        let ops = c.events.borrow();
        1 + ops.iter().position(|e| *e == "export.linked").unwrap()
    };
    job.rollback().unwrap();
    c.events.borrow_mut().clear();
    c.fail_at.set(linked);
    assert!(job.import_legacy(false).is_err());
    assert_eq!(after_recovery(&root, &before), before);
    assert_eq!(image(&skill), outside);

    // One of the files we read or replace is never taken through a link.
    c.fail_at.set(0);
    link(&skill, &root.join("usage-others"));
    assert_eq!(job.import_legacy(false), Err(Error::Conflict));
    assert_eq!(image(&skill), outside);
}

#[test]
fn startup_entries_allow_another_upgrade_and_rollback() {
    let prepare = || {
        let (tmp, env) = sandbox("standard");
        let login = tmp.path().join("login");
        fs::create_dir(&login).unwrap();
        fs::write(login.join("magpie"), "").unwrap();
        let c = Control {
            login: Some(login.clone()),
            ..Default::default()
        };
        (tmp, env, c, login)
    };
    let entries = |login: &Path| {
        let mut names: Vec<_> = fs::read_dir(login)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    };
    let (_tmp, env, c, login) = prepare();
    let job = c.job(&env);
    for _ in 0..2 {
        job.import_legacy(false).unwrap();
        assert_eq!(entries(&login), ["magpie.off"]);
        // The user has 0.2.0 start at sign-in.
        fs::write(login.join("moepie"), "").unwrap();
        c.events.borrow_mut().clear();
        job.rollback().unwrap();
        assert_eq!(entries(&login), ["magpie"]);
    }
    // The same when the way back is cut off just before or after that.
    let events = c.events.borrow().clone();
    let discard = events.iter().position(|e| *e == "startup.discard").unwrap();
    for at in [discard, discard + 1, discard + 2] {
        let (tmp, env, c, login) = prepare();
        let job = c.job(&env);
        job.import_legacy(false).unwrap();
        fs::write(login.join("moepie"), "").unwrap();
        assert!(run(tmp.path(), "rollback", at), "{at}");
        assert!(job.recover().unwrap());
        assert_eq!(entries(&login), ["magpie"], "{at}");
        job.import_legacy(false).unwrap();
        fs::write(login.join("moepie"), "").unwrap();
        job.rollback().unwrap();
        assert_eq!(entries(&login), ["magpie"], "{at}");
    }
}

/// In a container the Unix adapter returns before inspecting user services.
#[cfg(unix)]
#[test]
fn container_startup_reads_an_empty_token_as_both_entries_off() {
    let (tmp, env) = sandbox("docker");
    assert!(env.docker.is_some());
    let host = SystemHost { paths: &env };
    assert_eq!(host.startup(tmp.path(), Version::Legacy).unwrap(), b"00");
}

/// Check the service-management branches without running them.
#[test]
fn host_scripts_keep_their_safeguards() {
    let sh = include_str!("../../../crates/moepie-core/src/migrate/host.sh");
    let ps = include_str!("../../../crates/moepie-core/src/migrate/host.ps1");
    for part in [
        "if [ \"$M_ACTION\" = discard ]",
        "rm -f \"$desktop.moepie-disabled\"",
        "rm -f \"$unit.moepie-disabled\"",
        "ps -x -ww -o pid= -o comm=",
        "ps -ww -p \"$1\" -o comm=",
        "\"$M_BASE\"/[Mm]agpie.app/Contents/MacOS/[Mm]agpie",
        "from_image \"$pid\" \"$exe\" || continue",
        "masked|masked-runtime) service=0",
        "[ \"$(owned_executable \"$pid\" || true)\" != \"$exe\" ] || exit 10",
        "/^[0-9]+%$/",
    ] {
        assert!(sh.contains(part), "{part}");
    }
    // No removal but of entries set aside.
    assert_eq!(sh.matches("rm -").count(), 2);
    for part in [
        "$env:M_ACTION -eq 'discard'",
        "(Get-EntryDigest $old) -ne $env:M_SAVED",
        "$until = [DateTime]::UtcNow.AddSeconds(25)",
        "$app.WaitForExit($left)",
    ] {
        assert!(ps.contains(part), "{part}");
    }
}

/// There is no PowerShell at this path, so nothing is started.
#[cfg(windows)]
#[test]
fn unknown_free_space_is_not_a_running_program() {
    let (tmp, env) = sandbox("standard");
    let host = SystemHost {
        paths: &env,
        system_root: tmp.path().join("missing"),
    };
    assert_eq!(host.available(tmp.path()), Err(Error::Storage));
}

#[test]
fn shared_usage_is_never_read_through_a_link() {
    let (tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let outside = tmp.path().join("elsewhere");
    fs::create_dir(&outside).unwrap();
    let day = outside.join("2026-01-02.json");
    fs::write(&day, format!("{{\"calls\":[{ROW}]}}")).unwrap();
    let before = image(&outside);
    fs::create_dir(root.join("usage-others")).unwrap();
    let peer = root.join("usage-others/abcdef01");
    link(&outside, &peer);
    let c = Control::default();
    let job = c.job(&env);
    assert_eq!(job.import_legacy(true), Err(Error::Conflict));
    assert_eq!(job.import_legacy(false), Err(Error::Conflict));
    #[cfg(unix)]
    {
        fs::remove_file(&peer).unwrap();
        fs::create_dir(&peer).unwrap();
        for target in [day, outside.join("missing.json")] {
            let at = peer.join("2026-01-02.json");
            std::os::unix::fs::symlink(target, &at).unwrap();
            assert_eq!(job.import_legacy(true), Err(Error::Conflict));
            assert_eq!(job.import_legacy(false), Err(Error::Conflict));
            fs::remove_file(at).unwrap();
        }
    }
    assert!(!root.join("v2").exists());
    assert_eq!(image(&outside), before);
}

#[test]
fn runtime_folder_made_while_stopping_is_kept() {
    let (_tmp, env) = sandbox("portable");
    let root = env.locate().unwrap().unwrap();
    let runtime = root.join(".moepie-runtime");
    assert!(!runtime.exists());
    let c = Control::default();
    let dir = runtime.clone();
    let write = move || {
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("gate"), "").unwrap();
        fs::write(dir.join("run-01"), "").unwrap();
    };
    *c.hook.borrow_mut() = Some(("startup.disabled", Box::new(write)));
    let job = c.job(&env);
    job.import_legacy(false).unwrap();
    let snapshot = sibling(&root, "moepie-0.1.x-");
    assert!(snapshot.join("data/.moepie-runtime/run-01").exists());
    job.rollback().unwrap();
    assert!(runtime.join("run-01").exists() && runtime.join("gate").exists());
    assert!(!runtime.join("pending").exists());
}

#[test]
fn recovery_checks_the_manifest_before_using_it() {
    let (tmp, env) = sandbox("standard");
    let c = Control::default();
    let job = c.job(&env);
    job.import_legacy(false).unwrap();
    c.events.borrow_mut().clear();
    job.rollback().unwrap();
    let events = c.events.borrow().clone();
    let published = 1 + events.iter().rposition(|e| *e == "rename.after").unwrap();
    drop(tmp);

    let (tmp, env) = sandbox("standard");
    let c = Control::default();
    let job = c.job(&env);
    job.import_legacy(false).unwrap();
    let root = env.locate().unwrap().unwrap();
    assert!(run(tmp.path(), "rollback", published));
    let path = sibling(&root, "moepie-0.1.x-").join("manifest.json");
    let original = fs::read(&path).unwrap();
    let mut doc = json(path.clone());
    doc["../outside"] = serde_json::json!({"size": 0, "mode": 0, "hash": null, "link": "x"});
    fs::write(&path, doc.to_string()).unwrap();
    assert_eq!(job.recover(), Err(Error::Verify));
    assert!(root.join("moepie-upgraded.json").exists());
    fs::write(&path, original).unwrap();
    assert!(job.recover().unwrap());
    assert!(!root.join("moepie-upgraded.json").exists());
    finished(&c, &root);
}

/// Without this the temporary folder could not be removed afterwards.
#[cfg(unix)]
fn release(base: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut todo = vec![base.to_owned()];
    while let Some(dir) = todo.pop() {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                todo.push(entry.path());
            }
        }
    }
}

/// Shows the fault only for a user whom permissions stop, so not for root.
#[cfg(unix)]
#[test]
fn read_only_folders_do_not_block_recovery() {
    use std::os::unix::fs::PermissionsExt;
    let prepare = || {
        let (tmp, env) = sandbox("standard");
        let root = env.locate().unwrap().unwrap();
        fs::create_dir(root.join(".moepie-runtime")).unwrap();
        fs::write(root.join(".moepie-runtime/gate"), []).unwrap();
        let dir = root.join("library/locked");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.txt"), "keep").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o555)).unwrap();
        (tmp, env, root)
    };
    // The boundary after the copy has got its final permissions.
    let copied = |c: &Control| {
        let events = c.events.borrow();
        2 + events
            .iter()
            .rposition(|e| *e == "copy.permissions")
            .unwrap()
    };
    let (tmp, env, root) = prepare();
    let before = image(&root);
    let c = Control::default();
    c.job(&env).import_legacy(false).unwrap();
    let upgrade = copied(&c);
    c.events.borrow_mut().clear();
    c.job(&env).rollback().unwrap();
    let rollback = copied(&c);
    assert_eq!(image(&root), before);
    release(tmp.path());

    for killed in [false, true] {
        let (tmp, env, root) = prepare();
        let c = Control::default();
        let job = c.job(&env);
        if killed {
            assert!(run(tmp.path(), "import", upgrade));
            assert!(job.recover().unwrap());
        } else {
            c.fail_at.set(upgrade);
            assert_eq!(job.import_legacy(false), Err(Error::Storage));
            c.fail_at.set(0);
        }
        finished(&c, &root);
        assert_eq!(image(&root), before);

        job.import_legacy(false).unwrap();
        // 0.2.0 makes the log private as soon as it opens the ledger.
        let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
        ledger.close().unwrap();
        let upgraded = image(&root);
        if killed {
            assert!(run(tmp.path(), "rollback", rollback));
            assert!(job.recover().unwrap());
        } else {
            c.events.borrow_mut().clear();
            c.fail_at.set(rollback);
            assert_eq!(job.rollback(), Err(Error::Storage));
            c.fail_at.set(0);
        }
        assert_eq!(image(&root), upgraded);
        job.rollback().unwrap();
        assert_eq!(image(&root), before);
        release(tmp.path());
    }
}
