use std::{
    collections::BTreeMap,
    fs::{self, File},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, SystemTime},
};

use moepie_core::{
    clock::SystemClock,
    fs_store::{Access, FileLock, StateFile, StoreError, read, write_atomic},
};
use moepie_unit_tests::{ManualClock, TestSandbox, role};

type Accounts = BTreeMap<String, u32>;

fn state(path: &Path) -> StateFile<Accounts> {
    StateFile::new(path, Arc::new(ManualClock::at("2026-12-22T01:02:03Z")))
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    format!("{}{suffix}", path.display()).into()
}

/// Files in `dir` whose name holds `part`.
fn named(dir: &Path, part: &str) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.file_name().unwrap().to_string_lossy().contains(part))
        .collect()
}

#[test]
fn helper_program() {
    let Some(role) = role() else { return };
    let (what, path) = role.split_once(' ').unwrap();
    match what {
        "count" => {
            let state: StateFile<Accounts> = StateFile::new(path, Arc::new(SystemClock));
            for _ in 0..25 {
                state
                    .update(|accounts| *accounts.entry("n".into()).or_default() += 1)
                    .unwrap();
            }
        }
        "rewrite" => loop {
            for letter in *b"ab" {
                write_atomic(Path::new(path), &vec![letter; 2_000_000], Access::Shared).unwrap();
            }
        },
        "lock" => {
            let _lock = FileLock::take(Path::new(path), Duration::ZERO).unwrap();
            fs::write(beside(Path::new(path), ".held"), "").unwrap();
            loop {
                thread::park();
            }
        }
        other => panic!("no such role: {other}"),
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Runtime::new().unwrap()
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let start = std::time::Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "waited for {what}"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_reader_never_sees_a_file_missing_or_in_part() {
    let home = TestSandbox::new();
    let path = home.path("state.json");
    let versions = [vec![b'a'; 300_000], vec![b'b'; 10]];
    write_atomic(&path, &versions[0], Access::Private).unwrap();

    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    let seen = read(&path).unwrap().expect("the file is there");
                    assert!(versions.contains(&seen), "{} bytes", seen.len());
                }
            });
        }
        for i in 0..200 {
            write_atomic(&path, &versions[i % 2], Access::Private).unwrap();
        }
        done.store(true, Ordering::Relaxed);
    });
    assert_eq!(named(home.home(), ".tmp"), Vec::<PathBuf>::new());
}

#[test]
fn a_writer_killed_midway_leaves_a_whole_file() {
    let home = TestSandbox::new();
    let path = home.path("models.json");
    let runtime = runtime();
    let _guard = runtime.enter();
    let unfinished = || named(home.home(), ".tmp").len();
    for _ in 0..12 {
        let before = unfinished();
        let mut writer = home
            .helper(&format!("rewrite {}", path.display()))
            .spawn()
            .unwrap();
        wait_for("the first write", || path.exists());
        wait_for("a write to be under way", || unfinished() > before);
        runtime.block_on(writer.kill()).unwrap();

        let bytes = read(&path).unwrap().unwrap();
        assert_eq!(bytes.len(), 2_000_000);
        assert!(bytes.iter().all(|&b| b == bytes[0]));
    }
    assert!(unfinished() > 0, "no write was ever cut short");
}

#[test]
fn only_old_leftovers_of_the_same_file_are_removed() {
    let home = TestSandbox::new();
    let path = home.path("a.json");
    let old = SystemTime::now() - Duration::from_secs(3600);
    for (name, modified) in [
        (".a.json.1-1.tmp", old),
        (".a.json.1-2.tmp", SystemTime::now()),
        (".a.json.123.tmp", old),
        (".a.json.1-2-3.tmp", old),
        (".a.json.bak.1-1.tmp", old),
        (".b.json.1-1.tmp", old),
    ] {
        let file = File::create(home.path(name)).unwrap();
        file.set_modified(modified).unwrap();
    }
    write_atomic(&path, b"{}", Access::Private).unwrap();

    let mut left = named(home.home(), ".tmp");
    left.sort();
    assert_eq!(
        left,
        [
            ".a.json.1-2-3.tmp",
            ".a.json.1-2.tmp",
            ".a.json.123.tmp",
            ".a.json.bak.1-1.tmp",
            ".b.json.1-1.tmp",
        ]
        .map(|name| home.path(name))
    );
}

