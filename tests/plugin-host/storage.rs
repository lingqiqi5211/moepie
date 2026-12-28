use moepie_core::plugins::{
    bun::{self, Runtime},
    environment::{Environment, heavy_bound, memory_limit},
    store::*,
    *,
};
use moepie_unit_tests::TestSandbox;
use serde_json::json;
use std::{fs, path::Path, time::Duration};
use tokio::time::Instant;

fn env(s: &TestSandbox) -> Environment {
    Environment {
        root: s.path("data"),
        cache: s.path("cache"),
        vars: s.environment(),
    }
}
fn store(s: &TestSandbox) -> Store {
    Store::new(Runtime::new(
        env(s),
        reqwest::Client::builder().no_proxy().build().unwrap(),
    ))
}
#[test]
fn release_targets_are_pinned_including_musl_and_android() {
    let mut names = vec![];
    for (os, musl, expected) in [
        ("macos", false, "darwin"),
        ("linux", false, "linux"),
        ("linux", true, "linux-musl"),
        ("android", false, "linux-android"),
        ("windows", false, "windows"),
    ] {
        for arch in ["x86_64", "aarch64"] {
            let target = bun::target(os, arch, musl).unwrap();
            let (platform, abi) = expected.split_once('-').unwrap_or((expected, ""));
            let cpu = if arch == "x86_64" { "x64" } else { arch };
            let baseline = if arch == "x86_64" && os != "macos" {
                "-baseline"
            } else {
                ""
            };
            assert_eq!(
                target,
                format!(
                    "bun-{platform}-{cpu}{}{abi}{baseline}",
                    if abi.is_empty() { "" } else { "-" }
                )
            );
            let sum = &bun::SOURCES.checksums[&target];
            assert_eq!(sum.len(), 64);
            assert!(sum.bytes().all(|b| b.is_ascii_hexdigit()));
            names.push(target);
        }
    }
    assert_eq!(names.len(), bun::SOURCES.checksums.len());
    assert_eq!(bun::target("linux", "x86", false), None);
    assert_eq!(bun::target("other", "arm64", false), None);
    assert_eq!(
        bun::EXE,
        if cfg!(windows) {
            "magpie-bun.exe"
        } else {
            "magpie-bun"
        }
    );
}
#[test]
fn runtime_libc_selects_the_cache_and_release_together() {
    let s = TestSandbox::new();
    let rt = store(&s).runtime;
    let root = s.path("cache/bun");
    fs::create_dir_all(s.path("lib")).unwrap();
    for (arch, loader, asset) in [
        (
            "x86_64",
            "lib/libc.musl-x86_64.so.1",
            "bun-linux-x64-musl-baseline",
        ),
        (
            "aarch64",
            "lib/libc.musl-aarch64.so.1",
            "bun-linux-aarch64-musl",
        ),
    ] {
        assert_eq!(
            rt.platform("linux", arch, s.home()),
            (root.clone(), bun::target("linux", arch, false))
        );
        fs::write(s.path(loader), []).unwrap();
        assert_eq!(
            rt.platform("linux", arch, s.home()),
            (root.join("musl"), Some(asset.into()))
        );
        assert_eq!(
            rt.platform("android", arch, s.home()),
            (root.clone(), bun::target("android", arch, false))
        );
        fs::remove_file(s.path(loader)).unwrap();
    }
}

