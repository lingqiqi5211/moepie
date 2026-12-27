use super::*;
use axum::http::header::{CONTENT_ENCODING, CONTENT_TYPE};
use moepie_protocol::quirks::Rules;

mod stalled;

#[tokio::test(start_paused = true)]
async fn connection_timeouts_without_a_pool() {
    use stalled::Stage;
    let health = crate::run::offline::Health::default();
    let client = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    for stage in stalled::STAGES {
        if matches!(stage, Stage::Tunnel) {
            continue;
        }
        let error = stalled::stalled(stage, async |req, proxy, deadline| {
            assert!(proxy.is_none());
            Dispatch {
                peer: None,
                health: &health,
                network: None,
                // Without a pool, a provider setting cannot redirect this client.
                proxy: Some("http://unused.invalid"),
                tls: Default::default(),
                deadline,
                permit: None,
            }
            .execute(&client, req, None)
            .await
        })
        .await;
        match stage {
            Stage::Handshake => assert!(matches!(error, SendError::Connect), "{error:?}"),
            _ => assert!(matches!(error, SendError::Timeout), "{error:?}"),
        }
    }
}

#[tokio::test]
async fn cline_normalization_respects_chunks_mime_encoding_and_reset() {
    let envelope = Rules::new("api.cline.bot", "", "m").envelope().unwrap();
    let raw = r#"{"success":true,"data":{ "text":"字", "n":1.00 }}"#.as_bytes();
    for (mime, encoding, expected) in [
        (
            "application/json",
            None,
            r#"{ "text":"字", "n":1.00 }"#.as_bytes(),
        ),
        ("text/event-stream;json", None, raw),
        ("application/json", Some("gzip"), raw),
    ] {
        for cut in 0..=raw.len() {
            let stream =
                futures_util::stream::iter([Ok::<_, std::io::Error>(&raw[..cut]), Ok(&raw[cut..])]);
            let mut res = axum::http::Response::builder().header(CONTENT_TYPE, mime);
            if let Some(v) = encoding {
                res = res.header(CONTENT_ENCODING, v);
            }
            let res = res.body(reqwest::Body::wrap_stream(stream)).unwrap();
            let result = normalize(res.into(), envelope).await.unwrap();
            assert_eq!(result.status(), 200);
            assert_eq!(result.bytes().await.unwrap(), expected);
        }
    }
    let stream = futures_util::stream::iter([Ok(raw), Err(std::io::Error::other("reset"))]);
    let res = axum::http::Response::builder()
        .header(CONTENT_TYPE, "application/json")
        .body(reqwest::Body::wrap_stream(stream))
        .unwrap();
    assert!(matches!(
        normalize(res.into(), envelope).await,
        Err(SendError::Transport)
    ));
}
