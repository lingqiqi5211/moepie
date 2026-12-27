use super::*;
use moepie_core::fs_store::FileLock;

#[test]
fn unknown_records_and_private_fields_survive_a_rename() {
    let (home, store) = fixture();
    let path = home.path("logins.json");
    let unknown = r#"{"agent":"future", "user":"Mystery","token":1234567890123456789012345}"#;
    let retired = r#"{"agent":"dimagent","user":"Not listed","auth":"private-retired"}"#;
    let known = r#"{"agent":"pool","user":" North ","plan":"Team","auth":{"token":"private-auth"},"profile":{"k":3},"lapsed":"private-refusal","opaque":[1e100, 2],"seen":"2026-12-01T01:02:03Z"}"#;
    fs::write(&path, format!("[{unknown},{known},{retired}]")).unwrap();
    store.reload(NOW).unwrap();
    let snapshot = store.snapshot(&providers(), NOW).unwrap();
    assert_eq!(snapshot.accounts.len(), 1);
    let rows = &snapshot.accounts["pool"];
    assert_eq!(rows.len(), 1);
    let l = &rows[0].login;
    assert_eq!(l.lapsed.unwrap().reason(), "Sign in again");
    assert_eq!(l.seen.unwrap().to_string(), "2026-12-01T01:02:03Z");
    assert!(
        !format!(
            "{:?} {} {} {} {}",
            l.key, l.agent, l.user, l.plan, rows[0].label
        )
        .contains("private")
    );
    let scoped = store.saved("pool").unwrap();
    let old = scoped.get(&l.key).unwrap();
    let patch = to_raw_value(&json!({"user":"Renamed","plan":"Family"})).unwrap();
    let updated = scoped
        .save(
            &[Replacement {
                previous: Some(&old),
                record: &patch,
                state: None,
            }],
            NOW,
        )
        .unwrap();
    assert_eq!(updated, std::slice::from_ref(&l.key));
    let bytes = fs::read_to_string(&path).unwrap();
    for field in [
        unknown,
        retired,
        "private-auth",
        "private-refusal",
        "[1e100, 2]",
        r#""profile":{"k":3}"#,
    ] {
        assert!(bytes.contains(field));
    }
    let current = scoped.get(&l.key).unwrap();
    assert_eq!(current.login.user, "Renamed");
    assert_eq!(scoped.remove(&old), Err(Error::Conflict));
    scoped.remove(&current).unwrap();
    assert!(matches!(scoped.get(&l.key), Err(Error::NotFound)));
    let bytes = fs::read_to_string(&path).unwrap();
    assert!(bytes.contains(unknown) && bytes.contains(retired));
}

#[test]
fn batches_are_conditional_scoped_and_publish_only_after_commit() {
    let (home, store) = fixture();
    let mut changed = store.subscribe();
    let saved = store.saved("pool").unwrap();
    let old = [saved.get(&key("a")).unwrap(), saved.get(&key("b")).unwrap()];
    let patch = to_raw_value(&json!({"auth":{"token":"private-rotated"},"on":false})).unwrap();
    let replace = |i: usize| Replacement {
        previous: Some(&old[i]),
        record: &patch,
        state: Some(LoginState {
            on: i == 1,
            paused: i == 0,
            off_until: (i == 0).then(later),
        }),
    };
    assert_eq!(
        saved.save(&[replace(0), replace(0)], NOW),
        Err(Error::Conflict)
    );
    assert_eq!(
        saved.save(&[replace(0), replace(1)], NOW).unwrap(),
        [key("a"), key("b")]
    );
    assert!(changed.has_changed().unwrap());
    changed.borrow_and_update();
    let current = saved.get(&key("a")).unwrap();
    assert!(current.record.get().contains("private-rotated"));
    assert!(!current.login.on && current.login.paused);
    assert_eq!(current.login.off_until, Some(later()));
    assert!(saved.get(&key("b")).unwrap().login.on);
    let path = home.path("logins.json");
    let before = fs::read(&path).unwrap();
    let one = Replacement {
        previous: Some(&current),
        record: &patch,
        state: Some(LoginState {
            on: true,
            paused: false,
            off_until: None,
        }),
    };
    assert_eq!(saved.save(&[one, replace(1)], NOW), Err(Error::Conflict));
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(
        fs::read_to_string(home.path("logins.json.bak")).unwrap(),
        TWO
    );
    let other = to_raw_value(&json!({"agent":"other","user":"Extra"})).unwrap();
    assert_eq!(
        saved.save(
            &[Replacement {
                previous: None,
                record: &other,
                state: None
            }],
            NOW
        ),
        Err(Error::Conflict)
    );
    assert!(matches!(
        saved.get(&AccountKey {
            provider: "other".into(),
            id: "a".into()
        }),
        Err(Error::NotFound)
    ));
    store.reload(NOW).unwrap();
    assert!(!changed.has_changed().unwrap());
    let new = to_raw_value(&json!({"agent":"pool","user":"Extra","id":"extra"})).unwrap();
    let insert = || Replacement {
        previous: None,
        record: &new,
        state: None,
    };
    assert_eq!(saved.save(&[insert()], NOW).unwrap(), [key("extra")]);
    assert_eq!(saved.save(&[insert()], NOW), Err(Error::Conflict));
}

