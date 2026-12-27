use super::*;
use std::future::IntoFuture;

impl Transport {
    pub(crate) fn compress(request: &mut reqwest::Request) {
        let url = request.url();
        let rules = Rules::new(url.host_str().unwrap_or_default(), "", "");
        Self::new(rules, url.path()).encode(request);
    }
}

impl Learned {
    async fn send(&self, id: &str, builder: RequestBuilder) -> Result<Response, SendError> {
        let url = builder.try_clone().unwrap().build().unwrap().url().clone();
        let rules = Rules::new(url.host_str().unwrap_or_default(), "", "");
        let transport = Transport::new(rules, url.path());
        let dispatch = Dispatch {
            peer: None,
            health: &Default::default(),
            network: None,
            proxy: None,
            tls: Default::default(),
            deadline: tokio::time::Instant::now() + Duration::from_secs(600),
            permit: None,
        };
        self.prepared(id, builder, &transport, &dispatch).await
    }
}

async fn mock(
    replies: Vec<(u16, &'static str)>,
) -> (
    reqwest::Client,
    tokio::sync::mpsc::Receiver<(String, HeaderMap)>,
    tokio::task::JoinHandle<std::io::Result<()>>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = reqwest::Proxy::all(format!("http://{}", listener.local_addr().unwrap())).unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .proxy(proxy)
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let sequence = Arc::new(Mutex::new(replies.into_iter()));
    let service = axum::Router::new().fallback(move |h: HeaderMap, uri: axum::http::Uri| {
        let (code, text) = sequence.lock().unwrap().next().unwrap();
        tx.try_send((uri.path().to_owned(), h)).unwrap();
        async move { (StatusCode::from_u16(code).unwrap(), text) }
    });
    let task = tokio::spawn(axum::serve(listener, service).into_future());
    (client, rx, task)
}

async fn stop(task: tokio::task::JoinHandle<std::io::Result<()>>) {
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn negotiation_is_scoped_to_the_endpoint() {
    let conflict = (401, "x-api-key and Authorization cannot both be used");
    let mut replies = vec![conflict, (200, "learned")];
    replies.extend([(200, "ok"); 5]);
    let (client, mut rx, task) = mock(replies).await;
    let learned = Learned::default();
    for (url, dual) in [
        ("http://relay.example/v1/messages", true),
        ("http://RELAY.example:80/v1/messages?beta=true", false),
        ("http://relay.example/v1/messages/count_tokens", false),
        ("http://other.example/v1/messages", true),
        ("http://relay.example:81/v1/messages", true),
        ("http://relay.example/team/v1/messages", true),
    ] {
        let request = client
            .post(url)
            .bearer_auth("fixture")
            .header("x-api-key", "fixture")
            .body("{}");
        let reply = learned.send("relay", request).await.unwrap();
        let (_, headers) = rx.try_recv().unwrap();
        assert!(headers.contains_key("x-api-key"));
        assert_eq!(headers.contains_key(AUTHORIZATION), dual, "{url}");
        if reply.text().await.unwrap() == "learned" {
            assert!(!rx.try_recv().unwrap().1.contains_key(AUTHORIZATION));
        }
    }
    stop(task).await;
}

#[tokio::test]
async fn coding_is_renegotiated_on_a_different_host() {
    let (client, mut rx, task) = mock(vec![
        (429, r#"{"code":1113}"#),
        (200, "learned"),
        (200, "ok"),
    ])
    .await;
    let learned = Learned::default();
    for host in ["open.bigmodel.cn", "api.z.ai"] {
        let url = format!("http://{host}/api/paas/v4/chat/completions");
        let r = learned
            .send("p", client.post(url).bearer_auth("fixture").body("{}"))
            .await
            .unwrap();
        assert_eq!(rx.try_recv().unwrap().0, "/api/paas/v4/chat/completions");
        if r.text().await.unwrap() == "learned" {
            assert_eq!(
                rx.try_recv().unwrap().0,
                "/api/coding/paas/v4/chat/completions"
            );
        }
    }
    stop(task).await;
}

#[tokio::test]
async fn learning_evicts_the_least_recently_used_endpoint() {
    let conflict = (401, "x-api-key and Authorization cannot both be used");
    let mut replies = [conflict, (200, "ok")].repeat(1024);
    replies.extend([(200, "ok"), conflict, (200, "ok"), (200, "ok"), (200, "ok")]);
    let (client, mut rx, task) = mock(replies).await;
    let learned = Learned::default();
    let ids = (0..=1024).map(|i| i.to_string()).collect::<Vec<_>>();
    let ask = |i: usize| {
        learned.send(
            &ids[i],
            client
                .post("http://relay.example/v1/messages")
                .bearer_auth("fixture")
                .header("x-api-key", "fixture")
                .body("{}"),
        )
    };
    for i in (0..1024).chain([0, 1024]) {
        assert_eq!(ask(i).await.unwrap().text().await.unwrap(), "ok");
        while rx.try_recv().is_ok() {}
    }
    for (i, dual) in [(0, false), (1, true)] {
        assert_eq!(ask(i).await.unwrap().status(), 200);
        assert_eq!(rx.try_recv().unwrap().1.contains_key(AUTHORIZATION), dual);
    }
    stop(task).await;
}

#[tokio::test]
async fn bearer_success_is_learned_and_last_rejection_is_returned() {
    for code in [200, 403] {
        let conflict = (401, "x-api-key and Authorization cannot both be used");
        let (c, mut rx, task) = mock(vec![
            conflict,
            (401, "key only failed"),
            (code, "bearer result"),
            (200, "next"),
        ])
        .await;
        let prefs = Learned::default();
        let ask = || {
            prefs.send(
                "relay",
                c.post("http://relay.example/v1/messages")
                    .header("x-api-key", "fixture")
                    .bearer_auth("fixture")
                    .body("{}"),
            )
        };
        let r = ask().await.unwrap();
        assert_eq!(r.status(), code);
        assert_eq!(r.text().await.unwrap(), "bearer result");
        assert_eq!(ask().await.unwrap().status(), 200);
        for (key, bearer) in [
            (true, true),
            (true, false),
            (false, true),
            (code != 200, true),
        ] {
            let (_, h) = rx.try_recv().unwrap();
            assert_eq!(h.contains_key("x-api-key"), key);
            assert_eq!(h.contains_key("authorization"), bearer);
        }
        stop(task).await;
    }
}

#[tokio::test]
async fn failed_coding_plan_keeps_the_payg_error() {
    let problem = r#"{"code":1113,"message":"payg refusal"}"#;
    let (c, mut rx, task) = mock(vec![(429, problem), (403, "plan refused"), (200, "ok")]).await;
    let prefs = Learned::default();
    let ask = || {
        prefs.send(
            "glm",
            c.post("http://open.bigmodel.cn/api/paas/v4/chat/completions")
                .body("{}"),
        )
    };
    let r = ask().await.unwrap();
    assert_eq!(r.status(), 429);
    assert_eq!(r.text().await.unwrap(), problem);
    assert_eq!(ask().await.unwrap().status(), 200);
    let path = "/api/paas/v4/chat/completions";
    for expected in [path, "/api/coding/paas/v4/chat/completions", path] {
        assert_eq!(rx.try_recv().unwrap().0, expected);
    }
    stop(task).await;
}

#[tokio::test]
async fn negotiation_survives_catalog_replacement_only_for_the_same_provider_and_key() {
    use crate::{Gateway, Sockets};
    use moepie_core::providers::{GatewayConfig, Provider};
    for coding in [false, true] {
        let first = if coding {
            (429, r#"{"code":1113}"#)
        } else {
            (401, "x-api-key and Authorization cannot both be used")
        };
        let (client, mut rx, task) = mock(vec![
            first,
            (200, "ok"),
            (200, "ok"),
            (200, "ok"),
            (200, "ok"),
        ])
        .await;
        let mut gateway = Gateway::new(GatewayConfig::default(), Sockets::default(), client);
        for (i, (id, token)) in [("p", "one"), ("p", "two"), ("q", "one"), ("p", "one")]
            .into_iter()
            .enumerate()
        {
            let config = serde_json::json!({"providers":[{"id":id,"models":["m"],"chat":"https://relay.example/v1","key":token}]});
            let config = GatewayConfig::parse(config.to_string().as_bytes()).unwrap();
            let frame = Arc::new(crate::live::Frame::explicit(config));
            gateway.source = Arc::new(move || frame.clone());
            let frame = gateway.pin();
            let p = frame.generation.providers.get(id).unwrap();
            let provider = Provider::selected(p, p.keys.first(), None).unwrap();
            let key = provider.key().unwrap();
            let req = if coding {
                gateway
                    .client
                    .post("http://open.bigmodel.cn/api/paas/v4/chat/completions")
                    .bearer_auth(key)
            } else {
                gateway
                    .client
                    .post("http://relay.example/v1/messages")
                    .bearer_auth(key)
                    .header("x-api-key", key)
            };
            let reply = gateway
                .listener
                .learned
                .send(&provider.id, req.body("{}"))
                .await
                .unwrap();
            assert_eq!(reply.text().await.unwrap(), "ok");
            let (path, headers) = rx.try_recv().unwrap();
            if coding {
                assert_eq!(path.contains("/coding/"), i == 3);
            } else {
                assert_eq!(headers.contains_key(AUTHORIZATION), i != 3);
            }
            if i == 0 {
                rx.try_recv().unwrap();
            }
        }
        assert!(rx.try_recv().is_err());
        stop(task).await;
    }
}

async fn diagnostic(body: reqwest::Body) -> String {
    let res = axum::http::Response::builder()
        .status(401)
        .header("Content-Type", "text/plain")
        .header("Retry-After", "7")
        .body(body)
        .unwrap();
    let (r, retry) = inspect(res.into(), quirks::both_refused).await;
    assert!(!retry);
    let (status, detail, delay) = crate::diagnostics::read(r, Some("fixture-secret-token")).await;
    let rejection = crate::diagnostics::reject(status, detail, delay, Protocol::Messages);
    assert_eq!(rejection.status(), 401);
    assert_eq!(rejection.headers()["Retry-After"], "7");
    let body = axum::body::to_bytes(rejection.into_body(), 8192)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    json["error"]["message"].as_str().unwrap().to_owned()
}

const PARTIAL: &[u8] = b"denied: fixture-secr";
const GENERIC: &str = "provider rejected the request";

#[tokio::test]
async fn inspection_reset_hides_the_secret_prefix() {
    let stream = futures_util::stream::iter([Ok(PARTIAL), Err(std::io::Error::other("reset"))]);
    assert_eq!(
        diagnostic(reqwest::Body::wrap_stream(stream)).await,
        GENERIC
    );
}

#[tokio::test(start_paused = true)]
async fn inspection_timeout_hides_the_secret_prefix() {
    use futures_util::{StreamExt, stream};
    let stream = stream::iter([Ok::<_, std::io::Error>(PARTIAL)]).chain(stream::pending());
    assert_eq!(
        diagnostic(reqwest::Body::wrap_stream(stream)).await,
        GENERIC
    );
}

#[tokio::test]
async fn inspection_requires_eof_even_after_a_complete_json_prefix() {
    let mut bytes = br#"{"error":{"message":"denied"}}"#.to_vec();
    bytes.resize(65536, b' ');
    assert_eq!(diagnostic(bytes.clone().into()).await, "denied");
    for cut in [1, 65535, 65536] {
        let stream = futures_util::stream::iter([
            Ok::<_, std::io::Error>(bytes[..cut].to_vec()),
            Ok(bytes[cut..].to_vec()),
            Ok(vec![b'x']),
        ]);
        assert_eq!(
            diagnostic(reqwest::Body::wrap_stream(stream)).await,
            GENERIC
        );
    }
}

#[tokio::test]
async fn inspection_retains_the_first_64_kib() {
    for (status, prefix, check) in [
        (
            401,
            "x-api-key and Authorization cannot both be used",
            quirks::both_refused as fn(u16, &[u8]) -> bool,
        ),
        (429, r#"{"code":1113}"#, quirks::coding_refused),
    ] {
        let mut bytes = prefix.as_bytes().to_vec();
        bytes.resize(65537, b' ');
        let res = axum::http::Response::builder()
            .status(status)
            .body(reqwest::Body::from(bytes.clone()))
            .unwrap();
        let (mut r, retry) = inspect(res.into(), check).await;
        assert!(retry);
        assert_eq!(r.status(), status);
        assert_eq!(r.chunk().await.unwrap().unwrap(), &bytes[..65536]);
        assert!(r.chunk().await.is_err());
    }
}
