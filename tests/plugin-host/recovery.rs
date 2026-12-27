//! A copy of this test binary rejects Bun's --no-install and exits immediately.
//! A second cache slot contains the real local Bun. No downloads are possible.
use super::*;
use serde_json::Value;
use std::path::Path;

const NEW: &str = "9.9.9";
const OLD: &str = "1.4.3";

fn runtime(s: &TestSandbox) -> Runtime {
    let mut rt = Runtime::new(
        env(s),
        reqwest::Client::builder().no_proxy().build().unwrap(),
    );
    rt.sources.release.clear();
    rt.sources.mirror.clear();
    fs::create_dir_all(rt.root()).unwrap();
    rt
}
fn exe(rt: &Runtime, v: &str) -> PathBuf {
    rt.root().join(v).join(bun::EXE)
}
fn install(rt: &Runtime, v: &str, src: &Path) {
    let file = exe(rt, v);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    if fs::hard_link(src, &file).is_err() {
        fs::copy(src, &file).unwrap();
    }
}
async fn local(rt: &Runtime) -> (PathBuf, String) {
    let out = rt
        .env
        .command(&path(), &rt.root())
        .args([
            "--no-install",
            "-e",
            "console.log(JSON.stringify([process.execPath,Bun.version]))",
        ])
        .output(Duration::from_secs(10))
        .await
        .unwrap();
    assert!(out.status.success());
    serde_json::from_slice(&out.stdout).unwrap()
}
#[tokio::test]
async fn home_bun_recovers_without_path_or_a_trial_directory() {
    let s = TestSandbox::new();
    let mut rt = runtime(&s);
    let (src, v) = local(&rt).await;
    let dir = s.path(".bun/bin");
    fs::create_dir_all(&dir).unwrap();
    let file = dir.join(bun::EXE.trim_start_matches("magpie-"));
    if fs::hard_link(&src, &file).is_err() {
        fs::copy(&src, &file).unwrap();
    }
    rt.env
        .vars
        .retain(|(k, _)| !k.eq_ignore_ascii_case(std::ffi::OsStr::new("PATH")));
    rt.sources.checksums.clear();
    fs::remove_dir(rt.root()).unwrap();
    let cached = rt.ready().await.unwrap();
    assert_eq!(cached, exe(&rt, &v));
    assert!(cached.is_file());
    assert_eq!(rt.ensure().await.unwrap(), cached);
}

fn record(rt: &Runtime, previous: Option<&str>) -> Vec<u8> {
    let mut value = json!({"current":NEW,"checked":"2026-01-02T03:04:05Z","bad":["8.0.0"]});
    if let Some(v) = previous {
        value["previous"] = v.into();
    }
    let bytes = serde_json::to_vec(&value).unwrap();
    fs::write(rt.root().join("state.json"), &bytes).unwrap();
    bytes
}
fn state(rt: &Runtime) -> Vec<u8> {
    fs::read(rt.root().join("state.json")).unwrap()
}
async fn managed(rt: &Runtime, sources: &[&str]) -> Host {
    let store = Store::new(rt.clone());
    let mut init = store.init(&rt.root(), Default::default()).unwrap();
    init.plugins = sources
        .iter()
        .enumerate()
        .map(|(i, source)| {
            let target = rt.root().join(format!("fixture{i}.ts"));
            fs::write(&target, source).unwrap();
            Plugin {
                spec: format!("test-{i}"),
                target: target.to_string_lossy().into_owned(),
                options: None,
            }
        })
        .collect();
    store.host(init, Arc::new(|_| {})).await.unwrap()
}
const GOOD: &str = "export default ()=>({auth:{provider:'survivor'}})";
const EXIT: &str = "export default ()=>process.exit(7)";