#[test]
fn the_same_bytes_are_not_written_again() {
    let home = TestSandbox::new();
    let path = home.path("a.json");
    write_atomic(&path, b"{}", Access::Private).unwrap();
    let old = SystemTime::now() - Duration::from_secs(3600);
    File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old)
        .unwrap();

    write_atomic(&path, b"{}", Access::Private).unwrap();
    assert!(
        fs::metadata(&path).unwrap().modified().unwrap()
            < SystemTime::now() - Duration::from_secs(60)
    );
}

#[cfg(unix)]
#[test]
fn private_files_are_closed_to_others_and_shared_ones_keep_their_mode() {
    use std::os::unix::fs::PermissionsExt;
    let home = TestSandbox::new();
    let path = home.path("a.json");
    let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    let open_up = |mode| fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();

    write_atomic(&path, b"1", Access::Private).unwrap();
    assert_eq!(mode(), 0o600);
    open_up(0o644);
    write_atomic(&path, b"1", Access::Private).unwrap(); // nothing new but the mode
    assert_eq!(mode(), 0o600);
    open_up(0o640);
    write_atomic(&path, b"2", Access::Shared).unwrap();
    assert_eq!(mode(), 0o640);
}

#[cfg(unix)]
#[test]
fn a_symlink_stays_and_its_file_is_written() {
    use std::os::unix::fs::symlink;
    let home = TestSandbox::new();
    fs::create_dir(home.path("dotfiles")).unwrap();
    fs::create_dir(home.path("config")).unwrap();
    let link = home.path("config/a.json");
    symlink("../dotfiles/a.json", &link).unwrap(); // names nothing yet

    for text in ["1", "2"] {
        write_atomic(&link, text.as_bytes(), Access::Shared).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(
            fs::read_to_string(home.path("dotfiles/a.json")).unwrap(),
            text
        );
    }
    symlink("loop", home.path("loop")).unwrap();
    assert!(write_atomic(&home.path("loop"), b"1", Access::Shared).is_err());
}

#[cfg(unix)]
#[test]
fn state_aliases_use_the_targets_lock_backup_and_recovery_files() {
    use std::os::unix::fs::symlink;

    let home = TestSandbox::new();
    let path = home.path("state.json");
    let link = home.path("alias.json");
    symlink("state.json", &link).unwrap();
    let alias = state(&link);
    alias.update(|a| a.insert("one".into(), 1)).unwrap();
    assert!(beside(&path, ".lock").exists());
    assert!(!beside(&link, ".lock").exists());
    assert_eq!(
        fs::read(beside(&path, ".bak")).unwrap(),
        fs::read(&path).unwrap()
    );
    state(&path).update(|a| a.insert("two".into(), 2)).unwrap();
    fs::write(&path, b"{").unwrap();
    assert_eq!(alias.read().unwrap().unwrap().value["two"], 2);
    alias.update(|a| a.insert("three".into(), 3)).unwrap();
    assert_eq!(named(home.home(), "state.json.bad-").len(), 1);
    assert!(link.is_symlink());
}