#[test]
fn batch_rejects_two_inserts_for_the_same_user_even_with_different_ids() {
    let (home, store) = fixture();
    let saved = store.saved("pool").unwrap();
    let rows = [("c", "West"), ("d", " west ")]
        .map(|(id, user)| to_raw_value(&json!({"agent":"pool","id":id,"user":user})).unwrap());
    let batch = rows.each_ref().map(|record| Replacement {
        previous: None,
        record,
        state: None,
    });
    assert_eq!(saved.save(&batch, NOW), Err(Error::Conflict));
    assert_eq!(fs::read_to_string(home.path("logins.json")).unwrap(), TWO);
    assert!(!home.path("logins.json.bak").exists());
}

#[test]
fn missing_and_truncated_files_have_different_revisions() {
    let home = TestSandbox::new();
    let store = library(home.home());
    store.reload(NOW).unwrap();
    assert!(!store.disk_changed().unwrap());
    fs::write(home.path("logins.json"), []).unwrap();
    assert!(store.disk_changed().unwrap());
    assert_eq!(store.reload(NOW), Err(Error::InvalidData));
}

#[test]
fn startup_backup_damage_and_intentional_removal_are_distinct() {
    let (home, store) = fixture();
    let path = home.path("logins.json");
    let backup = home.path("logins.json.bak");
    let bad = br#"[{"user":"private-parser-data","on":"private-error"}]"#;
    fs::write(&path, bad).unwrap();
    let error = store.reload(NOW).unwrap_err();
    assert_eq!(error, Error::InvalidData);
    assert!(!format!("{error} {error:?}").contains("private"));
    assert_eq!(
        store.snapshot(&providers(), NOW).unwrap().accounts["pool"].len(),
        2
    );
    let cold = library(home.home());
    assert_eq!(cold.reload(NOW), Err(Error::InvalidData));
    assert!(matches!(
        cold.snapshot(&providers(), NOW),
        Err(Error::Unavailable)
    ));
    assert_eq!(
        cold.edit(set("a", Setting::Off), NOW),
        Err(Error::InvalidData)
    );
    assert_eq!(fs::read(&path).unwrap(), bad);
    fs::write(&backup, TWO).unwrap();
    cold.reload(NOW).unwrap();
    assert_eq!(
        cold.snapshot(&providers(), NOW).unwrap().discovery,
        Discovery::Recovered
    );
    cold.edit(set("a", Setting::Off), NOW).unwrap();
    assert_eq!(fs::read_to_string(&backup).unwrap(), TWO);
    let archived = home.path("logins.json.bad-19700101-000000");
    assert_eq!(fs::read(&archived).unwrap(), bad);
    assert!(!cold.snapshot(&providers(), NOW).unwrap().accounts["pool"][0].enabled());
    cold.edit(set("a", Setting::On), NOW).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in [&path, &backup, &archived] {
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
    }
    fs::remove_file(&path).unwrap();
    cold.reload(NOW).unwrap();
    let snapshot = cold.snapshot(&providers(), NOW).unwrap();
    assert_eq!(snapshot.discovery, Discovery::Enabled);
    assert!(snapshot.accounts["pool"].is_empty());
    fs::create_dir(&path).unwrap();
    assert_eq!(cold.reload(NOW), Err(Error::Read));
    assert_eq!(cold.edit(set("a", Setting::On), NOW), Err(Error::Read));
    assert!(path.is_dir());
}

