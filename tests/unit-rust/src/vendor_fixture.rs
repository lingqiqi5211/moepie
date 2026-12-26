//! A subprocess for host-specific and routing black-box cases. After T12
//! adds directory startup, use `moepie serve` with a data directory and
//! remove the routing fixture. Only the vendor proxy changes transport.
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
fn codex_client_identity_is_scoped_to_key_relays() {
    let c = Client::builder().no_proxy().build().unwrap();
    for (ua, origin, wire, pass) in [
        ("Codex/1", "", Protocol::Chat, true),
        ("cli", "acp-extension-codex", Protocol::Responses, true),
        ("other", "", Protocol::Chat, false),
        ("codex", "", Protocol::Messages, false),
    ] {
        let mut h = axum::http::HeaderMap::new();
        for (key, value) in [
            ("user-agent", ua),
            ("originator", origin),
            ("session-id", "sid"),
            ("x-codex-turn-metadata", "{}"),
            ("x-client-request-id", "rid"),
            ("x-openai-test", "fixture"),
            ("x-openai-internal-codex-responses-lite", "1"),
            ("x-codex-turn-state", "private"),
            ("x-openai-codex-luna-reserve", "private"),
            ("x-codex-authorization", "private"),
            ("cookie", "private"),
        ] {
            h.insert(key, value.parse().unwrap());
        }
        let r = moepie_protocol::quirks::Rules::new("relay.example", "", "m");
        let req = vendor::headers(
            c.post("https://relay.example/v1"),
            r,
            &h,
            wire,
            vendor::HeaderContext::new(None, b"{}"),
        )
        .build()
        .unwrap();
        for k in [
            "originator",
            "session-id",
            "x-codex-turn-metadata",
            "x-openai-test",
            "x-client-request-id",
        ] {
            assert_eq!(req.headers().contains_key(k), pass);
        }
        assert!(
            !req.headers()
                .contains_key("x-openai-internal-codex-responses-lite")
        );
        assert!(req.headers().values().all(|v| v != "private"));
    }
}