#[tokio::test]
async fn startup_exit_rolls_back_only_after_success() {
    for previous in [Some(OLD), None] {
        let s = TestSandbox::new();
        let rt = runtime(&s);
        let v = previous.unwrap_or(bun::VERSION);
        install(&rt, NEW, &std::env::current_exe().unwrap());
        install(&rt, v, &local(&rt).await.0);
        record(&rt, previous);
        let h = managed(&rt, &[GOOD]).await;
        let result = h.get().await;
        h.shutdown().await.unwrap();
        assert_eq!(result.unwrap().plugins[0].provides, ["survivor"]);
        let saved: Value = serde_json::from_slice(&state(&rt)).unwrap();
        assert_eq!(saved["bad"], json!(["8.0.0", NEW]));
        assert_eq!(saved["checked"], "2026-01-02T03:04:05Z");
        assert!(saved.get("previous").is_none());
        assert_eq!(saved["current"].as_str(), previous);
        assert_eq!(rt.ensure().await.unwrap(), exe(&rt, v));
        assert!(!rt.root().join(NEW).exists());
    }
}

#[tokio::test]
async fn unsuccessful_fallback_keeps_state_and_original_error() {
    let s = TestSandbox::new();
    let rt = runtime(&s);
    install(&rt, NEW, &std::env::current_exe().unwrap());
    install(&rt, OLD, &std::env::current_exe().unwrap());
    let before = record(&rt, Some(OLD));
    for i in 0..2 {
        if i == 1 {
            fs::remove_file(exe(&rt, OLD)).unwrap();
            fs::write(exe(&rt, OLD), b"not executable").unwrap();
        }
        let h = managed(&rt, &[GOOD]).await;
        let result = h.get().await;
        h.shutdown().await.unwrap();
        assert!(matches!(result, Err(Failure::Exit)));
        assert_eq!(state(&rt), before);
        assert!(exe(&rt, NEW).exists());
    }
}

#[tokio::test]
async fn explicit_bun_and_spawn_errors_never_roll_back() {
    let s = TestSandbox::new();
    let mut rt = runtime(&s);
    install(&rt, OLD, &local(&rt).await.0);
    install(&rt, NEW, &std::env::current_exe().unwrap());
    let before = record(&rt, Some(OLD));
    rt.env
        .vars
        .push(("MAGPIE_BUN".into(), exe(&rt, NEW).into_os_string()));
    let h = managed(&rt, &[GOOD]).await;
    let result = h.get().await;
    h.shutdown().await.unwrap();
    assert!(matches!(result, Err(Failure::Exit)));
    assert_eq!(state(&rt), before);
    rt.env.vars.pop();
    fs::remove_file(exe(&rt, NEW)).unwrap();
    fs::write(exe(&rt, NEW), b"not executable").unwrap();
    let h = managed(&rt, &[GOOD]).await;
    let result = h.get().await;
    h.shutdown().await.unwrap();
    assert!(matches!(result, Err(Failure::Start)));
    assert_eq!(state(&rt), before);
}

#[tokio::test]
async fn plugin_exits_do_not_quarantine_bun() {
    let s = TestSandbox::new();
    let rt = runtime(&s);
    let real = local(&rt).await.0;
    for v in [NEW, OLD] {
        install(&rt, v, &real);
    }
    let before = record(&rt, Some(OLD));
    for sources in [[EXIT, GOOD], [EXIT, EXIT]] {
        let h = managed(&rt, &sources).await;
        let result = h.get().await;
        h.shutdown().await.unwrap();
        if sources[1] == GOOD {
            let reports = result.unwrap().plugins;
            assert!(!reports[0].ok);
            assert_eq!(reports[1].provides, ["survivor"]);
        } else {
            assert!(matches!(result, Err(Failure::Exit)));
        }
        assert_eq!(state(&rt), before);
        assert!(!rt.root().join(OLD).join(".host.lock").exists());
    }
}