#[test]
fn failed_backup_prevents_primary_replacement_and_notification() {
    let (home, store) = fixture();
    let changes = store.subscribe();
    fs::create_dir(home.path("logins.json.bak")).unwrap();
    assert_eq!(store.edit(set("a", Setting::Off), NOW), Err(Error::Write));
    assert_eq!(fs::read_to_string(home.path("logins.json")).unwrap(), TWO);
    assert!(!changes.has_changed().unwrap());
}

#[test]
fn relative_file_link_survives_and_companions_keep_legacy_names() {
    let home = TestSandbox::new();
    let path = home.path("logins.json");
    fs::create_dir(home.path("folder")).unwrap();
    let target = home.path("folder/data");
    fs::write(&target, TWO).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("folder/data", &path).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(r"folder\data", &path).unwrap();
    library(home.home())
        .edit(set("a", Setting::Off), NOW)
        .unwrap();
    assert!(path.is_symlink());
    assert_eq!(fs::read(&target).unwrap(), fs::read(&path).unwrap());
    assert_ne!(fs::read_to_string(&target).unwrap(), TWO);
    assert!(home.path("logins.json.lock").is_file());
    assert_eq!(
        fs::read_to_string(home.path("logins.json.bak")).unwrap(),
        TWO
    );
}

#[tokio::test]
async fn discovery_off_never_opens_logins_or_creates_a_lock() {
    let (home, store) = fixture();
    let path = home.path("logins.json");
    fs::write(home.path("settings.json"), r#"{"noAccountDiscovery":true}"#).unwrap();
    fs::write(&path, "invalid private file").unwrap();
    store.reload(NOW).unwrap();
    let snapshot = store.snapshot(&providers(), NOW).unwrap();
    assert_eq!(snapshot.discovery, Discovery::Disabled);
    assert!(snapshot.accounts.is_empty());
    let saved = store.saved("pool").unwrap();
    assert!(matches!(saved.get(&key("a")), Err(Error::DiscoveryOff)));
    assert_eq!(saved.save(&[], NOW), Err(Error::DiscoveryOff));
    for setting in [Setting::On, Setting::Weight(2)] {
        assert_eq!(store.edit(set("a", setting), NOW), Err(Error::DiscoveryOff));
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), "invalid private file");
    fs::write(&path, TWO).unwrap();
    for (value, role) in [
        ("false", "off"),
        (" 1 ", "off"),
        ("False ", "enabled"),
        (" 0", "enabled"),
        ("", "enabled"),
    ] {
        let output = home
            .helper(role)
            .env("MAGPIE_NO_ACCOUNTS", value)
            .output(Duration::from_secs(20))
            .await
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        if value == "false" {
            fs::remove_file(home.path("settings.json")).unwrap();
        }
    }
    assert!(!home.path("logins.json.lock").exists());
    assert_eq!(fs::read_to_string(&path).unwrap(), TWO);
}

// Only a fixed error category crosses the process boundary. Keep child output private.
const WRITER_ERRORS: &[Error] = &[
    Error::DiscoveryOff,
    Error::Read,
    Error::InvalidData,
    Error::Lock,
    Error::Write,
    Error::NotFound,
    Error::Conflict,
    Error::InvalidSetting,
    Error::Unavailable,
];
const ERROR_BASE: i32 = 40;

