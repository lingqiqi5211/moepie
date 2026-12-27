use super::*;
use axum::{Router, response::Json, routing::get};
use std::io::Write;

fn tar(package: &str, version: &str) -> Vec<u8> {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let manifest = json!({
        "name": package, "version": version, "main": "index.js",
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

#[tokio::test]
async fn local_registry_install_update_and_remove() {
    let s = TestSandbox::new();
    let mut env = env(&s);
    env.vars
        .push(("MAGPIE_BUN".into(), path().into_os_string()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(![3425, 3430].contains(&addr.port()));
    let base = format!("http://{addr}");
    let manifest = |v: &str| json!({"name":"fixture-plugin","version":v,"dist":{"tarball":format!("{base}/{v}.tgz")}});
    let versions = json!({"name":"fixture-plugin","dist-tags":{"latest":"2.0.0"},"versions":{"1.0.0":manifest("1.0.0"),"2.0.0":manifest("2.0.0")}});
    let app = Router::new()
        .route(
            "/fixture-plugin",
            get(move || async move { Json(versions) }),
        )
        .route(
            "/fixture-plugin/latest",
            get(|| async { Json(json!({"version":"2.0.0"})) }),
        )
        .route(
            "/1.0.0.tgz",
            get(|| async { tar("fixture-plugin", "1.0.0") }),
        )
        .route(
            "/2.0.0.tgz",
            get(|| async { tar("fixture-plugin", "2.0.0") }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut rt = Runtime::new(env, reqwest::Client::builder().no_proxy().build().unwrap());
    rt.sources.dist.clear();
    rt.sources.npm = base.clone();
    rt.sources.release.clear();
    let mut store = Store::new(rt);
    store.registry = Some(base);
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
