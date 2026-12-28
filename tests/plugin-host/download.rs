use moepie_core::plugins::{
    bun::{self, Runtime},
    environment::Environment,
};
use moepie_unit_tests::TestSandbox;
use ring::digest::{SHA256, digest};
use std::{fs, io::Write, sync::Arc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[path = "release_redirects.rs"]
mod redirects;

fn zip(target: &str, body: &[u8]) -> Vec<u8> {
    let name = format!("{target}/{}", bun::EXE.trim_start_matches("magpie-"));
    let mut encoder =
        flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(body).unwrap();
    let deflated = encoder.finish().unwrap();
    let mut local = [0; 30];
    local[..4].copy_from_slice(b"PK\x03\x04");
    local[4] = 20;
    local[8] = 8;
    local[18..22].copy_from_slice(&(deflated.len() as u32).to_le_bytes());
    local[22..26].copy_from_slice(&(body.len() as u32).to_le_bytes());
    local[26] = name.len() as u8;
    let mut central = [0; 46];
    central[..4].copy_from_slice(b"PK\x01\x02");
    central[6..32].copy_from_slice(&local[4..]);
    let mut end = [0; 22];
    end[..4].copy_from_slice(b"PK\x05\x06");
    end[8] = 1;
    end[10] = 1;
    end[12..16].copy_from_slice(&((46 + name.len()) as u32).to_le_bytes());
    end[16..20].copy_from_slice(&((30 + name.len() + deflated.len()) as u32).to_le_bytes());
    [
        &local[..],
        name.as_bytes(),
        &deflated,
        &central,
        name.as_bytes(),
        &end,
    ]
    .concat()
}
#[tokio::test]
async fn release_feed_waits_two_days_and_quarantines_a_failed_trial() {
    use axum::{Json, Router, routing::get};
    let s = TestSandbox::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(![3425, 3430].contains(&addr.port()));
    let app = Router::new().route("/repos/oven-sh/bun/releases/latest", get(|| async {
        Json(serde_json::json!({"tag_name":"bun-v2.3.4","published_at":"2026-01-01T00:00:00Z","draft":false,"prerelease":false}))
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut rt = Runtime::new(
        Environment {
            root: s.path("data"),
            cache: s.path("cache"),
            vars: s.environment(),
        },
        reqwest::Client::builder().no_proxy().build().unwrap(),
    );
    rt.sources.github_api = format!("http://{addr}");
    rt.sources.release.clear();
    for v in [bun::VERSION, "2.3.4"] {
        let dir = rt.root().join(v);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(bun::EXE), b"broken runtime").unwrap();
    }
    let state = || {
        serde_json::from_slice::<serde_json::Value>(
            &fs::read(rt.root().join("state.json")).unwrap(),
        )
        .unwrap()
    };
    let now = "2026-01-02T23:59:59Z".parse().unwrap();
    assert_eq!(rt.check_upgrade(now).await.unwrap(), None);
    assert!(state()["bad"].is_null());
    let later = "2026-01-03T00:00:00Z".parse().unwrap();
    assert_eq!(rt.check_upgrade(later).await.unwrap(), None);
    assert_eq!(state()["bad"], serde_json::json!(["2.3.4"]));
    assert_eq!(
        rt.ensure().await.unwrap(),
        rt.root().join(bun::VERSION).join(bun::EXE)
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn missing_current_downloads_the_release_again() {
    use axum::{Json, Router, routing::get};
    let s = TestSandbox::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(![3425, 3430].contains(&addr.port()));
    let app = Router::new().route("/repos/oven-sh/bun/releases/latest", get(|| async {
        Json(serde_json::json!({"tag_name":"bun-v2.3.4","published_at":"2026-01-01T00:00:00Z","draft":false,"prerelease":false}))
    })).route("/bun-v2.3.4/SHASUMS256.txt", get(|| async { "unavailable" }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut rt = Runtime::new(
        Environment {
            root: s.path("data"),
            cache: s.path("cache"),
            vars: s.environment(),
        },
        reqwest::Client::builder().no_proxy().build().unwrap(),
    );
    rt.sources.github_api = format!("http://{addr}");
    rt.sources.release = rt.sources.github_api.clone();
    let root = rt.root();
    fs::create_dir_all(root.join(bun::VERSION)).unwrap();
    fs::write(root.join(bun::VERSION).join(bun::EXE), b"floor").unwrap();
    fs::write(root.join("state.json"), br#"{"current":"2.3.4"}"#).unwrap();
    let now = "2026-01-04T00:00:00Z".parse().unwrap();
    let result = rt.check_upgrade(now).await;
    server.abort();
    let _ = server.await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("missing release checksum")
    );
    assert_eq!(
        rt.ensure().await.unwrap(),
        root.join(bun::VERSION).join(bun::EXE)
    );
}

#[tokio::test]
async fn download_settings_select_a_mirror_for_an_uncached_runtime_only() {
    use axum::{Router, extract::Request};
    let s = TestSandbox::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(![3425, 3430].contains(&addr.port()));
    let mut rt = Runtime::new(
        Environment {
            root: s.path("data"),
            cache: s.path("cache"),
            vars: s.environment(),
        },
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
    );
    let target = bun::target(
        std::env::consts::OS,
        std::env::consts::ARCH,
        rt.root().ends_with("musl"),
    )
    .unwrap();
    let bytes = zip(&target, b"fixture");
    let checksum = digest(&SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    rt.sources.checksums.insert(target.clone(), checksum);
    rt.sources.mirror = format!("http://{addr}/mirror");
    rt.sources.release = format!("http://{addr}/release");
    let (tx, mut calls) = tokio::sync::mpsc::unbounded_channel();
    let app = Router::new().fallback(move |req: Request| {
        tx.send((
            req.uri().path().to_owned(),
            req.headers().contains_key("authorization"),
        ))
        .unwrap();
        let body = bytes.clone();
        async move { body }
    });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    fs::create_dir_all(&rt.env.root).unwrap();
    let path = rt.env.root.join("settings.json");
    fs::write(
        &path,
        r#"{"chinaMirror":true,"githubToken":"fixture-only"}"#,
    )
    .unwrap();
    let installed = rt.ensure().await.unwrap();
    assert_eq!(
        calls.try_recv().unwrap(),
        (format!("/mirror/bun-v{}/{target}.zip", bun::VERSION), false)
    );
    fs::write(&path, "{").unwrap();
    assert_eq!(rt.ensure().await.unwrap(), installed);
    fs::remove_file(installed).unwrap();
    assert!(rt.ensure().await.is_err());
    assert!(calls.try_recv().is_err());
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn interrupted_or_corrupt_release_never_publishes_and_retry_uses_mirror() {
    let s = TestSandbox::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(![3425, 3430].contains(&addr.port()));
    let mut rt = Runtime::new(
        Environment {
            root: s.path("data"),
            cache: s.path("cache"),
            vars: s.environment(),
        },
        reqwest::Client::builder().no_proxy().build().unwrap(),
    );
    let target = bun::target(
        std::env::consts::OS,
        std::env::consts::ARCH,
        rt.root().ends_with("musl"),
    )
    .unwrap();
    let archive = zip(&target, b"complete executable");
    let sum = digest(&SHA256, &archive)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    rt.sources.checksums.insert(target.clone(), sum);
    rt.sources.release = format!("http://{addr}/release");
    rt.sources.mirror = format!("http://{addr}/mirror");
    let task = tokio::spawn(async move {
        for (route, body) in [
            ("release", &archive[..3]),
            ("release", &vec![0; archive.len()]),
            ("mirror", archive.as_slice()),
        ] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut req = vec![0; 4096];
            let n = socket.read(&mut req).await.unwrap();
            assert!(
                String::from_utf8_lossy(&req[..n])
                    .starts_with(&format!("GET /{route}/bun-v1.4.2/{target}.zip "))
            );
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        archive.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            socket.write_all(body).await.unwrap();
            socket.shutdown().await.unwrap();
        }
    });
    for word in ["interrupted", "checksum"] {
        let error = rt.ensure().await.unwrap_err();
        assert!(error.to_string().contains(word), "{error}");
        assert_eq!(
            fs::read_dir(rt.root().join(bun::VERSION)).unwrap().count(),
            0
        );
    }
    rt.mirror = true;
    let rt = Arc::new(rt);
    let (a, b) = tokio::join!(rt.ensure(), rt.ensure());
    let path = a.unwrap();
    assert_eq!(path, b.unwrap());
    assert_eq!(path.file_name().unwrap(), bun::EXE);
    assert_eq!(fs::read(&path).unwrap(), b"complete executable");
    assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    task.await.unwrap();
}
