//! A subprocess for host-specific black-box cases. The ordinary catalog
//! still requires HTTPS. Alter only the transport after endpoint selection.
use super::*;
use std::{env, net::SocketAddr};

#[test]
fn compresses_only_opencode_https_once() {
    use std::io::Read;
    let client = Client::builder().no_proxy().build().unwrap();
    let data = br#"{"model":"m","messages":[]}"#;
    for (url, gzip) in [
        ("https://opencode.ai/zen/v1/messages", true),
        ("https://api.opencode.ai/go", true),
        ("https://opencode.ai.example/go", false),
        ("http://opencode.ai/go", false),
    ] {
        let mut req = client
            .post(url)
            .body(data.as_slice())
            .header("content-length", data.len())
            .build()
            .unwrap();
        vendor::compress(&mut req);
        vendor::compress(&mut req);
        let bytes = req.body().unwrap().as_bytes().unwrap();
        if gzip {
            assert_eq!(req.headers()["content-encoding"], "gzip");
            assert!(!req.headers().contains_key("content-length"));
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(bytes)
                .read_to_end(&mut out)
                .unwrap();
            assert_eq!(out, data);
        } else {
            assert!(!req.headers().contains_key("content-encoding"));
            assert_eq!(bytes, data);
        }
    }
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "launched by the conformance runner with private loopback endpoints"]
async fn vendor_fixture() {
    let listen: SocketAddr = env::var("MAGPIE_ADDR").unwrap().parse().unwrap();
    let proxy: SocketAddr = env::var("MOEPIE_FIXTURE_PROXY").unwrap().parse().unwrap();
    assert!(listen.ip().is_loopback() && proxy.ip().is_loopback());
    let catalog = Catalog::load(std::path::Path::new("gateway.json")).unwrap();
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .no_proxy()
        .proxy(reqwest::Proxy::all(format!("http://{proxy}")).unwrap())
        .build()
        .unwrap();
    let mut state = Gateway::new(catalog, Sockets::default(), client);
    state.post = |client, mut url| {
        url.set_scheme("http").unwrap();
        client.post(url)
    };
    let socket = tokio::net::TcpListener::bind(listen).await.unwrap();
    axum::serve(
        socket,
        routes(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .unwrap();
}