#[test]
fn a_slow_reader_cannot_roll_back_the_last_known_value() {
    use std::{
        cell::Cell,
        sync::mpsc::{self, Receiver, Sender},
    };

    // Pause one reader between taking a disk snapshot and publishing it.
    thread_local! {
        static PAUSE: Cell<Option<(Sender<()>, Receiver<()>)>> = const { Cell::new(None) };
    }
    #[derive(Clone, Default, serde::Serialize)]
    struct Counter(u32);
    impl<'de> serde::Deserialize<'de> for Counter {
        fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            let n = u32::deserialize(d)?;
            if let Some((ready, resume)) = PAUSE.take() {
                ready.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(10)).unwrap();
            }
            Ok(Self(n))
        }
    }

    let home = TestSandbox::new();
    let path = home.path("counter.json");
    let counter = StateFile::<Counter>::new(&path, Arc::new(SystemClock));
    counter.update(|v| v.0 = 1).unwrap();
    let (ready, started) = mpsc::channel();
    let (resume, go) = mpsc::channel();
    thread::scope(|scope| {
        let reader = &counter;
        scope.spawn(move || {
            PAUSE.set(Some((ready, go)));
            reader.read().unwrap();
        });
        started.recv_timeout(Duration::from_secs(10)).unwrap();
        counter.update(|v| v.0 = 2).unwrap();
        resume.send(()).unwrap();
    });
    fs::remove_file(beside(&path, ".bak")).unwrap();
    fs::write(&path, "{").unwrap();
    assert_eq!(counter.read().unwrap().unwrap().value.0, 2);
}

#[test]
fn a_missing_file_is_nothing_and_an_unreadable_one_is_an_error() {
    let home = TestSandbox::new();
    assert_eq!(read(&home.path("none/a.json")).unwrap(), None);
    fs::create_dir(home.path("folder")).unwrap();
    assert!(read(&home.path("folder")).is_err());
    assert!(write_atomic(&home.path("folder"), b"1", Access::Private).is_err());
    assert!(home.path("folder").is_dir());
}

#[test]
fn a_ruined_file_is_read_from_its_copy_and_kept_when_written_over() {
    let home = TestSandbox::new();
    let path = home.path("logins.json");
    let write = state(&path);
    write.update(|a| a.insert("one".into(), 1)).unwrap();
    write.update(|a| a.insert("two".into(), 2)).unwrap();

    for (n, ruined) in [&[0; 40][..], b"", b"{\"one\": 1", b"[]"]
        .into_iter()
        .enumerate()
    {
        fs::write(&path, ruined).unwrap();
        // a moepie started afterwards, with nothing in memory
        let fresh = state(&path);
        let loaded = fresh.read().unwrap().unwrap();
        assert_eq!(loaded.value.len(), 2 + n, "after {ruined:?}");
        assert!(matches!(
            loaded.problem,
            Some(StoreError::Unreadable { .. })
        ));
        assert_eq!(fs::read(&path).unwrap(), ruined, "reading changes nothing");

        fresh.update(|a| a.insert(format!("new{n}"), 0)).unwrap();
        let loaded = fresh.read().unwrap().unwrap();
        assert_eq!(loaded.value.len(), 3 + n);
        assert!(loaded.problem.is_none());
        let kept = named(home.home(), ".bad-20261222-010203");
        assert_eq!(kept.len(), n + 1);
        assert!(kept.iter().any(|path| fs::read(path).unwrap() == ruined));
    }
}

#[test]
fn update_reuses_an_archive_of_the_same_damage() {
    let home = TestSandbox::new();
    let path = home.path("settings.json");
    let store = state(&path);
    store.update(|a| a.insert("one".into(), 1)).unwrap();
    for value in [2, 3] {
        fs::write(&path, b"{").unwrap();
        store.update(|a| a.insert("one".into(), value)).unwrap();
        assert_eq!(store.read().unwrap().unwrap().value["one"], value);
        assert_eq!(named(home.home(), ".bad-").len(), 1);
    }
}

#[test]
fn a_ruined_file_without_a_copy_is_never_written_over() {
    let home = TestSandbox::new();
    let path = home.path("logins.json");
    let secret = br#"{"one": "sk-secret-key"}"#;
    fs::write(&path, secret).unwrap();

    let state = state(&path);
    let errors = [
        state.read().unwrap_err(),
        state.update(|a| a.clear()).unwrap_err(),
    ];
    for error in errors {
        assert!(matches!(error, StoreError::Unreadable { .. }));
        assert!(
            !format!("{error} {error:?}").contains("sk-secret"),
            "{error:?}"
        );
    }
    assert_eq!(fs::read(&path).unwrap(), secret);
}