#[cfg(unix)]
fn script(rt: &Runtime, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let file = exe(rt, NEW);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn passed_trial_then_died_before_the_first_plugin() {
    let s = TestSandbox::new();
    let rt = runtime(&s);
    install(&rt, bun::VERSION, &local(&rt).await.0);
    script(
        &rt,
        r#"if [ "$2" = "-e" ]; then echo 9.9.9; exit 0; fi
exit 3"#,
    );
    let age = Duration::from_secs(48 * 3600);
    assert_eq!(rt.upgrade(NEW, age).await.unwrap(), exe(&rt, NEW));
    let h = managed(&rt, &[EXIT, GOOD]).await;
    let result = h.get().await;
    h.shutdown().await.unwrap();
    let plugins = result.unwrap().plugins;
    assert!(!plugins[0].ok);
    assert_eq!(plugins[1].provides, ["survivor"]);
    assert_eq!(
        serde_json::from_slice::<Value>(&state(&rt)).unwrap(),
        json!({"current":bun::VERSION,"bad":[NEW]})
    );
    assert_eq!(rt.upgrade(NEW, age).await.unwrap(), exe(&rt, bun::VERSION));
}

#[cfg(unix)]
#[tokio::test]
async fn closed_stdout_with_a_live_process_is_not_a_bun_crash() {
    let s = TestSandbox::new();
    let rt = runtime(&s);
    install(&rt, OLD, &local(&rt).await.0);
    script(&rt, "exec 1>&-\nexec sleep 30");
    let before = record(&rt, Some(OLD));
    let h = managed(&rt, &[GOOD]).await;
    let result = h.get().await;
    h.shutdown().await.unwrap();
    assert!(matches!(result, Err(Failure::Exit)));
    assert_eq!(state(&rt), before);
}

#[tokio::test]
async fn fallback_rejects_quarantined_or_too_old_versions() {
    let s = TestSandbox::new();
    let rt = runtime(&s);
    let real = local(&rt).await.0;
    install(&rt, NEW, &std::env::current_exe().unwrap());
    for v in ["8.0.0", "1.4.1"] {
        install(&rt, v, &real);
        let before = record(&rt, Some(v));
        let h = managed(&rt, &[GOOD]).await;
        let result = h.get().await;
        h.shutdown().await.unwrap();
        assert!(matches!(result, Err(Failure::Exit)));
        assert_eq!(state(&rt), before);
    }
}

#[tokio::test]
async fn upgrade_prunes_only_unused_version_directories() {
    let s = TestSandbox::new();
    let rt = runtime(&s);
    let (real, v) = local(&rt).await;
    let root = rt.root();
    install(&rt, "7.0.1", &real);
    let selection = root.join("state.json");
    fs::write(&selection, r#"{"current":"7.0.1"}"#).unwrap();
    let h = managed(&rt, &[GOOD]).await;
    let pid = h.get().await.unwrap().pid;
    // Simulate a second update while an older generation still has work.
    fs::write(&selection, r#"{"previous":"7.0.1"}"#).unwrap();
    install(&rt, bun::VERSION, &real);
    if v != bun::VERSION {
        install(&rt, &v, &real);
    }
    let others = ["install-cache", "musl", "2.0", "3.4.5-dev", "1.2.3.4"];
    for other in others {
        fs::create_dir(root.join(other)).unwrap();
    }
    fs::write(root.join("4.5.6"), b"keep").unwrap();
    fs::create_dir(root.join("0.1.2")).unwrap();
    fs::write(s.path("sentinel"), b"untouched").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(s.home(), root.join("2.3.4")).unwrap();
        std::os::unix::fs::symlink(s.home(), root.join("0.1.2/child")).unwrap();
    }
    let age = Duration::from_secs(48 * 3600);
    let upgraded = if v == bun::VERSION {
        // At the exact floor use a failing trial to trigger collection.
        fs::write(&selection, r#"{}"#).unwrap();
        install(&rt, NEW, &real);
        rt.upgrade(NEW, age).await.unwrap()
    } else {
        rt.upgrade(&v, age).await.unwrap()
    };
    let live = exe(&rt, "7.0.1").is_file();
    let active = h.set_provider_options(Default::default()).await;
    h.shutdown().await.unwrap();
    assert!(live);
    assert_eq!(active.unwrap().pid, pid);
    assert_eq!(fs::read(s.path("sentinel")).unwrap(), b"untouched");
    assert_eq!(upgraded, exe(&rt, &v));
    assert!(!root.join("0.1.2").exists());
    assert!(exe(&rt, bun::VERSION).is_file());
    assert!(upgraded.is_file());
    assert_eq!(fs::read(root.join("4.5.6")).unwrap(), b"keep");
    for other in others {
        assert!(root.join(other).is_dir());
    }
    #[cfg(unix)]
    assert!(root.join("2.3.4").is_symlink());
    install(&rt, "9.9.8", &real);
    rt.upgrade("9.9.8", age).await.unwrap();
    assert!(!root.join("7.0.1").exists());
    assert!(upgraded.is_file() && exe(&rt, bun::VERSION).is_file());
}
