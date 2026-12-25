//! A subprocess for host-specific black-box cases. The ordinary catalog
//! still requires HTTPS. Alter only the transport after endpoint selection.
use super::*;
use std::{env, net::SocketAddr};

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
