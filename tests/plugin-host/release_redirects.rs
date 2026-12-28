//! Release downloads use the same non-following client as the gateway.
use super::{Environment, Runtime, SHA256, TestSandbox, bun, digest, fs, zip};
use axum::{
    Router,
    extract::Request,
    http::{StatusCode, header},
    response::{IntoResponse, Redirect},
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle};

async fn serve(app: Router) -> (String, JoinHandle<()>) {
    let socket = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = socket.local_addr().unwrap();
    assert!(!matches!(at.port(), 3425 | 3430));
    let task = tokio::spawn(async move { axum::serve(socket, app).await.unwrap() });
    (format!("http://{at}"), task)
}

async fn stop(task: JoinHandle<()>) {
    task.abort();
    if let Err(error) = task.await {
        assert!(error.is_cancelled());
    }
}

fn fixture(dir: &TestSandbox) -> (Runtime, String, Vec<u8>) {
    let env = Environment {
        root: dir.path("data"),
        cache: dir.path("cache"),
        vars: dir.environment(),
    };
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let mut rt = Runtime::new(env, client);
    let target = bun::target(
        std::env::consts::OS,
        std::env::consts::ARCH,
        rt.root().ends_with("musl"),
    )
    .unwrap();
    let archive = zip(&target, b"synthetic executable");
    let digest = digest(&SHA256, &archive)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    rt.sources.checksums.insert(target.clone(), digest);
    rt.set_github_token(Some("fixture-only"));
    rt.sources.mirror.clear();
    (rt, target, archive)
}

#[tokio::test]
async fn the_floor_follows_an_unsigned_release_link_and_checks_the_final_bytes() {
    let dir = TestSandbox::new();
    let (mut rt, target, archive) = fixture(&dir);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().fallback(move |req: Request| {
        let body = archive.clone();
        let path = req.uri().to_string();
        log.lock().unwrap().push((
            path.clone(),
            req.headers().contains_key(header::AUTHORIZATION),
        ));
        async move {
            match path.as_str() {
                "/cdn/part" => Redirect::temporary("file?ticket=synthetic").into_response(),
                "/cdn/file?ticket=synthetic" => body.into_response(),
                _ => (StatusCode::FOUND, [(header::LOCATION, "/cdn/part")]).into_response(),
            }
        }
    });
    let (base, task) = serve(app).await;
    rt.sources.release = format!("{base}/release");
    let result = rt.ensure().await;
    stop(task).await;
    assert_eq!(fs::read(result.unwrap()).unwrap(), b"synthetic executable");
    assert_eq!(
        *seen.lock().unwrap(),
        [
            (
                format!("/release/bun-v{}/{target}.zip", bun::VERSION),
                false
            ),
            ("/cdn/part".into(), false),
            ("/cdn/file?ticket=synthetic".into(), false),
        ]
    );
}

#[tokio::test]
async fn redirects_and_partial_content_never_publish_their_body_as_a_release() {
    let dir = TestSandbox::new();
    let (_, _, archive) = fixture(&dir);
    let visits = Arc::new(Mutex::new(0));
    let seen = visits.clone();
    let (other, sink) = serve(Router::new().fallback(move || {
        *seen.lock().unwrap() += 1;
        async { StatusCode::NOT_FOUND }
    }))
    .await;
    let app = Router::new().fallback(move |req: Request| {
        let foreign = format!("{other}/file?ticket=fixture-private");
        let body = archive.clone();
        async move {
            let location = match req.uri().path().split('/').nth(1).unwrap() {
                "foreign" => foreign,
                "cycle" => "/cycle".into(),
                "ambiguous" => {
                    let mut response =
                        (StatusCode::FOUND, [(header::LOCATION, "/file")], body).into_response();
                    response
                        .headers_mut()
                        .append(header::LOCATION, "/other".parse().unwrap());
                    return response;
                }
                "file" | "other" => return body.into_response(),
                "missing" => return (StatusCode::FOUND, body).into_response(),
                "partial" => return (StatusCode::PARTIAL_CONTENT, body).into_response(),
                _ => return StatusCode::NOT_FOUND.into_response(),
            };
            (StatusCode::FOUND, [(header::LOCATION, location)], body).into_response()
        }
    });
    let (base, task) = serve(app).await;
    let mut outcomes = Vec::new();
    for route in ["foreign", "cycle", "ambiguous", "missing", "partial"] {
        let dir = TestSandbox::new();
        let (mut rt, _, _) = fixture(&dir);
        rt.sources.release = format!("{base}/{route}");
        let result = tokio::time::timeout(Duration::from_secs(10), rt.ensure()).await;
        outcomes.push((
            route,
            result,
            rt.root().join(bun::VERSION).join(bun::EXE).exists(),
        ));
    }
    stop(task).await;
    stop(sink).await;
    assert_eq!(*visits.lock().unwrap(), 0);
    for (route, result, published) in outcomes {
        assert!(!published, "published a {route} body");
        let error = result
            .expect("redirect loop did not terminate")
            .unwrap_err();
        assert!(!error.to_string().contains("fixture-private"));
    }
}

