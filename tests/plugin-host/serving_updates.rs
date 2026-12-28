use super::*;
use axum::{
    extract::State,
    response::{IntoResponse, Response},
};
use std::sync::Mutex;
use tokio::{sync::Notify, time::Instant};

#[path = "npm_tar.rs"]
mod npm_tar;

const REPAIR: &str = "fixture-repair";
const MISSING: &str = "fixture-missing";
const UPDATE: &str = "fixture-updated";
const WAIT: &str = "fixture-waiting";
const OLD: &str = "1.0.0";
const NEW: &str = "2.0.0";

fn manifest(name: &str, version: &str) -> Value {
    json!({"name": name, "version": version, "type": "module", "main": "index.js"})
}
fn source(name: &str, version: &str) -> String {
    format!(
        "export default () => ({{ auth: {{ provider: {name:?} }}, provider: {{ id: {name:?}, models: () => ({{ {model:?}: {{ name: {model:?} }} }}) }} }});",
        model = format!("release-{version}")
    )
}

struct Registry {
    base: String,
    asked: Mutex<Vec<(Instant, String)>>,
    waiting: Notify,
    resume: Notify,
    hold_repair: bool,
}
async fn npm(State(state): State<Arc<Registry>>, uri: axum::http::Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    state
        .asked
        .lock()
        .unwrap()
        .push((Instant::now(), path.into()));
    let (name, item) = path.split_once('/').unwrap_or((path, ""));
    if ![REPAIR, UPDATE, WAIT].contains(&name) {
        return axum::http::StatusCode::NOT_FOUND.into_response();
    }
    if state.hold_repair && name == REPAIR && item.is_empty() {
        state.waiting.notify_one();
        state.resume.notified().await;
    }
    if item == "latest" {
        if name == WAIT {
            state.waiting.notify_one();
            state.resume.notified().await;
        }
        return axum::Json(json!({"version": NEW})).into_response();
    }
    if let Some(version) = item.strip_suffix(".tgz") {
        return npm_tar::pack(&manifest(name, version), &source(name, version)).into_response();
    }
    let entry = |version| {
        let mut data = manifest(name, version);
        data["dist"] = json!({"tarball":format!("{}/{name}/{version}.tgz", state.base)});
        data
    };
    axum::Json(json!({"name":name, "dist-tags":{"latest":NEW}, "versions":{
        (OLD):entry(OLD), (NEW):entry(NEW)
    }}))
    .into_response()
}

async fn registry(s: &TestSandbox, hold_repair: bool) -> (Arc<Registry>, JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    let registry = Arc::new(Registry {
        base: format!("http://{addr}"),
        asked: Mutex::default(),
        waiting: Notify::new(),
        resume: Notify::new(),
        hold_repair,
    });
    let app = Router::new().fallback(npm).with_state(registry.clone());
    let registry_job = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    fs::create_dir_all(s.path("plugins")).unwrap();
    fs::write(
        s.path("plugins/.npmrc"),
        format!("registry={}\n", registry.base),
    )
    .unwrap();
    (registry, registry_job)
}

