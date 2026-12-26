//! Only this test executable can be the child. Its launch environment is
//! cleared, its host is fake, and it binds loopback port zero. No vendor IO.
#[path = "cli/resume.rs"]
mod resume;
#[cfg(unix)]
#[path = "cli/signals.rs"]
mod signal_tests;
#[path = "migrate/support.rs"]
mod support;
use moepie_cli::{
    Command,
    args::Tls,
    finish,
    platform::{Facts, linux},
    serve,
    startup::Installation,
};
use moepie_core::{
    access,
    migrate::{Data, Environment, Stage, standard_steps},
    usage::{Ledger, SqliteLedger},
};
use moepie_unit_tests::TestSandbox;
use std::{
    fs, io,
    path::Path,
    process::{ExitCode, Stdio},
    sync::Arc,
    time::Duration,
};
use support::Control;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    time::timeout,
};

fn install<'a>(paths: &'a Environment, host: &'a Control) -> Installation<'a> {
    Installation {
        paths,
        host,
        progress: host,
        steps: standard_steps(),
    }
}

#[test]
fn missing_registry_never_converts_an_old_tree() {
    let (_temp, env) = support::sandbox("standard");
    let host = Control::default();
    let mut app = install(&env, &host);
    app.steps = &[];
    let (root, data) = env.data().unwrap();
    assert_eq!(data, Data::Legacy);
    let before = support::image(&root);
    assert!(app.open().err().unwrap().to_string().contains("0.1.x"));
    assert!(
        app.explicit(&Command::ImportLegacy { check: false })
            .unwrap_err()
            .to_string()
            .contains("0.1.x")
    );
    assert!(!host.stopped.get());
    assert_eq!(support::image(&root), before);
}

