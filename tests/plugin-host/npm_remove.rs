use super::*;
use axum::http::StatusCode;
use tokio::task::JoinHandle;

const NAME: &str = "fixture-remove";

async fn registry_for_remove(
    s: &TestSandbox,
    break_settings: bool,
) -> (Store, Arc<Mutex<Vec<String>>>, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(![3425, 3430].contains(&addr.port()));
    let base = format!("http://{addr}");
    let info = json!({"name":NAME,"version":"1.0.0"});
    let tar = npm_tar::pack_files(
        &info,
        if break_settings { "README" } else { "index.js" },
        "export default () => ({})",
    );
    let doc = json!({"name":NAME,"dist-tags":{"latest":"1.0.0"},"versions":{"1.0.0":{
        "name":NAME,"version":"1.0.0","dist":{"tarball":format!("{base}/fixture.tgz")}
    }}});
    let calls = Arc::new(Mutex::new(vec![]));
    let seen = calls.clone();
    let settings = s.path("data/settings.json");
    let app = Router::new().fallback(move |uri: axum::http::Uri| {
        let (seen, doc, tar, settings) = (seen.clone(), doc.clone(), tar.clone(), settings.clone());
        async move {
            let uri = uri.path();
            seen.lock().unwrap().push(uri.to_owned());
            match uri {
                "/fixture-remove" => (StatusCode::OK, doc.to_string().into_bytes()),
                "/fixture.tgz" => {
                    if break_settings {
                        fs::write(settings, r#"{"npmRegistry":42}"#).unwrap();
                    }
                    (StatusCode::OK, tar)
                }
                _ => (StatusCode::NOT_FOUND, vec![]),
            }
        }
    });
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut env = env(s);
    env.vars
        .push(("MAGPIE_BUN".into(), path().into_os_string()));
    // The selected registry and Bun's native fallback both point to this sink.
    fs::create_dir_all(s.path("data/plugins")).unwrap();
    fs::write(s.path("data/plugins/.npmrc"), format!("registry={base}\n")).unwrap();
    let mut rt = Runtime::new(env, reqwest::Client::builder().no_proxy().build().unwrap());
    rt.sources.npm = base;
    rt.sources.release.clear();
    (Store::new(rt), calls, task)
}

#[tokio::test]
async fn damaged_download_preferences_do_not_block_offline_uninstall() {
    let s = TestSandbox::new();
    let (store, calls, task) = registry_for_remove(&s, false).await;
    let added = store.add_exact(NAME).await.unwrap();
    assert_eq!(store.installed(&added.spec).as_deref(), Some("1.0.0"));
    let downloaded = calls.lock().unwrap().clone();
    assert!(downloaded.iter().any(|path| path == "/fixture.tgz"));
    let settings = s.path("data/settings.json");
    fs::write(&settings, r#"{"npmRegistry":42}"#).unwrap();
    let result = store.remove(&added.spec).await;
    task.abort();
    let _ = task.await;
    result.expect("bad download preferences blocked uninstall");
    assert!(store.read().unwrap().plugins.is_empty());
    assert!(store.installed(&added.spec).is_none());
    assert_eq!(*calls.lock().unwrap(), downloaded);
    assert_eq!(
        fs::read_to_string(settings).unwrap(),
        r#"{"npmRegistry":42}"#
    );
}

#[tokio::test]
async fn preferences_damaged_during_install_do_not_hide_the_missing_entry_error() {
    let s = TestSandbox::new();
    let (store, calls, task) = registry_for_remove(&s, true).await;
    let error = store.add_exact(NAME).await.err().expect("entry was absent");
    task.abort();
    let _ = task.await;
    assert_eq!(error.to_string(), "package has no plugin entry");
    assert!(store.read().unwrap().plugins.is_empty());
    assert!(
        store.installed(NAME).is_none(),
        "rollback left the package installed"
    );
    assert_eq!(*calls.lock().unwrap(), ["/fixture-remove", "/fixture.tgz"]);
}

#[tokio::test]
async fn uninstall_reports_missing_cached_dependencies_without_contacting_the_registry() {
    let s = TestSandbox::new();
    let (store, calls, task) = registry_for_remove(&s, false).await;
    let added = store.add_exact(NAME).await.unwrap();
    let downloaded = calls.lock().unwrap().clone();
    let manifest = s.path("data/plugins/package.json");
    let mut package: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    package["dependencies"]["fixture-uncached"] = json!("1.0.0");
    fs::write(manifest, package.to_string()).unwrap();
    let result = store.remove(&added.spec).await;
    task.abort();
    let _ = task.await;
    let error = result.unwrap_err().to_string();
    assert_eq!(*calls.lock().unwrap(), downloaded);
    assert!(error.contains("fixture-uncached"), "{error}");
    assert_eq!(store.read().unwrap().plugins[0].spec, added.spec);
}

#[tokio::test]
async fn uninstall_never_downloads_a_missing_bun() {
    let s = TestSandbox::new();
    let (mut store, calls, task) = registry_for_remove(&s, false).await;
    let added = store.add_exact(NAME).await.unwrap();
    let downloaded = calls.lock().unwrap().clone();
    store
        .runtime
        .env
        .vars
        .retain(|(name, _)| name != "MAGPIE_BUN" && name != "PATH");
    store
        .runtime
        .env
        .vars
        .push(("PATH".into(), s.path("no-bun").into_os_string()));
    store
        .runtime
        .sources
        .release
        .clone_from(&store.runtime.sources.npm);
    let result = store.remove(&added.spec).await;
    task.abort();
    let _ = task.await;
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::NotFound);
    assert_eq!(*calls.lock().unwrap(), downloaded);
    assert_eq!(store.read().unwrap().plugins[0].spec, added.spec);
}
