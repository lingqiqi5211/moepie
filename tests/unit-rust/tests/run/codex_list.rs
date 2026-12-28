use super::*;
use axum::{extract::State, routing::get};
use futures_util::future::BoxFuture;
use moepie_core::{
    access::{Issue, KeyStore, MIN_TTL},
    catalog::{FetchError, Outbound},
};
use moepie_gateway::{
    body::{Reader, room::Room},
    codex::Transport,
    guard::{Guard, Policy},
    live::{Network, NetworkError},
};
use reqwest::{Client, Request, Url};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::time::Instant;

struct FixtureNetwork {
    base: String,
    client: Client,
}
impl Network for FixtureNetwork {
    fn send_until<'a>(
        &'a self,
        mut request: Request,
        _: Option<&'a str>,
        deadline: Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>> {
        Box::pin(async move {
            assert_eq!(request.method(), reqwest::Method::GET);
            assert_eq!(request.url().path(), "/backend-api/codex/models");
            assert!(!request.headers().contains_key("if-none-match"));
            let mut endpoint = Url::parse(&format!("{}/models", self.base)).unwrap();
            endpoint.set_query(request.url().query());
            *request.url_mut() = endpoint;
            tokio::time::timeout_at(deadline, self.client.execute(request))
                .await
                .map_err(|_| NetworkError::Timeout)?
                .map_err(|_| NetworkError::Unreachable)
        })
    }
    fn retire(&self, _: &Url, _: Option<&str>) {}
}
impl Outbound for FixtureNetwork {
    fn client(&self, _: &Url, _: Option<&str>) -> Result<reqwest::ClientBuilder, FetchError> {
        panic!("a direct models GET must not open an upgraded connection")
    }
}

async fn models(State(calls): State<Arc<AtomicUsize>>, uri: Uri, headers: HeaderMap) -> Response {
    let i = calls.fetch_add(1, Ordering::Relaxed) + 1;
    assert!(headers.contains_key("authorization"));
    assert!(headers.contains_key("chatgpt-account-id"));
    assert!(matches!(
        uri.query(),
        Some("client_version=0.152.0" | "client_version=0.153.0")
    ));
    (
        [
            ("etag", format!("\"vendor-{i}\"")),
            ("set-cookie", "fixture-cookie=private".into()),
        ],
        axum::Json(json!({"models":[{"slug":format!("vendor-{i}")}]})),
    )
        .into_response()
}

#[tokio::test]
async fn direct_models_reuses_only_the_same_authorized_wire_list() {
    let calls = Arc::new(AtomicUsize::new(0));
    let (vendor, vendor_task) = listen(
        Router::new()
            .route("/models", get(models))
            .with_state(calls.clone()),
    )
    .await;
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let frame = Frame::explicit(Default::default());
    let home = TestSandbox::new();
    let keys = KeyStore::create(&home.path("keys.json")).unwrap();
    let limited = keys
        .issue(
            None,
            Issue {
                name: "limited".into(),
                ttl: MIN_TTL,
                models: vec!["pool/only".into()],
                ..Default::default()
            },
            SystemClock.now(),
        )
        .unwrap();
    let network = Arc::new(FixtureNetwork {
        base: vendor,
        client: client.clone(),
    });
    let pinned = Arc::new(Mutex::new(Arc::new(Frame::new(
        frame.generation.clone(),
        Some(network.clone()),
    ))));
    let mut services = Services::memory(Arc::new(SystemClock));
    let transport = Arc::new(Transport::new(network.clone()));
    services.transport = Some(transport.clone());
    let gateway = Gateway::listen(
        {
            let pinned = pinned.clone();
            move || pinned.lock().unwrap().clone()
        },
        Default::default(),
        client.clone(),
        services,
    );
    let guard = Guard {
        policy: Arc::new(Policy::new(None, "")),
        keys,
        throttle: Default::default(),
        clock: Arc::new(SystemClock),
    };
    let (local, task) = listen(moepie_gateway::guarded_routes(
        gateway,
        Reader::catalog(Room::for_memory(0)),
        Router::new(),
        tokio::sync::watch::channel(guard).1,
    ))
    .await;
    let request = |version| {
        client.get(format!(
            "{local}/backend-api/codex/models?client_version={version}"
        ))
    };
    for (token, seat, version, expected) in [
        ("fixture-a", "one", "0.152.0", 1),
        ("fixture-a", "one", "0.152.0", 1),
        ("fixture-a", "two", "0.152.0", 2),
        ("fixture-b", "two", "0.152.0", 3),
        ("fixture-b", "two", "0.153.0", 4),
    ] {
        let response = request(version)
            .bearer_auth(token)
            .header("chatgpt-account-id", seat)
            .header("if-none-match", "\"merged\"")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key("set-cookie"));
        assert!(
            response.headers()["etag"]
                .to_str()
                .unwrap()
                .contains(&format!("vendor-{expected}"))
        );
        let body: Value = response.json().await.unwrap();
        assert_eq!(body["models"][0]["slug"], format!("vendor-{expected}"));
        assert_eq!(calls.load(Ordering::Relaxed), expected);
    }
    for req in [
        request("0.153.0"),
        request("0.153.0")
            .bearer_auth("fixture-b")
            .header("x-api-key", limited.secret()),
    ] {
        let response = req
            .header("chatgpt-account-id", "two")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.json::<Value>().await.unwrap()["models"], json!([]));
    }
    assert_eq!(calls.load(Ordering::Relaxed), 4);
    let reloaded = Arc::new(FixtureNetwork {
        base: network.base.clone(),
        client: client.clone(),
    });
    *pinned.lock().unwrap() = Arc::new(Frame::new(frame.generation, Some(reloaded)));
    let response = request("0.153.0")
        .bearer_auth("fixture-b")
        .header("chatgpt-account-id", "two")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.json::<Value>().await.unwrap()["models"][0]["slug"],
        "vendor-5"
    );
    assert_eq!(calls.load(Ordering::Relaxed), 5);
    transport.shutdown().await;
    task.abort();
    vendor_task.abort();
}