#[test]
fn bili_session_reaches_only_its_proxy_path() {
    let mut h = axum::http::HeaderMap::new();
    for k in [
        "x-bili-plugin",
        "x-bili-plugin-conversation",
        "x-custom",
        "authorization",
    ] {
        h.insert(k, "fixture".parse().unwrap());
    }
    let sent = vendor::bili("/bili/https://up.example/v1/responses", &h);
    assert_eq!(sent.len(), 2);
    assert!(sent.keys().all(|k| k.as_str().starts_with("x-bili-")));
    for path in ["/v1/responses", "/v1/bili/x", "/bilibili/x"] {
        assert!(vendor::bili(path, &h).is_empty());
    }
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
        vendor::Transport::compress(&mut req);
        vendor::Transport::compress(&mut req);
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

#[test]
fn zen_free_headers_strip_agent_identity_and_leave_others_untouched() {
    let c = Client::builder().no_proxy().build().unwrap();
    let mut claude = axum::http::HeaderMap::new();
    for (k, v) in [
        ("user-agent", "claude-cli/2.1.0 (external, cli)"),
        ("anthropic-version", "2023-06-01"),
        ("anthropic-beta", "prompt-caching-2024-07-31"),
        ("x-app", "cli"),
        ("x-stainless-lang", "js"),
        (
            "x-opencode-project",
            "0123456789abcdef0123456789abcdef01234567",
        ),
    ] {
        claude.insert(k, v.parse().unwrap());
    }
    let free_rules =
        moepie_protocol::quirks::Rules::new("opencode.ai", "opencode", "mimo-v2.6-flash-free");
    let msg_req = vendor::headers(
        c.post("https://opencode.ai/inference/anthropic/v1/messages"),
        free_rules,
        &claude,
        Protocol::Messages,
        vendor::HeaderContext::new(Some("public"), b"{}"),
    )
    .build()
    .unwrap();
    assert_eq!(msg_req.headers()["user-agent"], "opencode/latest/2.4.4/cli");
    assert_eq!(msg_req.headers()["accept"], "*/*");
    assert_eq!(msg_req.headers()["x-opencode-client"], "cli");
    assert_eq!(
        msg_req.headers()["x-opencode-project"],
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert_eq!(msg_req.headers()["anthropic-version"], "2023-06-01");
    assert_eq!(
        msg_req.headers()["anthropic-beta"],
        "prompt-caching-2024-07-31"
    );
    assert_eq!(msg_req.headers()["authorization"], "Bearer public");
    assert_eq!(msg_req.headers()["x-api-key"], "public");
    assert!(!msg_req.headers().contains_key("x-app"));
    assert!(!msg_req.headers().contains_key("x-stainless-lang"));

    let mut codex = axum::http::HeaderMap::new();
    for (k, v) in [
        ("user-agent", "codex_cli_rs/0.200.0"),
        ("originator", "codex_cli_rs"),
        ("x-codex-turn-metadata", "{}"),
        ("session-id", "sid-1"),
    ] {
        codex.insert(k, v.parse().unwrap());
    }
    let resp_req = vendor::headers(
        c.post("https://opencode.ai/inference/openai/v1/responses"),
        free_rules,
        &codex,
        Protocol::Responses,
        vendor::HeaderContext::new(Some("public"), b"{}"),
    )
    .build()
    .unwrap();
    assert_eq!(
        resp_req.headers()["user-agent"],
        "opencode/latest/2.4.4/cli"
    );
    assert_eq!(resp_req.headers()["authorization"], "Bearer public");
    assert!(!resp_req.headers().contains_key("originator"));
    assert!(!resp_req.headers().contains_key("x-codex-turn-metadata"));
    assert!(!resp_req.headers().contains_key("session-id"));
    assert!(!resp_req.headers().contains_key("x-api-key"));

    // Negative controls: paid Zen, OpenCode Go, and unrelated host keep agent headers.
    let paid = moepie_protocol::quirks::Rules::new("opencode.ai", "opencode", "kimi-k2.6");
    let paid_req = vendor::headers(
        c.post("https://opencode.ai/zen/v1/messages"),
        paid,
        &claude,
        Protocol::Messages,
        vendor::HeaderContext::new(Some("sk-paid"), b"{}"),
    )
    .build()
    .unwrap();
    assert_eq!(paid_req.headers()["x-app"], "cli");
    assert_eq!(paid_req.headers()["x-stainless-lang"], "js");

    let go_req = vendor::headers(
        c.post("https://opencode.ai/inference/go/openai/v1/responses"),
        free_rules,
        &codex,
        Protocol::Responses,
        vendor::HeaderContext::new(Some("sk-go"), b"{}"),
    )
    .build()
    .unwrap();
    assert_eq!(go_req.headers()["originator"], "codex_cli_rs");
    assert_eq!(go_req.headers()["x-codex-turn-metadata"], "{}");

    let relay_rules =
        moepie_protocol::quirks::Rules::new("relay.example", "", "mimo-v2.6-flash-free");
    let relay_req = vendor::headers(
        c.post("https://relay.example/zen/v1/responses"),
        relay_rules,
        &codex,
        Protocol::Responses,
        vendor::HeaderContext::new(Some("sk-relay"), b"{}"),
    )
    .build()
    .unwrap();
    assert_eq!(relay_req.headers()["originator"], "codex_cli_rs");
    assert!(!relay_req.headers().contains_key("x-opencode-client"));

    // Catalog zero-cost model without `-free` suffix uses the single `zen_free` decision
    // and per-caller-key isolated session tables.
    let zero_rules = moepie_protocol::quirks::Rules::new("opencode.ai", "opencode", "alpha-zero");
    let sessions = crate::zen_free::Sessions::default();
    let mut claude_with_session = claude.clone();
    claude_with_session.insert("x-session-id", "shared-conv".parse().unwrap());
    let req_a = vendor::headers_with(
        c.post("https://opencode.ai/inference/anthropic/v1/messages"),
        zero_rules,
        &claude_with_session,
        Protocol::Messages,
        vendor::HeaderContext {
            key: Some("public"),
            body: b"{}",
            seed_body: b"{}",
            zen_free: true,
            sessions: Some((&sessions, "key-a", 1_790_000_000_000)),
        },
    )
    .build()
    .unwrap();
    let req_a2 = vendor::headers_with(
        c.post("https://opencode.ai/inference/anthropic/v1/messages"),
        zero_rules,
        &claude_with_session,
        Protocol::Messages,
        vendor::HeaderContext {
            key: Some("public"),
            body: b"{}",
            seed_body: b"{}",
            zen_free: true,
            sessions: Some((&sessions, "key-a", 1_790_000_000_100)),
        },
    )
    .build()
    .unwrap();
    let req_b = vendor::headers_with(
        c.post("https://opencode.ai/inference/anthropic/v1/messages"),
        zero_rules,
        &claude_with_session,
        Protocol::Messages,
        vendor::HeaderContext {
            key: Some("public"),
            body: b"{}",
            seed_body: b"{}",
            zen_free: true,
            sessions: Some((&sessions, "key-b", 1_790_000_000_000)),
        },
    )
    .build()
    .unwrap();
    assert!(!req_a.headers().contains_key("x-app"));
    assert!(!req_a.headers().contains_key("x-stainless-lang"));
    let ses_a = req_a.headers()["x-opencode-session-id"].to_str().unwrap();
    let ses_a2 = req_a2.headers()["x-opencode-session-id"].to_str().unwrap();
    let ses_b = req_b.headers()["x-opencode-session-id"].to_str().unwrap();
    assert!(moepie_protocol::quirks::zen_free::is_real_session(ses_a));
    assert!(moepie_protocol::quirks::zen_free::is_real_session(ses_b));
    assert_eq!(ses_a, ses_a2);
    assert_ne!(ses_a, ses_b);
    let b3_a = req_a.headers()["b3"].to_str().unwrap();
    let b3_a2 = req_a2.headers()["b3"].to_str().unwrap();
    let b3_b = req_b.headers()["b3"].to_str().unwrap();
    assert_eq!(&b3_a[..32], &b3_a2[..32]);
    assert_ne!(&b3_a[33..49], &b3_a2[33..49]);
    assert_ne!(&b3_a[..32], &b3_b[..32]);
}

#[tokio::test(flavor = "current_thread")]
#[ignore = "launched by the conformance runner with private loopback endpoints"]
async fn vendor_fixture() {
    let listen: SocketAddr = env::var("MAGPIE_ADDR").unwrap().parse().unwrap();
    assert!(listen.ip().is_loopback());
    let mut catalog = GatewayConfig::load(std::path::Path::new("gateway.json")).unwrap();
    if let Ok(options) = env::var("MOEPIE_FIXTURE_ROUTING") {
        let mut routes: std::collections::BTreeMap<String, moepie_core::providers::JsonFields> =
            serde_json::from_str(&options).unwrap();
        for p in &mut catalog.providers.providers {
            if let Some(fields) = routes.remove(&p.id) {
                assert!(
                    fields
                        .keys()
                        .all(|k| matches!(k.as_str(), "maxConcurrency" | "fallback"))
                );
                p.routing = fields;
            }
        }
        assert!(routes.is_empty());
        let socket = tokio::net::TcpListener::bind(listen).await.unwrap();
        let app = router(catalog)
            .unwrap()
            .into_make_service_with_connect_info::<SocketAddr>();
        // The runner owns the only writer. EOF also handles abrupt parent exit.
        let parent =
            tokio::task::spawn_blocking(|| std::io::Read::read(&mut std::io::stdin(), &mut [0]));
        tokio::select! {
            _ = parent => (),
            result = axum::serve(socket, app) => result.unwrap(),
        }
        return;
    }
    let proxy: SocketAddr = env::var("MOEPIE_FIXTURE_PROXY").unwrap().parse().unwrap();
    assert!(proxy.ip().is_loopback());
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
