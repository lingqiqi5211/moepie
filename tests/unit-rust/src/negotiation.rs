use super::*;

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
