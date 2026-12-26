//! Break the transport between SSE records without sending a clean EOF.
use super::*;
use futures_util::future::BoxFuture;
use moepie_gateway::live::{Network, NetworkError};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Segments {
    first: String,
    next: Option<&'static str>,
    calls: AtomicUsize,
}
impl Network for Segments {
    fn retire(&self, _: &reqwest::Url, _: Option<&str>) {}
    fn send_until<'a>(
        &'a self,
        _: reqwest::Request,
        _: Option<&'a str>,
        _: tokio::time::Instant,
    ) -> BoxFuture<'a, Result<reqwest::Response, NetworkError>> {
        Box::pin(async move {
            let body = match self.calls.fetch_add(1, Ordering::Relaxed) {
                0 => reqwest::Body::wrap_stream(futures_util::stream::iter([
                    Ok(self.first.clone()),
                    Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset)),
                ])),
                1 | 2 if self.next == Some("proxy") => return Err(NetworkError::Proxy),
                1 | 2 if self.next == Some("connect") => return Err(NetworkError::Connect),
                1 => reqwest::Body::from(
                    FINISH
                        .1
                        .replace("\"msg_c\"", "\"msg_c\",\"model\":\"resumed\""),
                ),
                _ => panic!("unexpected extra continuation"),
            };
            Ok(axum::http::Response::builder()
                .header("content-type", "text/event-stream")
                .body(body)
                .unwrap()
                .into())
        })
    }
}

async fn resume_after_cut(
    first: String,
    next: Option<&'static str>,
    restricted: bool,
) -> (Rig, String) {
    let link = Arc::new(Segments {
        first,
        next,
        calls: AtomicUsize::new(0),
    });
    let mut r = Rig::with_network(
        &[],
        |p| p[1].endpoints.anthropic = p[1].endpoints.chat.take(),
        true,
        |_| {},
        Some(link.clone()),
    )
    .await;
    if restricted {
        r.restricted([moepie_core::access::Edit::Models(vec!["b/m".into()])])
            .await;
    }
    let clock = frozen();
    let request = r
        .client
        .post(format!("{}/v1/responses", r.url))
        .json(&responses());
    let task = tokio::spawn(async move { request.send().await.unwrap().text().await.unwrap() });
    let count = if next.is_some() { 3 } else { 2 };
    for n in 1..count {
        patience::until(|| {
            task.is_finished()
                || link.calls.load(Ordering::Relaxed) == n
                    && r.gateway.admission().lanes().values().all(|l| l.busy == 0)
        })
        .await;
        if task.is_finished() {
            break;
        }
        tokio::time::advance(Duration::from_millis(n as u64 * 1000 + 2)).await;
    }
    patience::until(|| task.is_finished()).await;
    let text = task.await.unwrap();
    drop(clock);
    assert_eq!(link.calls.load(Ordering::Relaxed), count, "{text}");
    (r, text)
}

#[tokio::test]
async fn resumed_model_starts_with_a_clean_frame_and_retains_prior_observations() {
    for (first, expected) in [
        (START.1.to_owned(), "resumed"),
        (
            START
                .1
                .replace("\"msg_a\"", "\"msg_a\",\"model\":\"initial\""),
            "initial",
        ),
    ] {
        let (r, text) =
            resume_after_cut(first + "data: {\"type\":\"content_block_del", None, false).await;
        assert!(
            text.contains("response.completed") && text.contains("world"),
            "{text}"
        );
        r.gateway.services().shutdown().await.unwrap();
        let db = SqliteLedger::open(r.home.home()).unwrap();
        let row = db.request(1).unwrap().unwrap().record;
        db.close().unwrap();
        assert_eq!((row.input, row.output), (12, 6));
        assert_eq!(row.served, expected);
    }
}

#[tokio::test]
async fn resumed_transport_reports_connection_loss_for_connect_and_proxy() {
    for fault in ["connect", "proxy"] {
        for restricted in [false, true] {
            let (r, text) = resume_after_cut(START.1.into(), Some(fault), restricted).await;
            assert!(text.contains("response.failed"), "{text}");
            assert!(
                text.contains("connection lost mid-reply"),
                "{fault} {restricted} {text}"
            );
            assert!(!text.contains("provider rejected the request"));
            if restricted {
                assert!(
                    text.contains("provider: connection lost mid-reply"),
                    "{text}"
                );
            }
            assert_eq!(cases::route(&r).tries.len(), 3);
            r.gateway.services().shutdown().await.unwrap();
        }
    }
}
