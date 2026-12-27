use super::*;
use axum::{Router, response::Json, routing::get};
use std::io::Write;

#[path = "registry.rs"]
mod registry_tests;

fn tar(package: &str, version: &str) -> Vec<u8> {
    tar_with(package, version, json!({}))
}
fn tar_with(package: &str, version: &str, dependencies: serde_json::Value) -> Vec<u8> {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let manifest = json!({
        "name": package, "version": version, "main": "index.js",
        "dependencies": dependencies,
        "scripts": {"postinstall":"exit 1"}
    })
    .to_string();
    for (name, data) in [
        ("package/package.json", manifest.as_str()),
        (
            "package/index.js",
            "export default ()=>({auth:{provider:'installed'}})",
        ),
    ] {
        let mut header = [0u8; 512];
        header[..name.len()].copy_from_slice(name.as_bytes());
        header[100..108].copy_from_slice(b"0000644\0");
        header[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        header[148..156].fill(b' ');
        header[156] = b'0';
        header[257..265].copy_from_slice(b"ustar\x0000");
        let sum: usize = header.iter().map(|&n| usize::from(n)).sum();
        header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        gzip.write_all(&header).unwrap();
        gzip.write_all(data.as_bytes()).unwrap();
        gzip.write_all(&vec![0; (512 - data.len() % 512) % 512])
            .unwrap();
    }
    gzip.write_all(&[0; 1024]).unwrap();
    gzip.finish().unwrap()
}
#[tokio::test]
async fn community_fallback_requires_the_index_digest() {
    const NAME: &str = "@magpie-community/fixture";
    let s = TestSandbox::new();
    let mut env = env(&s);
    env.vars
        .push(("MAGPIE_BUN".into(), path().into_os_string()));
    let fixture = tar(NAME, "1.0.0");
    fs::write(s.path("fixture.tgz"), &fixture).unwrap();
    let hash = env.command(&path(), s.home())
        .args(["--no-install", "-e", "console.log(new Bun.CryptoHasher('sha512').update(await Bun.file('fixture.tgz').arrayBuffer()).digest('base64'))"])
        .output(Duration::from_secs(5)).await.unwrap();
    assert!(hash.status.success());
    let integrity = format!("sha512-{}", String::from_utf8(hash.stdout).unwrap().trim());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(![3425, 3430].contains(&addr.port()));
    let base = format!("http://{addr}");
    let index = json!({"packages":{(NAME):{"latest":"1.0.0","versions":{
        "1.0.0":{"file":"tgz/plugin.tgz","integrity":integrity}
    }}}});
    let app = Router::new()
        .route(
            "/dist/index.json",
            get(move || async move { Json(index.clone()) }),
        )
        .route("/dist/tgz/plugin.tgz", get(move || async move { fixture }))
        .route(
            "/bad/index.json",
            get(|| async {
                Json(json!({"packages":{(NAME):{"latest":"1.0.0","versions":{
                    "1.0.0":{"file":"tgz/plugin.tgz","integrity":"sha512-bad"}
                }}}}))
            }),
        )
        .route("/bad/tgz/plugin.tgz", get(|| async { "tampered" }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut rt = Runtime::new(env, reqwest::Client::builder().no_proxy().build().unwrap());
    rt.sources.npm = base.clone();
    rt.sources.dist = format!("{base}/bad");
    let mut store = Store::new(rt);
    store.registry = Some(base.clone());
    let err = store.add_exact(NAME).await.err().unwrap();
    assert!(err.to_string().contains("integrity mismatch"), "{err}");
    assert!(store.read().unwrap().plugins.is_empty());
    assert!(
        !store
            .runtime
            .env
            .root
            .join("plugins/dist/plugin.tgz")
            .exists()
    );
    store.runtime.sources.dist = format!("{base}/dist");
    let added = store.add_exact(NAME).await.unwrap();
    assert_eq!(store.installed(&added.spec).as_deref(), Some("1.0.0"));
    server.abort();
    let _ = server.await;
}

async fn registry(s: &TestSandbox, latest: &'static str) -> (Store, tokio::task::JoinHandle<()>) {
    let mut env = env(s);
    env.vars
        .push(("MAGPIE_BUN".into(), path().into_os_string()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(![3425, 3430].contains(&addr.port()));
    let base = format!("http://{addr}");
    let manifest = |v: &str| json!({"name":"fixture-plugin","version":v,"dist":{"tarball":format!("{base}/{v}.tgz")}});
    let mut versions = json!({"name":"fixture-plugin","dist-tags":{"latest":latest},"versions":{}});
    let mut app = Router::new();
    for v in [
        "1.0.0",
        "2.0.0",
        "3.0.0-beta.2",
        "3.0.0-beta.9",
        "3.0.0-beta.10",
        "3.0.0",
    ] {
        versions["versions"][v] = manifest(v);
        app = app.route(
            &format!("/{v}.tgz"),
            get(move || async move { tar("fixture-plugin", v) }),
        );
    }
    let app = app
        .route(
            "/fixture-plugin",
            get(move || async move { Json(versions) }),
        )
        .route(
            "/fixture-plugin/latest",
            get(move || async move { Json(json!({"version":latest})) }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut rt = Runtime::new(env, reqwest::Client::builder().no_proxy().build().unwrap());
    rt.sources.dist.clear();
    rt.sources.npm = base.clone();
    rt.sources.release.clear();
    let mut store = Store::new(rt);
    store.registry = Some(base);
    (store, server)
}

#[tokio::test]
async fn dist_prunes_only_unreferenced_archives() {
    let s = TestSandbox::new();
    let (store, server) = registry(&s, "2.0.0").await;
    let dir = s.path("data/plugins/dist");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("orphan.tgz"), b"old").unwrap();
    fs::write(dir.join("keep.txt"), b"keep").unwrap();
    fs::write(dir.join("keep.tgz"), tar("kept", "1.0.0")).unwrap();
    fs::write(
        dir.parent().unwrap().join("package.json"),
        br#"{"dependencies":{"kept":"./dist/keep.tgz"}}"#,
    )
    .unwrap();
    store.add_exact("fixture-plugin").await.unwrap();
    server.abort();
    let _ = server.await;
    assert!(!dir.join("orphan.tgz").exists());
    assert_eq!(fs::read(dir.join("keep.txt")).unwrap(), b"keep");
    assert_eq!(
        fs::read(dir.join("keep.tgz")).unwrap(),
        tar("kept", "1.0.0")
    );
}

#[cfg(unix)]
#[tokio::test]
async fn dist_keeps_both_lock_and_manifest_references() {
    use std::os::unix::fs::PermissionsExt;
    let s = TestSandbox::new();
    let (mut store, server) = registry(&s, "2.0.0").await;
    let dir = s.path("data/plugins");
    fs::create_dir_all(dir.join("dist")).unwrap();
    let exe = s.path("bun-keeps-lock");
    fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    store
        .runtime
        .env
        .vars
        .push(("MAGPIE_BUN".into(), exe.into_os_string()));
    fs::write(
        dir.join("package.json"),
        br#"{"dependencies":{"other":"file:dist/manifest.tgz"}}"#,
    )
    .unwrap();
    fs::write(
        dir.join("bun.lock"),
        br#"{"packages":{"@corp/locked":["@corp/locked@./dist/locked.tgz",{}]}}"#,
    )
    .unwrap();
    for name in ["manifest.tgz", "locked.tgz", "unused.tgz"] {
        fs::write(dir.join("dist").join(name), b"fixture").unwrap();
    }
    std::os::unix::fs::symlink(dir.join("package.json"), dir.join("dist/link.tgz")).unwrap();
    let plugin = store.target("fixture-plugin").unwrap();
    fs::create_dir_all(&plugin).unwrap();
    fs::write(plugin.join("index.js"), b"export default ()=>({})").unwrap();
    store.add_exact("fixture-plugin").await.unwrap();
    server.abort();
    let _ = server.await;
    assert!(dir.join("dist/locked.tgz").exists());
    assert!(dir.join("dist/manifest.tgz").exists());
    assert!(dir.join("dist/link.tgz").is_symlink());
    assert!(!dir.join("dist/unused.tgz").exists());
}

#[tokio::test]
async fn dist_reconciles_stale_package_resolution() {
    let s = TestSandbox::new();
    let (store, server) = registry(&s, "2.0.0").await;
    let dir = s.path("data/plugins");
    fs::create_dir_all(dir.join("dist")).unwrap();
    for (file, v) in [("old", "1.0.0"), ("new", "2.0.0")] {
        fs::write(dir.join(format!("dist/{file}.tgz")), tar("kept", v)).unwrap();
    }
    fs::write(
        dir.join("package.json"),
        br#"{"name":"magpie-plugins","dependencies":{"kept":"./dist/old.tgz"}}"#,
    )
    .unwrap();
    store.add_exact("fixture-plugin@1.0.0").await.unwrap();
    assert_eq!(store.installed("kept").as_deref(), Some("1.0.0"));
    // Simulate #3622. Only the packages section still resolves the old tarball.
    fs::write(dir.join("dist/new.tgz"), tar("kept", "2.0.0")).unwrap();
    let lock = fs::read_to_string(dir.join("bun.lock")).unwrap();
    let (head, packages) = lock.split_once("\"packages\":").unwrap();
    assert!(packages.contains("dist/old.tgz"));
    fs::write(
        dir.join("bun.lock"),
        format!(
            "{}\"packages\":{packages}",
            head.replace("old.tgz", "new.tgz")
        ),
    )
    .unwrap();
    let pj = dir.join("package.json");
    fs::write(
        &pj,
        fs::read_to_string(&pj)
            .unwrap()
            .replace("old.tgz", "new.tgz"),
    )
    .unwrap();
    fs::remove_dir_all(dir.join("node_modules")).unwrap();
    store.add_exact("fixture-plugin@2.0.0").await.unwrap();
    server.abort();
    let _ = server.await;
    assert_eq!(store.installed("kept").as_deref(), Some("2.0.0"));
    assert!(
        !fs::read_to_string(dir.join("bun.lock"))
            .unwrap()
            .contains("dist/old.tgz")
    );
}

fn track_latest(store: &Store) {
    store
        .change(|list| {
            list.plugins[0].spec = "fixture-plugin@latest".into();
            list.plugins[0].auto_update = "on".into();
        })
        .unwrap();
}

#[tokio::test]
async fn prerelease_must_not_downgrade() {
    let s = TestSandbox::new();
    let (store, server) = registry(&s, "2.0.0").await;
    store
        .add_exact("fixture-plugin@3.0.0-beta.2")
        .await
        .unwrap();
    track_latest(&store);
    let now = "2026-12-27T08:00:00Z".parse().unwrap();
    let busy = store.check_updates(now, true).await.unwrap();
    let idle = store.check_updates(now, false).await.unwrap();
    server.abort();
    let _ = server.await;
    assert_eq!(
        store.installed("fixture-plugin").as_deref(),
        Some("3.0.0-beta.2"),
        "busy waiting={}, idle updated={}",
        busy.waiting.len(),
        idle.updated.len()
    );
    assert!(busy.waiting.is_empty() && busy.updated.is_empty());
    assert!(idle.waiting.is_empty() && idle.updated.is_empty());
}

#[tokio::test]
async fn prereleases_advance_numerically_then_to_stable() {
    for (from, to) in [
        ("3.0.0-beta.9", "3.0.0-beta.10"),
        ("3.0.0-beta.10", "3.0.0"),
    ] {
        let s = TestSandbox::new();
        let (store, server) = registry(&s, to).await;
        store
            .add_exact(&format!("fixture-plugin@{from}"))
            .await
            .unwrap();
        track_latest(&store);
        let now = "2026-12-27T08:00:00Z".parse().unwrap();
        let pending = store.check_updates(now, true).await.unwrap();
        let history = store.check_updates(now, false).await.unwrap();
        server.abort();
        let _ = server.await;
        assert_eq!(pending.waiting.len(), 1, "{from} to {to}");
        assert_eq!(pending.waiting[0].latest, to);
        assert_eq!(history.updated.len(), 1);
        assert_eq!(history.updated[0].from, from);
        assert_eq!(history.updated[0].to, to);
        assert_eq!(store.installed("fixture-plugin").as_deref(), Some(to));
    }
}

#[tokio::test]
async fn stale_waiting_cannot_undo_a_newer_install() {
    let s = TestSandbox::new();
    let (store, server) = registry(&s, "2.0.0").await;
    store.add_exact("fixture-plugin@1.0.0").await.unwrap();
    store
        .change(|l| l.plugins[0].auto_update = "on".into())
        .unwrap();
    let now = "2026-12-27T08:00:00Z".parse().unwrap();
    let pinned = store.check_updates(now, false).await.unwrap();
    assert!(pinned.updated.is_empty());
    assert_eq!(pinned.waiting[0].latest, "2.0.0");
    assert_eq!(store.installed("fixture-plugin").as_deref(), Some("1.0.0"));
    track_latest(&store);
    let busy = store.check_updates(now, true).await.unwrap();
    store.add_exact("fixture-plugin@3.0.0").await.unwrap();
    track_latest(&store);
    let lock = s.path("data/plugins/bun.lock");
    let before = fs::read(&lock).unwrap();
    let result = store.update(&busy.waiting[0]).await;
    assert_eq!(store.installed("fixture-plugin").as_deref(), Some("3.0.0"));
    assert!(result.is_err());
    assert_eq!(fs::read(lock).unwrap(), before);
    // The user can still request an exact older version explicitly.
    store.add_exact("fixture-plugin@1.0.0").await.unwrap();
    assert_eq!(store.installed("fixture-plugin").as_deref(), Some("1.0.0"));
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn npm_candidates_use_the_highest_valid_source() {
    const NAME: &str = "@magpie-community/fixture";
    for (have, mirror, registry, dist, expected) in [
        (
            "3.0.0-beta.1",
            "3.0.0-beta.9",
            "3.0.0-beta.10",
            "2.0.0",
            Some("3.0.0-beta.10"),
        ),
        ("1.0.0", "2.0.0", "2.0.0-rc.1", "bad", Some("2.0.0")),
        (
            "1.0.0-alpha",
            "bad",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta+sha.1",
            Some("1.0.0-alpha.beta+sha.1"),
        ),
        (
            "1.0.0-beta.1",
            "1.0.0-alpha.3",
            "1.0.0-beta",
            "1.0.0-beta.1+build.2",
            None,
        ),
        (
            "1.0.0+build.1",
            "1.0.0+build.2",
            "1.0.0",
            "1.0.0-rc.2",
            None,
        ),
        (
            "v1.0.0",
            "dev",
            "1.0.0",
            "1.0.1+build.2",
            Some("1.0.1+build.2"),
        ),
        ("dev", "1.0.0", "2.0.0", "3.0.0", None),
        ("1.0", "1.0.0", "2.0.0", "3.0.0", None),
        ("1.0.0", "1.2", "2.0.0-../bad", "3.0.0+foo@next", None),
    ] {
        let s = TestSandbox::new();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        assert!(![3425, 3430].contains(&addr.port()));
        let app = Router::new()
            .route(
                "/mirror/{name}/latest",
                get(move || async move { Json(json!({"version":mirror})) }),
            )
            .route(
                "/npm/{name}/latest",
                get(move || async move { Json(json!({"version":registry})) }),
            )
            .route(
                "/dist/index.json",
                get(move || async move { Json(json!({"packages":{(NAME):{"latest":dist}}})) }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut rt = Runtime::new(
            env(&s),
            reqwest::Client::builder().no_proxy().build().unwrap(),
        );
        rt.mirror = true;
        rt.sources.npm_mirror = format!("http://{addr}/mirror");
        rt.sources.npm = format!("http://{addr}/npm");
        rt.sources.dist = format!("http://{addr}/dist");
        let store = Store::new(rt);
        store
            .change(|l| {
                l.plugins.push(store::Entry {
                    spec: format!("{NAME}@latest"),
                    ..Default::default()
                })
            })
            .unwrap();
        let dir = store.target(NAME).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("package.json"),
            json!({"version":have}).to_string(),
        )
        .unwrap();
        let now = "2026-12-27T08:00:00Z".parse().unwrap();
        let state = store.check_updates(now, true).await.unwrap();
        server.abort();
        let _ = server.await;
        assert_eq!(
            state.waiting.first().map(|w| w.latest.as_str()),
            expected,
            "{have}: {mirror}, {registry}, {dist}"
        );
        assert!(state.updated.is_empty());
    }
}

#[tokio::test]
async fn npm_waiting_rejects_invalid_or_equivalent_versions_before_bun() {
    let s = TestSandbox::new();
    let (store, server) = registry(&s, "2.0.0").await;
    store.add_exact("fixture-plugin@1.0.0").await.unwrap();
    track_latest(&store);
    let now = "2026-12-27T08:00:00Z".parse().unwrap();
    let mut item = store
        .check_updates(now, true)
        .await
        .unwrap()
        .waiting
        .remove(0);
    let lock = s.path("data/plugins/bun.lock");
    let before = fs::read(&lock).unwrap();
    for invalid in [
        "latest",
        "^2.0.0",
        "v2.0.0",
        " 2.0.0",
        "2.0.0\n",
        "2.0.0-",
        "2.0.0-rc..1",
        "2.0.0+",
        "2.0.0+bad@next",
        "2.0.0-foo/../../bar",
        "2.0.0+one+two",
        "9223372036854775808.0.0",
    ] {
        item.latest = invalid.into();
        assert_eq!(
            store.update(&item).await.unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput,
            "{invalid:?}"
        );
    }
    for next in ["1.0.0", "1.0.0+other"] {
        item.latest = next.into();
        assert!(store.update(&item).await.is_err());
    }
    // The old candidate has a valid version, but the installed package no longer does.
    let manifest = store.target(&item.spec).unwrap().join("package.json");
    fs::write(&manifest, br#"{"name":"fixture-plugin","version":"dev"}"#).unwrap();
    item.latest = "2.0.0".into();
    assert!(store.update(&item).await.is_err());
    assert_eq!(store.installed(&item.spec).as_deref(), Some("dev"));
    assert_eq!(fs::read(lock).unwrap(), before);
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn manual_update_unpins_only_after_install_and_repairs_latest() {
    let s = TestSandbox::new();
    let (store, server) = registry(&s, "2.0.0").await;
    let pin = "fixture-plugin@1.0.0";
    store.add_exact(pin).await.unwrap();
    store
        .change(|list| {
            list.plugins[0].auto_update = "on".into();
            list.plugins[0].options = Some(Config::from_iter([("k".into(), json!(42))]));
            list.prefer.insert("provider".into(), pin.into());
        })
        .unwrap();
    let now = "2026-12-27T08:00:00Z".parse().unwrap();
    let state = store.check_updates(now, false).await.unwrap();
    assert!(state.updated.is_empty());
    assert_eq!(store.installed(pin).as_deref(), Some("1.0.0"));
    assert!(store.read().unwrap().plugins[0].pinned());
    let mut waiting = state.waiting[0].clone();
    waiting.latest = "9.9.9".into();
    assert!(store.update(&waiting).await.is_err());
    assert_eq!(store.read().unwrap().prefer["provider"], pin);
    store.update(&state.waiting[0]).await.unwrap();
    assert_eq!(store.installed(pin).as_deref(), Some("2.0.0"));
    let list = store.read().unwrap();
    fs::remove_dir_all(store.target(pin).unwrap()).unwrap();
    assert_eq!(store.repair_missing().await.unwrap(), 1);
    server.abort();
    let _ = server.await;
    assert_eq!(store.installed(pin).as_deref(), Some("2.0.0"));
    assert_eq!(list.plugins[0].spec, "fixture-plugin@latest");
    assert_eq!(list.prefer["provider"], list.plugins[0].spec);
    assert!(list.plugins[0].automatic());
    assert_eq!(list.plugins[0].options.as_ref().unwrap()["k"], 42);
}

#[tokio::test]
async fn local_registry_install_update_and_remove() {
    let s = TestSandbox::new();
    let (store, server) = registry(&s, "2.0.0").await;
    let entry = store.add("npm:fixture-plugin@1.0.0", None).await.unwrap();
    assert_eq!(store.installed(&entry.spec).as_deref(), Some("1.0.0"));
    store
        .change(|list| {
            list.plugins[0].spec = "fixture-plugin@latest".into();
            list.plugins[0].auto_update = "on".into();
            list.plugins[0].options = Some(Config::from_iter([("k".into(), json!(42))]));
        })
        .unwrap();
    let now = "2026-12-27T08:00:00Z".parse().unwrap();
    let pending = store.check_updates(now, true).await.unwrap();
    assert_eq!(pending.waiting[0].latest, "2.0.0");
    assert!(pending.updated.is_empty());
    let history = store.check_updates(now, false).await.unwrap();
    assert_eq!(history.updated[0].from, "1.0.0");
    assert_eq!(history.updated[0].to, "2.0.0");
    assert_eq!(store.installed("fixture-plugin").as_deref(), Some("2.0.0"));
    assert_eq!(
        store.read().unwrap().plugins[0].options.as_ref().unwrap()["k"],
        42
    );
    let init = store.init(s.home(), Default::default()).unwrap();
    let h = store.host(init, Arc::new(|_| {})).await.unwrap();
    assert_eq!(h.get().await.unwrap().plugins[0].provides, ["installed"]);
    h.shutdown().await.unwrap();
    assert_eq!(store.repair_missing().await.unwrap(), 0);
    store.remove("fixture-plugin").await.unwrap();
    assert!(store.read().unwrap().plugins.is_empty());
    server.abort();
    let _ = server.await;
}