#[tokio::test]
async fn old_bun_cache_is_renamed_without_network() {
    let s = TestSandbox::new();
    let mut rt = store(&s).runtime;
    rt.sources.release.clear();
    let dir = rt.root().join(bun::VERSION);
    fs::create_dir_all(&dir).unwrap();
    let old = dir.join(if cfg!(windows) { "bun.exe" } else { "bun" });
    fs::write(&old, b"fixture").unwrap();
    assert!(rt.upgrade_eligible());
    assert!(old.is_file());
    assert!(!dir.join(bun::EXE).exists());
    let exe = rt.ensure().await.unwrap();
    assert_eq!(exe, dir.join(bun::EXE));
    assert_eq!(fs::read(exe).unwrap(), b"fixture");
    assert!(!old.exists());
}
#[tokio::test]
async fn system_trust_is_passed_to_the_child_and_respects_overrides() {
    let s = TestSandbox::new();
    let mut env = env(&s);
    for custom in [false, true] {
        if custom {
            env.vars.extend([
                ("NODE_USE_SYSTEM_CA".into(), "0".into()),
                ("NODE_EXTRA_CA_CERTS".into(), "fixture.pem".into()),
            ]);
        }
        let out=env.command(Path::new(if cfg!(windows){"python"}else{"python3"}),s.home()).args(["-I","-c","import os; print(os.getenv('NODE_USE_SYSTEM_CA'),os.getenv('NODE_EXTRA_CA_CERTS',''))"]).output(Duration::from_secs(5)).await.unwrap();
        assert!(out.status.success());
        let line = String::from_utf8(out.stdout).unwrap();
        if custom {
            assert_eq!(line.trim(), "0 fixture.pem");
        } else {
            assert!(line.starts_with("1 "));
            if cfg!(target_os = "linux") {
                assert!(Path::new(line[2..].trim()).is_file());
            }
        }
    }
}
#[test]
fn least_cgroup_limit_including_parents_and_v1() {
    let s = TestSandbox::new();
    fs::create_dir_all(s.path("proc/self")).unwrap();
    fs::create_dir_all(s.path("sys/fs/cgroup/x/y")).unwrap();
    fs::write(s.path("proc/meminfo"), "MemTotal: 2048000 kB").unwrap();
    fs::write(s.path("proc/self/cgroup"), "0::/x/y").unwrap();
    fs::write(s.path("sys/fs/cgroup/x/y/memory.max"), "max").unwrap();
    fs::write(s.path("sys/fs/cgroup/x/memory.high"), "536870912").unwrap();
    assert_eq!(heavy_bound(memory_limit(s.home())), 256);
    fs::create_dir_all(s.path("sys/fs/cgroup/memory")).unwrap();
    fs::write(
        s.path("sys/fs/cgroup/memory/memory.limit_in_bytes"),
        "280000000",
    )
    .unwrap();
    fs::write(s.path("proc/self/cgroup"), "4:memory:/outside").unwrap();
    assert_eq!(heavy_bound(memory_limit(s.home())), 133);
    assert_eq!(heavy_bound(None), 512);
    assert_eq!(heavy_bound(Some(16 << 20)), 128);
    assert_eq!(heavy_bound(Some(4096 << 20)), 512);
}
#[test]
fn model_load_scopes_age_and_caps() {
    let mut map = loads::Loads::default();
    let t = Instant::now();
    let mut set = |account: &str, value| {
        map.note(
            "p".into(),
            account.into(),
            [("MoDel".into(), value)].into(),
            t,
        )
    };
    set("", 15000.);
    set("p", 7.);
    set("other", 8.);
    for i in 1..=200 {
        set(&format!("p#{i}"), 9.);
    }
    assert_eq!(map.get("p", "p", "model@100", t).unwrap().0, 7.);
    assert_eq!(map.get("p", "other", "model", t).unwrap().0, 10000.);
    assert_eq!(map.get("p", "p#199", "model", t).unwrap().0, 9.);
    assert_eq!(map.get("p", "p#200", "model", t).unwrap().0, 10000.);
    map.note("p".into(), "p".into(), [("model".into(), -1.)].into(), t);
    assert_eq!(
        map.get("p", "p", "model", t + Duration::from_secs(300))
            .unwrap()
            .0,
        10000.
    );
    assert!(
        map.get("p", "p", "model", t + Duration::from_secs(301))
            .is_none()
    );
    map.note(
        "q".into(),
        "".into(),
        (0..1050).map(|i| (i.to_string(), 1.)).collect(),
        t + Duration::from_secs(310),
    );
    assert_eq!(map.fresh(t + Duration::from_secs(310)).count(), 1000);
}
#[test]
fn legacy_list_backup_and_registry_precedence() {
    let s = TestSandbox::new();
    let mut store = store(&s);
    let root = &store.runtime.env.root;
    fs::create_dir_all(root.join("plugins")).unwrap();
    fs::write(root.join("plugins.json"), "{").unwrap();
    fs::write(
        root.join("plugins.json.bak"),
        json!({"plugins":[{"spec":"@magpie-community/a@latest","future":1}],"keep":2}).to_string(),
    )
    .unwrap();
    assert!(store.read().unwrap().plugins[0].automatic());
    store.change(|list| list.plugins[0].off = true).unwrap();
    let read = store.read().unwrap();
    assert!(!read.plugins[0].automatic());
    assert_eq!(read.plugins[0].extra["future"], 1);
    assert_eq!(read.extra["keep"], 2);
    fs::write(
        root.join("plugins/.npmrc"),
        "registry=https://a.test/\n@scope:registry=https://b.test/",
    )
    .unwrap();
    assert_eq!(store.registry_for("a").unwrap().base, "https://a.test");
    store.registry = Some("https://c.test/".into());
    assert_eq!(
        store.registry_for("@scope/pkg").unwrap().base,
        "https://b.test"
    );
    assert_eq!(store.registry_for("abc").unwrap().base, "https://c.test");
    for bad in [
        "file:///x",
        "https://token@a.test",
        "https://a.test/?x",
        "https://a.test/#x",
    ] {
        assert!(Registry::clean(bad).is_err());
    }
}
#[test]
fn legacy_null_lists_and_repository_userinfo() {
    let s = TestSandbox::new();
    let store = store(&s);
    let path = store.runtime.env.root.join("plugins.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, r#"{"plugins":null,"config":null,"prefer":null}"#).unwrap();
    assert!(store.read().unwrap().plugins.is_empty());
    let old = "git+https://name:fixture-secret@repo.test/p.git";
    let clean = "git+https://repo.test/p.git";
    fs::write(
        &path,
        json!({"plugins":[{"spec":old},{"spec":clean}],"prefer":{"p":old}}).to_string(),
    )
    .unwrap();
    let list = store.read().unwrap();
    assert_eq!(list.plugins.len(), 1);
    assert_eq!(list.plugins[0].spec, clean);
    assert_eq!(list.prefer["p"], clean);
    store.change(|l| l.plugins[0].off = true).unwrap();
    assert!(!fs::read_to_string(path).unwrap().contains("fixture-secret"));
    let state: Updates = serde_json::from_str(r#"{"waiting":null,"updated":null}"#).unwrap();
    assert!(state.waiting.is_empty() && state.updated.is_empty());
}

#[test]
fn resolution_and_git_credentials_are_safe() {
    let market = [Listing {
        package: "@magpie-community/middleware-foo".into(),
        aliases: vec!["Foo Bar".into()],
    }];
    assert_eq!(
        resolve("foo@1.2.3", Some(&market)).unwrap(),
        "@magpie-community/middleware-foo@1.2.3"
    );
    assert_eq!(resolve("FooBar", Some(&market)).unwrap(), market[0].package);
    assert!(resolve("foo", None).is_err());
    assert_eq!(resolve("npm:foo", None).unwrap(), "foo");
    assert_eq!(
        clean_spec("git+https://fixture@repo.test/a.git").unwrap(),
        "git+https://repo.test/a.git"
    );
    assert!(clean_spec("git+https://u:fixture@repo.test/a.git").is_err());
    for (spec, choice, auto) in [
        ("a", "", false),
        ("a", "on", true),
        ("a@1", "on", false),
        ("./a", "on", false),
        ("owner/repo", "", false),
        ("@magpie-community/p", "off", false),
    ] {
        assert_eq!(
            Entry {
                spec: spec.into(),
                auto_update: choice.into(),
                ..Entry::default()
            }
            .automatic(),
            auto
        );
    }
}
