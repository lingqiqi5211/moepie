//! A subprocess for host-specific black-box cases. The ordinary catalog
//! still requires HTTPS. Alter only the transport after endpoint selection.
use super::*;
use std::{env, net::SocketAddr};

#[test]
fn opencode_children_follow_agent_and_thread_lineage() {
    use moepie_protocol::quirks::Rules;
    let run = |host, agent: &str, of: &str, meta: &str, body: &[u8]| {
        let mut h = axum::http::HeaderMap::new();
        for (k, v) in [
            ("x-claude-code-session-id", "root"),
            ("x-claude-code-agent-id", agent),
            ("x-claude-code-parent-agent-id", of),
            ("x-codex-turn-metadata", meta),
        ] {
            h.insert(k, v.parse().unwrap());
        }
        lineage::headers(Rules::new(host, "", "m"), &h, body)
            .into_iter()
            .collect::<std::collections::HashMap<_, _>>()
    };
    let h = "opencode.ai";
    let id = "x-opencode-session-id";
    let p = "x-opencode-parent-session-id";
    let root = run(h, "", "", "", b"{}");
    let child = run(h, "a", "", "", b"{}");
    let sub = run(h, "b", "a", "", b"{}");
    assert_ne!(root[id], child[id]);
    assert_eq!(child[p], root[id]);
    assert_eq!(sub[p], child[id]);
    assert_ne!(sub[id], child[id]);
    let meta = r#"{"thread_source":"subagent","parent_thread_id":"main"}"#;
    let parent = run(h, "", "", meta, b"{}")[p].clone();
    assert_ne!(parent, root[id]);
    for m in [
        serde_json::json!({"x-codex-turn-metadata":meta}),
        serde_json::from_str(meta).unwrap(),
    ] {
        assert_eq!(
            run(
                h,
                "",
                "",
                "",
                serde_json::json!({"client_metadata":m})
                    .to_string()
                    .as_bytes()
            )[p],
            parent
        );
    }
    assert!(run("opencode.ai.example", "a", "", meta, b"{}").is_empty());
}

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