#[tokio::test]
async fn serving_repairs_then_updates_once_and_rechecks_shared_host_activity() {
    let s = TestSandbox::new();
    let (registry, registry_job) = registry(&s, false).await;
    fs::write(s.path("plugins/package.json"), json!({"name":"managed-fixtures", "private":true, "dependencies":{(UPDATE):OLD,(WAIT):OLD}}).to_string()).unwrap();
    let package = |name| s.path(&format!("plugins/node_modules/{name}/package.json"));
    for name in [UPDATE, WAIT] {
        let file = package(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file.with_file_name("index.js"), source(name, OLD)).unwrap();
        fs::write(file, manifest(name, OLD).to_string()).unwrap();
    }
    fs::write(s.path("fixture.ts"), include_bytes!("serving.ts")).unwrap();
    fs::write(
        s.path("plugin-auth.json"),
        json!({
            "example-local":{"type":"api","accountId":"person","key":"synthetic-saved"},
            (UPDATE):{"type":"api","key":"synthetic-update"}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        s.path("plugins.json"),
        json!({"plugins":[
            {"spec":s.path("fixture.ts"),"options":{"version":1}},
            {"spec":REPAIR},{"spec":MISSING},
            {"spec":UPDATE,"autoUpdate":"on"},{"spec":WAIT,"autoUpdate":"on"}
        ]})
        .to_string(),
    )
    .unwrap();

    let start = Instant::now();
    let service = Service::start(&s).await;
    service
        .wait_for("before-maintenance", Some("saved-1"))
        .await;
    assert!(registry.asked.lock().unwrap().is_empty());
    timeout(Duration::from_secs(48), registry.waiting.notified())
        .await
        .expect("serving runtime never reached the package update check");
    {
        let asked = registry.asked.lock().unwrap();
        assert!(asked[0].0 - start >= Duration::from_secs(30));
        let position = |name: &str| asked.iter().position(|(_, path)| path == name).unwrap();
        assert!(position(REPAIR) < position(&format!("{UPDATE}/latest")));
        assert!(position(MISSING) < position(&format!("{UPDATE}/latest")));
    }
    assert!(package(REPAIR).is_file());
    assert!(!package(MISSING).exists());
    let mut stream = service.post("saved-1", true).send().await.unwrap();
    assert_eq!(stream.status(), 200);
    let first = stream.chunk().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&first).contains("saved-1"));
    registry.resume.notify_one();
    let report = timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(bytes) = fs::read(s.path("plugin-updates.json")) {
                break serde_json::from_slice::<Value>(&bytes).unwrap();
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("update results were not saved");
    assert_eq!(report["updated"][0]["package"], UPDATE);
    assert_eq!(report["updated"][0]["to"], NEW);
    assert_eq!(report["waiting"][0]["spec"], WAIT);
    assert_eq!(
        manifest(WAIT, OLD),
        serde_json::from_slice::<Value>(&fs::read(package(WAIT)).unwrap()).unwrap()
    );
    timeout(Duration::from_secs(15), async {
        loop {
            let rows = service.list("models", &service.token).await;
            if rows
                .iter()
                .any(|row| row["id"] == format!("{UPDATE}/release-{NEW}"))
            {
                assert!(
                    rows.iter()
                        .all(|row| row["id"] != format!("{UPDATE}/release-{OLD}"))
                );
                break;
            }
            sleep(Duration::from_millis(40)).await;
        }
    })
    .await
    .expect("the installed package never reached the serving gateway");
    let cancelled = s.path("cancelled.txt");
    assert!(!cancelled.exists());
    drop(stream);
    timeout(Duration::from_secs(5), async {
        while fs::read_to_string(&cancelled).as_deref().ok() != Some("saved-1") {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the old stream was not cancelled after dropping the client");
    service.close().await;
    registry_job.abort();
    let _ = registry_job.await;
}

#[tokio::test]
async fn shutdown_cancels_package_install_without_blocking_other_requests() {
    let s = TestSandbox::new();
    let (registry, registry_job) = registry(&s, true).await;
    fs::write(s.path("fixture.ts"), include_bytes!("serving.ts")).unwrap();
    fs::write(
        s.path("plugin-auth.json"),
        json!({
            "example-local":{"type":"api","accountId":"person","key":"synthetic-saved"}
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        s.path("plugins.json"),
        json!({"plugins":[
            {"spec":s.path("fixture.ts"),"options":{"version":1}}, {"spec":REPAIR}
        ]})
        .to_string(),
    )
    .unwrap();
    let service = Service::start(&s).await;
    service.wait_for("before-cancel", Some("saved-1")).await;
    timeout(Duration::from_secs(48), registry.waiting.notified())
        .await
        .expect("repair never started");
    assert!(service.ask("saved-1").await.status().is_success());
    service.close().await;
    registry.resume.notify_one();
    // A child surviving shutdown could now fetch and install the tarball.
    sleep(Duration::from_secs(1)).await;
    assert!(
        registry
            .asked
            .lock()
            .unwrap()
            .iter()
            .all(|(_, path)| !path.ends_with(".tgz"))
    );
    assert!(!s.path("plugins/node_modules/fixture-repair").exists());
    assert!(!s.path("plugin-updates.json").exists());
    registry_job.abort();
    let _ = registry_job.await;
}