#[test]
fn interruption_is_recovered_before_admission() {
    let (_temp, env) = support::sandbox("standard");
    let host = Control::default();
    let root = env.data_root().unwrap();
    let journal = root.with_file_name("moepie.moepie-upgrade.json");
    fs::write(&journal, br#"{"id":"00000000000000000000000000000000","rollback":false,"startup":[0],"log":true,"publishing":false,"snapshot":null}"#).unwrap();
    let error = install(&env, &host).open().err().unwrap();
    assert!(error.to_string().contains("recovered"), "{error}");
    assert_eq!(&*host.stages.borrow(), &[Stage::Recover]);
    assert!(!root.join("v2").exists());
    assert!(!journal.exists());
}

#[test]
fn runtime_rechecks_migration_state_and_refuses_damaged_stores() {
    let (_tmp, env) = support::sandbox("standard");
    let host = Control::default();
    let app = install(&env, &host);
    let root = env.data_root().unwrap();
    assert!(app.migration().admit(&env, &root, Data::Empty).is_err());
    assert!(app.migration().admit(&env, &root, Data::Legacy).is_err());
    fs::create_dir(root.join("v2")).unwrap();
    fs::write(root.join("v2/gateway.json"), "broken").unwrap();
    assert!(app.open().is_err());
    assert_eq!(fs::read(root.join("v2/gateway.json")).unwrap(), b"broken");
    for file in ["moepie-upgraded.json", "v2/migration.json"] {
        fs::write(root.join(file), "{}").unwrap();
        assert_eq!(env.data(), Err(moepie_core::migrate::Error::Conflict));
        fs::remove_file(root.join(file)).unwrap();
    }
}

#[test]
fn environment_and_loopback_discovery() {
    let cert = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/tls/first.pem");
    let key = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/tls/first.key");
    let get = |name: &str| {
        Ok(match name {
            "MAGPIE_TLS_CERT" => "env.pem",
            "MAGPIE_TLS_KEY" => key,
            "MAGPIE_ADDR" => "[::1]:0",
            "MAGPIE_PUBLIC_URL" => "https://test.invalid",
            "MAGPIE_ALLOW_IPS" => "192.0.2.1",
            "MAGPIE_TRUST_PROXY" => " True ",
            _ => panic!(),
        }
        .to_owned())
    };
    let opts = Tls {
        tls_cert: Some(cert.into()),
        tls_key: None,
    };
    let env = serve::environment(
        opts,
        Facts {
            hostname: " test.example.com\n".into(),
            memory: 123,
        },
        get,
    )
    .unwrap();
    assert_eq!((env.cert.as_str(), env.key.as_str()), (cert, key));
    let invalid = Tls {
        tls_cert: Some(cert.into()),
        tls_key: Some(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/tls/renewed.key").into()),
    };
    assert!(serve::environment(invalid, Facts::default(), get).is_err());
    let unicode = serve::environment(
        Tls::default(),
        Facts {
            hostname: "机器.local".into(),
            memory: 0,
        },
        |_| Ok(String::new()),
    )
    .unwrap();
    assert_eq!(unicode.hostname, "机器");
    assert_eq!(env.hostname, "test");
    assert_eq!(env.addr, "[::1]:0");
    assert_eq!(env.memory, 123);
    assert!(env.trust_proxy);
    assert_eq!(env.allow_ips, "192.0.2.1");
    assert_eq!(env.public_url, "https://test.invalid");
    for (name, value) in [
        ("MAGPIE_TLS_CERT", "orphan"),
        ("MAGPIE_TLS_KEY", "key"),
        ("MAGPIE_ADDR", "invalid"),
    ] {
        assert!(
            serve::environment(Tls::default(), Facts::default(), |k| Ok(if k == name {
                value.into()
            } else {
                String::new()
            }))
            .is_err()
        );
    }
    for value in [
        "", " TrUE ", "yes", "0", "false", "1", "TRUE", "t", "T", "true",
    ] {
        let env = serve::environment(
            Tls::default(),
            Facts {
                hostname: "a".repeat(65),
                memory: 0,
            },
            |k| {
                Ok(if k == "MAGPIE_TRUST_PROXY" {
                    value.into()
                } else {
                    String::new()
                })
            },
        )
        .unwrap();
        assert!(env.hostname.is_empty());
        assert_eq!(
            env.trust_proxy,
            matches!(value, "1" | "TRUE" | "t" | "T" | "true")
        );
    }
}

#[test]
fn environment_and_loopback_discovery_ports() {
    let home = TestSandbox::new();
    fs::write(home.path("settings.json"), br#"{"port":12401}"#).unwrap();
    assert_eq!(
        serve::probe_addr("", Some(home.home())).unwrap().port(),
        12401
    );
    for name in ["localhost:0", "LOCALHOST:0", "0.0.0.0:0", ":0"] {
        assert_eq!(
            serve::probe_addr(name, None).unwrap().to_string(),
            "127.0.0.1:0"
        );
    }
    for (addr, expected) in [
        ("", "localhost"),
        ("[::1]:0", "localhost"),
        ("LocalHost:0", "localhost"),
        ("0.0.0.0:0", "gateway key"),
        (":0", "gateway key"),
        ("192.0.2.1:1", "gateway key"),
    ] {
        let place = moepie_server::listen::Place::new(addr, None).unwrap();
        assert!(serve::key_note(&place).contains(expected));
    }
    assert!(serve::probe_addr("192.0.2.1:1", None).is_err());
}

#[path = "cli/discovery.rs"]
mod discovery;

#[test]
fn v2_files_select_the_current_tree_ahead_of_legacy_data() {
    use moepie_core::migrate::{Data, Locate};
    for portable in [true, false] {
        for file in ["gateway.json", "providers.json"] {
            let (_temp, env) = support::sandbox("standard");
            let installed = env.config.join("moepie");
            let legacy = env.config.join("magpie");
            fs::rename(&installed, &legacy).unwrap();
            let root = if portable {
                env.beside.join("data")
            } else {
                installed
            };
            let v2 = root.join("v2");
            fs::create_dir_all(&v2).unwrap();
            fs::create_dir(v2.join(file)).unwrap();
            assert_eq!(env.data_root().unwrap(), legacy);
            fs::remove_dir(v2.join(file)).unwrap();
            fs::write(v2.join(file), b"{}").unwrap();
            assert_eq!(env.data().unwrap(), (root.clone(), Data::Current));
            assert_eq!(env.locate().unwrap(), Some(root));
            assert!(legacy.join("usage.jsonl").exists());
        }
    }
}

#[test]
fn shared_locations_prefer_installed_v2_to_a_shared_legacy_tree() {
    let (_temp, mut env) = support::sandbox("standard");
    env.beside = env.home.join("Downloads");
    let portable = env.beside.join("data");
    let installed = env.config.join("moepie");
    fs::create_dir_all(&env.beside).unwrap();
    fs::rename(&installed, &portable).unwrap();
    fs::create_dir_all(installed.join("v2")).unwrap();
    fs::write(installed.join("v2/providers.json"), b"{}").unwrap();
    assert_eq!(env.data_root().unwrap(), installed);
}

#[test]
fn linked_portable_data_with_only_v2_files_is_a_conflict() {
    use moepie_core::migrate::{Error, Locate};
    for file in ["gateway.json", "providers.json"] {
        let (_temp, env) = support::sandbox("standard");
        let target = env.home.join("external");
        let link = env.beside.join("data");
        fs::create_dir_all(target.join("v2")).unwrap();
        fs::create_dir_all(&env.beside).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_dir(&target, &link) {
            assert_eq!(e.raw_os_error(), Some(1314));
            eprintln!("Cannot create a directory symlink without Windows privileges: {e}");
            return;
        }
        assert_eq!(env.data_root().unwrap(), env.config.join("moepie"));
        let evidence = target.join("v2").join(file);
        fs::write(&evidence, b"untouched").unwrap();
        assert!(matches!(env.data_root(), Err(Error::Conflict)), "{file}");
        assert!(matches!(env.locate(), Err(Error::Conflict)));
        assert_eq!(fs::read(&evidence).unwrap(), b"untouched");
    }
}

#[cfg(unix)]
#[test]
fn v2_evidence_never_follows_a_link() {
    let (_temp, env) = support::sandbox("standard");
    let v2 = env.beside.join("data/v2");
    fs::create_dir_all(&v2).unwrap();
    let source = env.config.join("moepie");
    std::os::unix::fs::symlink(source.join("settings.json"), v2.join("gateway.json")).unwrap();
    assert!(env.data().is_err());
    fs::remove_file(v2.join("gateway.json")).unwrap();
    fs::remove_dir(&v2).unwrap();
    std::os::unix::fs::symlink(source, &v2).unwrap();
    // Check selection itself. Runtime admission performs its own validation
    // after selection and would otherwise conceal traversal of this link.
    assert!(env.data_root().is_err());
    assert!(env.data().is_err());
}

#[test]
fn empty_portable_folder_wins_even_with_installed_data() {
    use moepie_core::migrate::{Locate, Upgrade};
    let (_temp, env) = support::sandbox("standard");
    let host = Control::default();
    let installed = env.config.join("moepie");
    let before = support::image(&installed);
    let portable = env.beside.join("data");
    fs::create_dir_all(&portable).unwrap();
    assert_eq!(env.data_root().unwrap(), portable);
    assert_eq!(env.data().unwrap(), (portable.clone(), Data::Empty));
    assert_eq!(env.locate().unwrap(), None);
    let app = install(&env, &host);
    assert_eq!(
        app.migration().import_legacy(false).unwrap(),
        "No legacy data found.\n"
    );
    assert!(!host.stopped.get());
    // A second launcher can arrive between taking the lease and creating v2.
    let lease = app.migration().admit(&env, &portable, Data::Empty).unwrap();
    assert_eq!(env.data().unwrap(), (portable.clone(), Data::Empty));
    assert_eq!(env.locate().unwrap(), None);
    assert!(app.open().is_err());
    assert!(!host.stopped.get());
    drop(lease);
    let first = app.open().unwrap();
    assert!(portable.join("v2/gateway.json").exists());
    assert_eq!(env.locate().unwrap(), Some(portable.clone()));
    assert_eq!(env.data().unwrap(), (portable, Data::Current));
    assert_eq!(support::image(&installed), before);
    drop(first);
    assert!(app.open().is_ok());
}

#[test]
fn empty_portable_first_use_and_unrelated_folders() {
    use moepie_core::migrate::Locate;
    let (_temp, mut env) = support::sandbox("standard");
    env.config = env.home.join("new");
    let portable = env.beside.join("data");
    fs::create_dir_all(&portable).unwrap();
    assert_eq!(env.data_root().unwrap(), portable);
    fs::write(portable.join("notes.txt"), "keep").unwrap();
    let mut ignored = 0;
    assert_eq!(
        env.data_with_notice(|| ignored += 1).unwrap(),
        (env.config.join("moepie"), Data::Empty)
    );
    assert_eq!(ignored, 1);
    assert_eq!(env.locate().unwrap(), None);
    fs::write(env.beside.join(".portable"), "").unwrap();
    assert_eq!(
        env.data_with_notice(|| panic!("explicit marker"))
            .unwrap()
            .0,
        portable
    );
    assert_eq!(fs::read(portable.join("notes.txt")).unwrap(), b"keep");
    for base in [
        env.home.clone(),
        env.home.join("Downloads"),
        env.home.join("Desktop"),
        env.home.join("Documents"),
    ] {
        env.beside = base;
        fs::create_dir_all(env.beside.join("data")).unwrap();
        assert_eq!(env.data_root().unwrap(), env.config.join("moepie"));
    }
}

#[test]
fn current_and_offline_admission_are_serialized() {
    let (_tmp, env) = support::sandbox("standard");
    let host = Control::default();
    let app = install(&env, &host);
    let root = env.data_root().unwrap();
    let job = app.migration();
    assert!(job.offline(&env, &env.beside).is_err());
    assert!(job.admit(&env, &root, Data::Current).is_err());
    let journal = root.with_file_name("moepie.moepie-upgrade.json");
    fs::write(&journal, b"interrupted").unwrap();
    assert_eq!(env.data(), Err(moepie_core::migrate::Error::Recovery));
    assert!(job.offline(&env, &root).is_err());
    fs::remove_file(journal).unwrap();
    fs::create_dir(root.join("v2")).unwrap();
    let (selected, data) = env.data().unwrap();
    assert_eq!(selected, root);
    assert_eq!(data, Data::Current);
    let lease = job.admit(&env, &root, data).unwrap();
    assert!(job.offline(&env, &root).is_err());
    assert_eq!(leases(&root), 1);
    drop(lease);
    assert_eq!(leases(&root), 0);
    let gate = job.offline(&env, &root).unwrap();
    assert!(job.admit(&env, &root, data).is_err());
    drop(gate);
    assert_eq!(leases(&root), 0);
}

#[test]
fn preview_leaves_legacy_bytes_untouched() {
    let (_tmp, env) = support::sandbox("standard");
    let host = Control::default();
    let app = install(&env, &host);
    let before = support::image(&env.config);
    app.explicit(&Command::ImportLegacy { check: true })
        .unwrap();
    assert!(!host.stopped.get());
    assert_eq!(support::image(&env.config), before);
    assert!(app.explicit(&Command::Rollback).is_err());
    assert!(app.explicit(&Command::Healthcheck).is_err());
    let journal = env.config.join("moepie.moepie-upgrade.json");
    let pending = br#"{"id":"00000000000000000000000000000000","rollback":false,"startup":[0],"log":true,"publishing":false,"snapshot":null}"#;
    fs::write(&journal, pending).unwrap();
    assert!(
        app.explicit(&Command::ImportLegacy { check: true })
            .is_err()
    );
    assert_eq!(fs::read(&journal).unwrap(), pending);
    assert!(!host.stages.borrow().contains(&Stage::Recover));
    app.explicit(&Command::ImportLegacy { check: false })
        .unwrap();
    assert!(!journal.exists());
    assert_eq!(host.stages.borrow().last(), Some(&Stage::Recover));
}

#[test]
fn physical_and_cgroup_limits() {
    let home = TestSandbox::new();
    for name in [
        "proc/self",
        "proc/sys/kernel",
        "sys/fs/cgroup/a/b",
        "sys/fs/cgroup/memory",
    ] {
        fs::create_dir_all(home.path(name)).unwrap();
    }
    let put = |file, value| fs::write(home.path(file), value).unwrap();
    put("proc/meminfo", "MemTotal: 20 kB\n");
    put("proc/sys/kernel/hostname", "local.example\n");
    let facts = || linux(home.home());
    assert_eq!(facts().memory, 20480);
    assert_eq!(facts().hostname, "local.example\n");
    put("proc/self/cgroup", "0::/a/b\n");
    put("sys/fs/cgroup/a/memory.max", "10000");
    put("sys/fs/cgroup/a/b/memory.max", "max");
    put("sys/fs/cgroup/a/b/memory.high", "9000");
    assert_eq!(facts().memory, 9000);
    put("sys/fs/cgroup/a/b/memory.high", "0");
    assert_eq!(facts().memory, 10000);
    put("proc/self/cgroup", "1:cpu,memory:/unknown");
    put("sys/fs/cgroup/memory/memory.limit_in_bytes", "3000");
    assert_eq!(facts().memory, 3000);
    fs::create_dir_all(home.path("sys/fs/cgroup/memory/unknown")).unwrap();
    put("sys/fs/cgroup/memory/unknown/memory.limit_in_bytes", "2000");
    assert_eq!(facts().memory, 2000);
}

fn assert_one_call(root: &Path) {
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    let rows = ledger
        .requests(&Default::default(), &Default::default())
        .unwrap()
        .items;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].record.input, 37);
    ledger.close().unwrap();
    let export = fs::read_to_string(root.join("usage.jsonl")).unwrap();
    assert_eq!(export.lines().count(), 1);
    assert!(export.contains("fixture-model"));
}

fn child() -> io::Result<()> {
    let paths = moepie_cli::paths()?
        .environment()
        .map_err(io::Error::other)?;
    let mut env = serve::environment(Tls::default(), Facts::default(), serve::variables)?;
    assert_eq!(env.addr, "127.0.0.1:0");
    assert_eq!(paths.config, paths.home.join(".config"));
    assert_eq!(paths.data_root().unwrap(), paths.config.join("moepie"));
    let host = Control::default();
    let (runtime, _lease) = install(&paths, &host).open()?;
    let root = paths.data_root().unwrap();
    if !root.join("moepie-upgraded.json").exists() {
        let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
        if ledger
            .requests(&Default::default(), &Default::default())
            .unwrap()
            .items
            .is_empty()
        {
            ledger
                .try_append(
                    moepie_core::usage::Record {
                        time: "2026-01-01T00:00:00Z".into(),
                        input: 37,
                        model: "fixture-model".into(),
                        ..Default::default()
                    }
                    .recorded()
                    .unwrap(),
                )
                .unwrap();
        }
        ledger.close().unwrap();
    }
    env.metadata = Some("http://127.0.0.1:0/disabled".into());
    env.wsl = Some(Arc::new(|| Ok(Default::default())));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    #[cfg(unix)]
    return rt.block_on(serve::run(runtime, env));
    #[cfg(windows)]
    {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        std::thread::spawn(move || {
            let mut buf = String::new();
            io::stdin().read_line(&mut buf).unwrap();
            assert_eq!(buf.trim(), "interrupt");
            tx.blocking_send(130).unwrap();
        });
        rt.block_on(moepie_cli::signals::drain(false, rx, |stop| {
            serve::listen(runtime, env, stop)
        }))
    }
}

#[test]
fn helper_program() -> ExitCode {
    match moepie_unit_tests::role().as_deref() {
        Some("cli-listener") => {
            let status = finish(child());
            for code in [1, 130, 143] {
                if status == ExitCode::from(code) {
                    std::process::exit(code.into());
                }
            }
            status
        }
        #[cfg(unix)]
        Some("cli-log") => {
            use moepie_cli::services::{Os, System, User};
            let paths = moepie_cli::paths().unwrap();
            let root = paths.data_root().unwrap();
            let user = User {
                paths: &paths,
                root: &root,
                os: Os::Linux,
                ops: &System { paths: &paths },
            };
            let args = moepie_cli::args::Log {
                path: false,
                lines: None,
                follow: true,
            };
            finish(moepie_cli::log::run(&user, args))
        }
        Some("second-signal") => {
            let (tx, rx) = tokio::sync::mpsc::channel(2);
            tx.try_send(130).unwrap();
            tx.try_send(143).unwrap();
            let result =
                tokio::runtime::Runtime::new()
                    .unwrap()
                    .block_on(moepie_cli::signals::drain(false, rx, |_| {
                        std::future::pending()
                    }));
            finish(result)
        }
        _ => ExitCode::SUCCESS,
    }
}

const LIMIT: Duration = Duration::from_secs(15);
#[tokio::test]
async fn second_signal_bypasses_stalled_save() {
    let child = TestSandbox::new()
        .helper("second-signal")
        .output(LIMIT)
        .await
        .unwrap();
    assert_eq!(child.status.code(), Some(143));
}

fn leases(root: &Path) -> usize {
    fs::read_dir(root.join(".moepie-runtime"))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("run-")
        })
        .count()
}