#[test]
fn a_serialization_error_does_not_disclose_the_value_or_replace_the_file() {
    #[derive(Clone, Default, serde::Deserialize)]
    struct Secret(String);

    impl serde::Serialize for Secret {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom(&self.0))
        }
    }

    let home = TestSandbox::new();
    let path = home.path("logins.json");
    fs::write(&path, r#""previous""#).unwrap();
    let state = StateFile::<Secret>::new(&path, Arc::new(SystemClock));
    let error = state.update(|s| s.0 = "fixture-secret".into()).unwrap_err();
    assert!(!format!("{error} {error:?}").contains("fixture-secret"));
    assert_eq!(fs::read_to_string(&path).unwrap(), r#""previous""#);
    assert!(!beside(&path, ".bak").exists());
}

#[test]
fn what_is_in_memory_outlives_a_file_that_stops_opening() {
    let home = TestSandbox::new();
    let path = home.path("settings.json");
    let state = state(&path);
    state.update(|a| a.insert("one".into(), 1)).unwrap();

    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap(); // can't be read as a file
    let loaded = state.read().unwrap().unwrap();
    assert_eq!(loaded.value["one"], 1);
    assert!(matches!(loaded.problem, Some(StoreError::Io { .. })));
    assert!(state.update(|a| a.clear()).is_err());

    // the copy gone and the file ruined: memory is all there is
    fs::remove_dir(&path).unwrap();
    fs::remove_file(beside(&path, ".bak")).unwrap();
    fs::write(&path, "{").unwrap();
    assert_eq!(state.read().unwrap().unwrap().value["one"], 1);
}

#[test]
fn a_file_taken_away_is_not_brought_back() {
    let home = TestSandbox::new();
    let path = home.path("logins.json");
    let state = state(&path);
    assert!(state.read().unwrap().is_none());
    state.update(|a| a.insert("one".into(), 1)).unwrap();
    fs::remove_file(&path).unwrap();

    assert!(state.read().unwrap().is_none());
    state.update(|a| a.insert("two".into(), 2)).unwrap();
    assert_eq!(state.read().unwrap().unwrap().value.len(), 1);
}

#[test]
fn a_byte_order_mark_is_read_past() {
    let home = TestSandbox::new();
    let path = home.path("settings.json");
    fs::write(&path, "\u{feff}{\"one\": 1}").unwrap();
    let loaded = state(&path).read().unwrap().unwrap();
    assert_eq!(loaded.value["one"], 1);
    assert!(loaded.problem.is_none());
}

#[test]
fn processes_changing_one_file_lose_nothing() {
    let home = TestSandbox::new();
    let path = home.path("counter.json");
    let runtime = runtime();
    let _guard = runtime.enter();
    let mut processes: Vec<_> = (0..4)
        .map(|_| {
            home.helper(&format!("count {}", path.display()))
                .spawn()
                .unwrap()
        })
        .collect();
    for process in &mut processes {
        assert!(runtime.block_on(process.wait()).unwrap().success());
    }
    assert_eq!(state(&path).read().unwrap().unwrap().value["n"], 100);
}

#[test]
fn independent_handles_take_turns_even_in_one_process() {
    let home = TestSandbox::new();
    let path = home.path("local.lock");
    let first = FileLock::take(&path, Duration::ZERO).unwrap();
    assert!(first.cross_process());
    assert_eq!(
        FileLock::take(&path, Duration::ZERO).unwrap_err().kind(),
        std::io::ErrorKind::TimedOut
    );
    drop(first);
    FileLock::take(&path, Duration::ZERO).unwrap();
}

#[test]
fn a_lock_is_let_go_when_its_holder_is_killed() {
    let home = TestSandbox::new();
    let path = home.path("a.lock");
    let runtime = runtime();
    let _guard = runtime.enter();
    let mut holder = home
        .helper(&format!("lock {}", path.display()))
        .spawn()
        .unwrap();
    wait_for("the lock to be held", || beside(&path, ".held").exists());

    let refused = FileLock::take(&path, Duration::from_millis(30)).unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::TimedOut);
    runtime.block_on(holder.kill()).unwrap();
    FileLock::take(&path, Duration::from_secs(5)).unwrap();
}
