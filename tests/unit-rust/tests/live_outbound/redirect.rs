use axum::{
    Router,
    body::Bytes,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::IntoResponse,
};
use moepie_server::outbound::{Clients, SendError};
use reqwest::{Body, Request};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

#[derive(Debug)]
struct Hit {
    path: String,
    method: Method,
    data: Bytes,
    typed: bool,
    authorized: bool,
}

struct Vendor {
    base: String,
    hits: Arc<Mutex<Vec<Hit>>>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Vendor {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl Vendor {
    async fn start(chain: Vec<(u16, String)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        assert!(!matches!(addr.port(), 3425 | 3430));
        let hits = Arc::new(Mutex::new(Vec::new()));
        let seen = hits.clone();
        let app = Router::new().fallback(
            move |method: Method, uri: Uri, headers: HeaderMap, data: Bytes| {
                let mut hits = seen.lock().unwrap();
                let reply = chain.get(hits.len()).cloned();
                hits.push(Hit {
                    path: uri.to_string(),
                    method,
                    data,
                    typed: headers.contains_key(header::CONTENT_TYPE),
                    authorized: headers.contains_key(header::AUTHORIZATION),
                });
                async move {
                    match reply {
                        Some((code, to)) => (
                            StatusCode::from_u16(code).unwrap(),
                            [(header::LOCATION, to)],
                        )
                            .into_response(),
                        None => "done".into_response(),
                    }
                }
            },
        );
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        Self {
            base: format!("http://{addr}"),
            hits,
            task,
        }
    }
    fn request(&self, method: Method, body: Body) -> Request {
        let mut r = Request::new(method, format!("{}/api/start", self.base).parse().unwrap());
        r.headers_mut()
            .insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
        r.headers_mut()
            .insert(header::AUTHORIZATION, "example".parse().unwrap());
        *r.body_mut() = Some(body);
        r
    }
}

#[tokio::test]
async fn method_and_body_follow_go_rules() {
    let pool = Clients::new("direct");
    for code in [301, 302, 303, 307, 308] {
        for method in [Method::POST, Method::HEAD, Method::GET] {
            let s =
                Vendor::start(vec![(code, "next?ok=1#part".into()), (308, "/end".into())]).await;
            let response = pool
                .send(s.request(method.clone(), "sample".into()), None)
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let hits = s.hits.lock().unwrap();
            assert_eq!(hits.len(), 3);
            assert_eq!(hits[1].path, "/api/next?ok=1");
            assert_eq!(hits[2].path, "/end");
            for hit in &hits[1..] {
                assert_eq!(
                    hit.method,
                    if code < 307 && method != Method::HEAD {
                        Method::GET
                    } else {
                        method.clone()
                    }
                );
                assert_eq!(hit.data, if code < 307 { "" } else { "sample" });
                assert_eq!(hit.typed, code >= 307);
                assert!(hit.authorized);
            }
        }
    }
}

#[tokio::test]
async fn never_replay_streams_or_cross_an_origin_or_report_the_query() {
    let pool = Clients::new("direct");
    let other = Vendor::start(vec![]).await;
    let stream = || {
        Body::wrap_stream(futures_util::stream::iter([Ok::<_, std::io::Error>(
            "upload",
        )]))
    };
    for code in [307, 308] {
        let s = Vendor::start(vec![(code, "/end".into())]).await;
        let err = pool
            .send(s.request(Method::POST, stream()), None)
            .await
            .unwrap_err();
        assert_eq!(err, SendError::Redirect(code));
        assert_eq!(s.hits.lock().unwrap().len(), 1);
    }
    let s = Vendor::start(vec![(303, "/end".into())]).await;
    assert_eq!(
        pool.send(s.request(Method::POST, stream()), None)
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(s.hits.lock().unwrap()[1].method, Method::GET);
    for destination in [
        &other.base,
        "https://127.0.0.1",
        "//localhost",
        "http://[bad",
    ] {
        let s = Vendor::start(vec![(302, format!("{destination}/end?hidden=example"))]).await;
        let err = pool
            .send(s.request(Method::POST, "x".into()), None)
            .await
            .unwrap_err();
        assert_eq!(err, SendError::Redirect(302));
        assert!(!format!("{err} {err:?}").contains("example"));
        assert_eq!(s.hits.lock().unwrap().len(), 1);
    }
    assert!(other.hits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn streamed_post_then_bodyless_redirect_checks_original_replayability() {
    let pool = Clients::new("direct");
    for first in [301, 302, 303] {
        for second in [307, 308] {
            let s = Vendor::start(vec![(first, "/status".into()), (second, "/end".into())]).await;
            let stream = Body::wrap_stream(futures_util::stream::iter([Ok::<_, std::io::Error>(
                "upload",
            )]));
            let result = pool.send(s.request(Method::POST, stream), None).await;
            let hits = s.hits.lock().unwrap();
            assert_eq!(hits[0].data, "upload");
            assert_eq!(hits[1].method, Method::GET);
            assert!(hits[1].data.is_empty() && !hits[1].typed);
            assert_eq!(result.unwrap_err(), SendError::Redirect(second));
            assert_eq!(hits.len(), 2);
        }
    }
}

pub(super) async fn compare_chain(row: &serde_json::Value) {
    let first = row["first"].as_u64().unwrap() as u16;
    let second = row["second"].as_u64().unwrap() as u16;
    let s = Vendor::start(vec![(first, "/status".into()), (second, "/end".into())]).await;
    let body = if row["stream"].as_bool().unwrap() {
        Body::wrap_stream(futures_util::stream::iter([Ok::<_, std::io::Error>(
            "upload",
        )]))
    } else {
        Body::from("upload")
    };
    let status = match Clients::new("direct")
        .send(s.request(Method::POST, body), None)
        .await
    {
        Ok(reply) => reply.status().as_u16(),
        Err(SendError::Redirect(status)) => status,
        Err(err) => panic!("{err}"),
    };
    let actual: Vec<_> = s
        .hits
        .lock()
        .unwrap()
        .iter()
        .map(|hit| format!("{}:{}", hit.method, std::str::from_utf8(&hit.data).unwrap()))
        .collect();
    assert_eq!(row["hits"], serde_json::json!(actual));
    assert_eq!(row["status"], status);
}

#[tokio::test]
async fn nine_hops_only() {
    let pool = Clients::new("direct");
    for n in [9, 10] {
        let s = Vendor::start(vec![(307, "/loop".into()); n]).await;
        let result = pool
            .send(s.request(Method::POST, "data".into()), None)
            .await;
        if n == 9 {
            assert_eq!(result.unwrap().status(), 200);
        } else {
            assert_eq!(result.unwrap_err(), SendError::Redirect(307));
        }
        assert_eq!(s.hits.lock().unwrap().len(), 10);
    }
}