async fn cycle(home: &TestSandbox) {
    let command = || {
        home.helper("cli-listener")
            .env("MAGPIE_ADDR", "127.0.0.1:0")
    };
    let root = home.path(".config/moepie");
    let mut process = command()
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(process.stderr.take().unwrap()).lines();
    let at = timeout(LIMIT, async {
        let mut errors = vec![];
        while let Some(line) = lines.next_line().await.unwrap() {
            if let Some(s) = line.strip_prefix("gateway listening on http://") {
                assert!(
                    errors
                        .iter()
                        .any(|line: &String| line.contains("only listens on localhost")),
                    "{errors:?}"
                );
                return s.parse::<std::net::SocketAddr>().unwrap();
            }
            errors.push(line);
        }
        panic!("listener stopped: {errors:?}");
    })
    .await
    .unwrap();
    assert!(at.ip().is_loopback() && !matches!(at.port(), 0 | 3425 | 3430));
    assert_eq!(
        moepie_server::serve::gateway_pid(at).await.unwrap(),
        process.id()
    );
    assert_eq!(leases(&root), 1);
    let second = command().output(LIMIT).await.unwrap();
    assert!(!second.status.success());
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("isolate"),
        "{second:?}"
    );
    moepie_server::healthcheck(at).await.unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(process.stop(LIMIT).await.unwrap().signal(), Some(15));
    }
    #[cfg(windows)]
    {
        use tokio::io::AsyncWriteExt;
        process
            .stdin
            .take()
            .unwrap()
            .write_all(b"interrupt\n")
            .await
            .unwrap();
        assert_eq!(
            timeout(LIMIT, process.wait())
                .await
                .unwrap()
                .unwrap()
                .code(),
            Some(130)
        );
    }
    assert_eq!(
        lines.next_line().await.unwrap().as_deref(),
        Some("gateway stopped")
    );
    assert_eq!(leases(&root), 0);
    check_saved_state(&root);
}

