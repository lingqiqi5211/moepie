use super::*;
use moepie_core::{
    gateway_settings::Inputs,
    providers::{ProviderFile, ProviderStore},
};
use moepie_server::{Running, live::Runtime, refresh::Workers};
use tokio::sync::{Notify, oneshot};

type Calls = Arc<Mutex<Vec<(String, String)>>>;
fn pausing_vendor(seen: Calls, hit: Arc<Notify>, release: Arc<Notify>) -> Router {
    Router::new().route(
        CHAT,
        axum::routing::post(move |h: HeaderMap, uri: axum::http::Uri| {
            let key = h["authorization"].to_str().unwrap().to_owned();
            seen.lock()
                .unwrap()
                .push((uri.path().to_owned(), key.clone()));
            let release = release.clone();
            let hit = hit.clone();
            async move {
                if key == "Bearer one" {
                    hit.notify_one();
                    release.notified().await;
                    reply(FILTER)
                } else {
                    reply(OK)
                }
            }
        }),
    )
}

fn check_tries(root: &std::path::Path) {
    let ledger = SqliteLedger::open(&root.join("v2")).unwrap();
    let mut tries: Vec<_> = ledger
        .requests(&Default::default(), &Default::default())
        .unwrap()
        .items
        .into_iter()
        .map(|row| row.record.tries)
        .collect();
    tries.sort();
    assert_eq!(tries, [1, 2]);
    ledger.close().unwrap();
}

#[tokio::test]
async fn refresh_pins_attempts_and_shutdown_drains_an_active_request() {
    let home = TestSandbox::new();
    let root = home.home();
    Inputs::initialize(root, Default::default()).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let hit = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let vendor = pausing_vendor(seen.clone(), hit.clone(), release.clone());
    let (old, peer) = listen(vendor).await;
    let fresh = (
        200,
        r#"{"model":"m","choices":[{"message":{"content":"fresh"},"finish_reason":"stop"}]}"#,
    );
    let updated = Router::new().route(
        CHAT,
        axum::routing::post(move || async move { reply(fresh) }),
    );
    let (new, second) = listen(updated).await;
    let mut p = ProviderSettings::new("live");
    p.endpoints.chat = Some(format!("{old}/v1"));
    p.routing.insert(
        "routing".into(),
        serde_json::value::to_raw_value("order").unwrap(),
    );
    p.add_keys(&["one", "two"], None).unwrap();
    p.models.push("m".into());
    let file = ProviderFile::open(&root.join("v2/providers.json")).unwrap();
    let saved = file.insert(p).unwrap();
    let runtime = Arc::new(Runtime::open(root, Arc::new(SystemClock)).unwrap());
    let host = Running::with_host(runtime.clone(), Default::default(), None, |r| {
        Workers::with_metadata(r, format!("{old}/metadata"))
    })
    .await
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    assert!(!matches!(address.port(), 3425 | 3430));
    let router = moepie_gateway::routes(host.gateway.clone());
    let (stop, shutdown) = oneshot::channel();
    let server = tokio::spawn(
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async {
            let _ = shutdown.await;
        })
        .into_future(),
    );
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let post = || {
        client
            .post(format!("http://{address}{CHAT}"))
            .json(&request("live/m"))
            .send()
    };
    let first = tokio::spawn(post());
    tokio::time::timeout(Duration::from_secs(5), hit.notified())
        .await
        .unwrap();
    file.update("live", &saved.get("live").unwrap().revision(), |p| {
        p.endpoints.chat = Some(format!("{new}/v1"));
        Ok(())
    })
    .unwrap();
    runtime.reload().unwrap();
    let answer = post().await.unwrap().text().await.unwrap();
    assert!(answer.contains("fresh"), "{answer}");
    stop.send(()).unwrap();
    assert_eq!(host.gateway.trace().busy().requests, 1);
    release.notify_one();
    let body = first.await.unwrap().unwrap().text().await.unwrap();
    assert!(body.contains("\"ok\""), "{body}");
    tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [
            (CHAT.into(), "Bearer one".into()),
            (CHAT.into(), "Bearer two".into())
        ]
    );
    assert_eq!(host.gateway.trace().busy().requests, 0);
    host.shutdown().await.unwrap();
    check_tries(root);
    peer.abort();
    second.abort();
}