pub(super) fn writer(store: &Library, role: &str) {
    let single = role == "single-a";
    let role = if single { "a" } else { role };
    let result = store.reload(NOW).and_then(|()| {
        fs::write(format!("{role}.ready"), []).map_err(|_| Error::Write)?;
        if !single {
            // EOF releases both children after both cold starts. Confirm the
            // parent's lock is visible from each process before entering edit.
            std::io::Read::read_to_end(&mut std::io::stdin(), &mut Vec::new())
                .map_err(|_| Error::Read)?;
            let held = FileLock::take(Path::new("logins.json.lock"), Duration::ZERO);
            if !matches!(held, Err(e) if e.kind() == std::io::ErrorKind::TimedOut) {
                return Err(Error::Lock);
            }
            fs::write(format!("{role}.editing"), []).map_err(|_| Error::Write)?;
        }
        store.edit(set(role, Setting::Off), NOW)
    });
    if let Err(error) = result {
        let index = WRITER_ERRORS.iter().position(|e| *e == error).unwrap();
        std::process::exit(ERROR_BASE + index as i32);
    }
}

fn writer_error(code: Option<i32>) -> Option<Error> {
    let index = code?.checked_sub(ERROR_BASE)?;
    WRITER_ERRORS.get(usize::try_from(index).ok()?).copied()
}

#[tokio::test]
async fn writer_failure_reports_only_the_error_category() {
    let (home, _) = fixture();
    fs::create_dir(home.path("logins.json.lock")).unwrap();
    let output = home
        .helper("single-a")
        .output(Duration::from_secs(15))
        .await
        .unwrap();
    assert_eq!(writer_error(output.status.code()), Some(Error::Lock));
    assert!(home.path("a.ready").exists());
    assert_eq!(writer_error(Some(101)), None);
    assert_eq!(writer_error(None), None);
}

#[tokio::test]
async fn two_processes_reread_the_locked_generation() {
    let (home, store) = fixture();
    let start = |role| {
        home.helper(role)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut a = start("a");
    let mut b = start("b");
    assert_ne!(a.id(), b.id());
    let ready = tokio::time::timeout(Duration::from_secs(8), async {
        while !(home.path("a.ready").exists() && home.path("b.ready").exists()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let lock = FileLock::take(&home.path("logins.json.lock"), Duration::ZERO).unwrap();
        assert!(lock.cross_process());
        assert!(!home.path("a.editing").exists() && !home.path("b.editing").exists());
        drop((a.stdin.take().unwrap(), b.stdin.take().unwrap()));
        while !(home.path("a.editing").exists() && home.path("b.editing").exists()) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(fs::read_to_string(home.path("logins.json")).unwrap(), TWO);
        drop(lock);
    })
    .await;
    let mut failures = Vec::new();
    for (role, child) in [("a", &mut a), ("b", &mut b)] {
        let phase = if home.path(&format!("{role}.ready")).exists() {
            "edit"
        } else {
            "setup"
        };
        match tokio::time::timeout(Duration::from_secs(15), child.wait()).await {
            Ok(Ok(status)) if status.success() => (),
            Ok(Ok(status)) => failures.push(format!(
                "writer {role} {phase}: {status}, {:?}",
                writer_error(status.code())
            )),
            Ok(Err(e)) => failures.push(format!("writer {role} {phase}: wait {:?}", e.kind())),
            Err(_) => {
                child.kill().await.unwrap();
                failures.push(format!("writer {role} {phase}: timeout"));
            }
        }
    }
    assert!(
        ready.is_ok(),
        "writers did not reach the barrier: {failures:?}"
    );
    assert!(failures.is_empty(), "{failures:?}");
    store.reload(NOW).unwrap();
    let snapshot = store.snapshot(&providers(), NOW).unwrap();
    assert_eq!(
        snapshot.accounts["pool"]
            .iter()
            .map(|a| a.login.on)
            .collect::<Vec<_>>(),
        [false, false]
    );
    let before: Vec<Value> =
        serde_json::from_slice(&fs::read(home.path("logins.json.bak")).unwrap()).unwrap();
    assert_eq!(before.iter().filter(|row| row["on"] == true).count(), 1);
}