fn check_saved_state(root: &Path) {
    for file in [
        "providers.json",
        "groups.json",
        "gateway.json",
        access::FILE_NAME,
    ] {
        assert!(root.join("v2").join(file).is_file(), "{file}");
    }
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    let rows = ledger
        .requests(&Default::default(), &Default::default())
        .unwrap()
        .items;
    if root.join("moepie-upgraded.json").exists() {
        assert_eq!(rows.len(), 2);
        let totals = ledger.totals(&Default::default()).unwrap();
        assert_eq!(
            (totals.input, totals.output, totals.cost_usd),
            (22, 9, Some(0.5))
        );
    } else {
        assert_eq!(rows.len(), 1);
    }
    ledger.close().unwrap();
    if !root.join("moepie-upgraded.json").exists() {
        assert_one_call(root);
    }
    assert_eq!(
        fs::read(root.join("usage.jsonl")).unwrap(),
        fs::read(root.join("v2/usage.jsonl")).unwrap()
    );
}

#[tokio::test]
async fn probe_requires_gateway_identity_and_valid_pid() {
    use tokio::{io::AsyncWriteExt, net::TcpListener};
    for (body, expected) in [
        (r#"{"name":"other","pid":42}"#, None),
        (r#"{"name":"magpie"}"#, Some(None)),
        (r#"{"name":"magpie","pid":0}"#, Some(None)),
        (r#"{"name":"magpie","pid":4294967296}"#, Some(None)),
        (r#"{"name":"magpie","pid":42}"#, Some(Some(42))),
    ] {
        let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = socket.local_addr().unwrap();
        assert!(!matches!(at.port(), 3425 | 3430));
        let reply = async {
            let (s, _) = socket.accept().await.unwrap();
            let mut s = BufReader::new(s);
            let headers = &mut s;
            let mut line = String::new();
            headers.read_line(&mut line).await.unwrap();
            assert_eq!(line, "GET / HTTP/1.1\r\n");
            for _ in 0..32 {
                line.clear();
                headers.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            s.write_all(response.as_bytes()).await.unwrap();
        };
        let check = moepie_server::serve::gateway_pid(at);
        let ((), result) = timeout(LIMIT, async { tokio::join!(reply, check) })
            .await
            .unwrap();
        assert_eq!(result.ok(), expected);
    }
}

#[tokio::test]
async fn first_start_second_writer_signal_and_reopen() {
    let home = TestSandbox::new();
    cycle(&home).await;
    let file = home.path(".config/moepie/v2/gateway.json");
    let before = fs::read(&file).unwrap();
    cycle(&home).await;
    assert_eq!(fs::read(file).unwrap(), before);
}

#[tokio::test]
async fn auto_upgrade_then_serve_with_registered_steps() {
    let home = TestSandbox::new();
    let root = home.path(".config/moepie");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("settings.json"), "{\"port\":12345}").unwrap();
    let usage = include_bytes!("../../fixtures/legacy/standard/usage.jsonl");
    fs::write(root.join("usage.jsonl"), usage).unwrap();
    assert!(!standard_steps().is_empty());
    cycle(&home).await;
    assert!(root.join("moepie-upgraded.json").exists());
    assert_eq!(fs::read(root.join("usage.jsonl")).unwrap(), usage);
    assert!(
        fs::read_to_string(root.join("v2/migration.txt"))
            .unwrap()
            .contains("Usage:")
    );
    cycle(&home).await;
    let env = Environment {
        home: home.home().to_owned(),
        app_data: home.path("AppData/Roaming"),
        beside: home.path("bin"),
        config: home.path(".config"),
        docker: None,
    };
    install(&env, &Control::default())
        .explicit(&Command::Rollback)
        .unwrap();
    assert_eq!(env.data().unwrap(), (root.clone(), Data::Legacy));
    assert!(!root.join("v2").exists());
    assert_eq!(
        fs::read(root.join("settings.json")).unwrap(),
        br#"{"port":12345}"#
    );
    assert_eq!(fs::read(root.join("usage.jsonl")).unwrap(), usage);
}