#[tokio::test]
async fn each_source_has_its_own_asset_origin_and_a_refused_mirror_retries_the_official_site() {
    let first = TestSandbox::new();
    let (mut rt, _, archive) = fixture(&first);
    let events = Arc::new(Mutex::new(Vec::new()));
    let calls = events.clone();
    let (assets, files) = serve(Router::new().fallback(move |req: Request| {
        let body = archive.clone();
        calls.lock().unwrap().push((
            req.uri().to_string(),
            req.headers().contains_key(header::AUTHORIZATION),
        ));
        async move { body }
    }))
    .await;
    let destination = assets.clone();
    let calls = events.clone();
    let (source, index) = serve(Router::new().fallback(move |req: Request| {
        let site = req.uri().path().split('/').nth(1).unwrap();
        calls.lock().unwrap().push((
            site.to_owned(),
            req.headers().contains_key(header::AUTHORIZATION),
        ));
        let link = format!("{destination}/{site}?ticket=fixture");
        async move { Redirect::to(&link) }
    }))
    .await;
    rt.mirror = true;
    rt.sources.mirror = format!("{source}/mirror");
    rt.sources.release.clear();
    rt.sources.mirror_assets = assets.clone();
    let mirrored = rt.ensure().await;
    let second = TestSandbox::new();
    let (mut fallback, _, _) = fixture(&second);
    fallback.mirror = true;
    fallback.sources.mirror = rt.sources.mirror;
    fallback.sources.mirror_assets.clear();
    fallback.sources.release = format!("{source}/official");
    fallback.sources.release_assets = assets;
    let official = fallback.ensure().await;
    stop(index).await;
    stop(files).await;
    for result in [mirrored, official] {
        assert_eq!(fs::read(result.unwrap()).unwrap(), b"synthetic executable");
    }
    assert_eq!(
        *events.lock().unwrap(),
        [
            ("mirror".to_owned(), false),
            ("/mirror?ticket=fixture".to_owned(), false),
            ("mirror".to_owned(), false),
            ("official".to_owned(), false),
            ("/official?ticket=fixture".to_owned(), false)
        ]
    );
}

#[tokio::test]
async fn the_checksum_source_cannot_switch_to_the_mirror_asset_origin() {
    let dir = TestSandbox::new();
    let (mut rt, _, _) = fixture(&dir);
    let floor = rt.root().join(bun::VERSION);
    fs::create_dir_all(&floor).unwrap();
    fs::write(floor.join(bun::EXE), b"floor").unwrap();
    let visits = Arc::new(Mutex::new(0));
    let hits = visits.clone();
    let (mirror, sink) = serve(Router::new().fallback(move || {
        *hits.lock().unwrap() += 1;
        async { "unexpected" }
    }))
    .await;
    let target = format!("{mirror}/sums?ticket=fixture-private");
    let (release, task) = serve(Router::new().fallback(move || {
        let location = target.clone();
        async move { Redirect::temporary(&location) }
    }))
    .await;
    rt.sources.release = release;
    rt.sources.release_assets.clear();
    rt.sources.mirror_assets = mirror.clone();
    rt.sources.mirror = mirror;
    rt.mirror = true;
    let result = rt.upgrade("2.3.4", Duration::from_secs(49 * 3600)).await;
    stop(task).await;
    stop(sink).await;
    assert_eq!(*visits.lock().unwrap(), 0);
    let error = result.unwrap_err().to_string();
    assert!(error.contains("redirect"));
    assert!(!error.contains("fixture-private"));
    assert_eq!(fs::read(floor.join(bun::EXE)).unwrap(), b"floor");
}

#[tokio::test]
async fn the_redirect_budget_includes_the_initial_request() {
    let dir = TestSandbox::new();
    let (mut rt, _, _) = fixture(&dir);
    let count = Arc::new(Mutex::new(0_u32));
    let calls = count.clone();
    let (base, task) = serve(Router::new().fallback(move || {
        let mut n = calls.lock().unwrap();
        *n += 1;
        let path = format!("/hop/{}", *n);
        let over = *n > 10;
        async move {
            if over {
                StatusCode::NOT_FOUND.into_response()
            } else {
                Redirect::permanent(&path).into_response()
            }
        }
    }))
    .await;
    rt.sources.release = base;
    let result = rt.ensure().await;
    stop(task).await;
    assert_eq!(*count.lock().unwrap(), 10);
    assert!(result.unwrap_err().to_string().contains("redirect"));
}

#[tokio::test]
async fn upgrade_checksums_follow_only_the_official_release_route_before_using_the_mirror() {
    let dir = TestSandbox::new();
    let (mut rt, target, _) = fixture(&dir);
    let floor = rt.root().join(bun::VERSION);
    fs::create_dir_all(&floor).unwrap();
    fs::write(floor.join(bun::EXE), b"floor").unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().fallback(move |req: Request| {
        let path = req.uri().path().to_string();
        log.lock().unwrap().push(path.clone());
        let sums = format!("{}  {target}.zip\n", "0".repeat(64));
        async move {
            match path.as_str() {
                "/release/bun-v2.3.4/SHASUMS256.txt" => {
                    Redirect::permanent("/asset/sums").into_response()
                }
                "/asset/sums" => sums.into_response(),
                _ if path.starts_with("/mirror/") => "bad archive".into_response(),
                _ => StatusCode::NOT_FOUND.into_response(),
            }
        }
    });
    let (base, task) = serve(app).await;
    rt.sources.release = format!("{base}/release");
    rt.sources.mirror = format!("{base}/mirror");
    rt.mirror = true;
    let result = rt.upgrade("2.3.4", Duration::from_secs(49 * 3600)).await;
    stop(task).await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("checksum mismatch")
    );
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0], "/release/bun-v2.3.4/SHASUMS256.txt");
    assert_eq!(requests[1], "/asset/sums");
    assert!(requests[2].starts_with("/mirror/bun-v2.3.4/"));
    assert_eq!(fs::read(floor.join(bun::EXE)).unwrap(), b"floor");
    assert!(!rt.root().join("2.3.4").join(bun::EXE).exists());
}
