use super::*;
use std::future::IntoFuture;

async fn mock(
    replies: Vec<(u16, &'static str)>,
) -> (
    reqwest::Client,
    tokio::sync::mpsc::Receiver<(String, HeaderMap)>,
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
    tokio::spawn(axum::serve(listener, service).into_future());
    (client, rx)
}

#[tokio::test]
async fn bearer_success_is_learned_and_last_rejection_is_returned() {
    for code in [200, 403] {
        let conflict = (401, "x-api-key and Authorization cannot both be used");
        let (c, mut rx) = mock(vec![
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
    }
}

#[tokio::test]
async fn failed_coding_plan_keeps_the_payg_error() {
    let problem = r#"{"code":1113,"message":"payg refusal"}"#;
    let (c, mut rx) = mock(vec![(429, problem), (403, "plan refused"), (200, "ok")]).await;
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
}

#[tokio::test]
async fn negotiation_survives_catalog_replacement_only_for_the_same_provider_and_key() {
    use crate::{Gateway, Sockets};
    use moepie_core::providers::Catalog;
    for coding in [false, true] {
        let first = if coding {
            (429, r#"{"code":1113}"#)
        } else {
            (401, "x-api-key and Authorization cannot both be used")
        };
        let (client, mut rx) = mock(vec![
            first,
            (200, "ok"),
            (200, "ok"),
            (200, "ok"),
            (200, "ok"),
        ])
        .await;
        let mut gateway = Gateway::new(Catalog::default(), Sockets::default(), client);
        for (i, (id, token)) in [("p", "one"), ("p", "two"), ("q", "one"), ("p", "one")]
            .into_iter()
            .enumerate()
        {
            let config = serde_json::json!({"providers":[{"id":id,"models":["m"],"chat":"https://relay.example/v1","key":token}]});
            gateway.catalog = Arc::new(Catalog::parse(config.to_string().as_bytes()).unwrap());
            let provider = &gateway.catalog.resolve("m").unwrap().provider;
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
        let (r, retry) = inspect(res.into(), check).await;
        assert!(retry);
        assert_eq!(r.status(), status);
        assert_eq!(r.bytes().await.unwrap(), &bytes[..65536]);
    }
}
