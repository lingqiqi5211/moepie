use super::*;

#[tokio::test]
async fn browser_boundary() {
    let (_h, mut g) = setup();
    policy(&mut g).hosts.push("desk.local".into());
    for host in [
        "LOCALHOST.:8080",
        "127.0.0.2",
        "[::1]:443",
        "[::ffff:127.0.0.1]",
        "host.docker.internal",
        "DESK.local.",
    ] {
        assert_eq!(
            code(&g, HERE, &[("host", host), ("user-agent", "Mozilla/5")]).await,
            200,
            "{host}"
        );
    }
    for header in [
        ("sec-fetch-site", "same-origin"),
        ("sec-fetch-mode", "cors"),
        ("user-agent", "Mozilla/5"),
        ("origin", "http://evil.example"),
    ] {
        assert_eq!(
            code(&g, HERE, &[("host", "evil.example"), header]).await,
            403
        );
        assert_eq!(
            code(
                &g,
                HERE,
                &[("host", "evil.example"), header, ("x-api-key", GOOD)]
            )
            .await,
            200
        );
    }
    assert_eq!(
        code(
            &g,
            HERE,
            &[("host", "evil.example"), ("user-agent", "agent/1")]
        )
        .await,
        200
    );
    // Only the bare name is this computer: anyone can register the others.
    for host in [
        "wails.localhost",
        "localhost.example",
        "localhost.example:8080",
        "localhostile",
    ] {
        assert_eq!(
            code(&g, HERE, &[("host", host), ("user-agent", "Mozilla/5")]).await,
            403,
            "{host}"
        );
    }
}

#[tokio::test]
async fn browser_origins() {
    let (_h, mut g) = setup();
    policy(&mut g).hosts.push("desk.local".into());
    for origin in [
        "http://localhost:1234",
        "http://127.0.0.2",
        "https://[::1]",
        "http://[::ffff:127.0.0.1]",
        "chrome-extension://abcdef",
        "app://desktop",
        "file://",
        "vscode-webview://1abc",
        "tauri://localhost",
    ] {
        assert_eq!(code(&g, HERE, &[("origin", origin)]).await, 200, "{origin}");
    }
    for origin in ["null", "https://evil.localhost", "http://a.localhost.:80"] {
        assert_eq!(code(&g, HERE, &[("origin", origin)]).await, 403);
        assert_eq!(
            code(&g, HERE, &[("origin", origin), ("x-api-key", GOOD)]).await,
            200
        );
    }
    for windows in [false, true] {
        policy(&mut g).windows = windows;
        for origin in ["http://TAURI.localhost", "https://wails.localhost:444"] {
            assert_eq!(
                code(&g, HERE, &[("origin", origin)]).await,
                if windows { 200 } else { 403 }
            );
        }
        assert_eq!(
            code(&g, HERE, &[("origin", "http://tauri.localhost.evil")]).await,
            403
        );
    }
    for peer in [HERE, LAN] {
        for origin in [
            "https://unlisted.example",
            "http://localhost.example",
            "https://192.0.2.7",
            "http://app.example",
            "https://app.example:444",
        ] {
            assert_eq!(
                code(&g, peer, &[("origin", origin), ("x-api-key", GOOD)]).await,
                403
            );
        }
    }
    for (host, origin, expected) in [
        ("desk.local:80", "http://desk.local", 200),
        ("desk.local", "https://desk.local:443", 200),
        ("desk.local:80", "https://desk.local", 403),
        ("desk.local", "https://desk.local:8443", 403),
    ] {
        assert_eq!(
            code(&g, HERE, &[("host", host), ("origin", origin)]).await,
            expected
        );
    }
}
#[tokio::test]
async fn cors_exact_names() {
    let (_home, mut g) = setup();
    for raw in [
        "https://app.example.",
        "https://app.example.:443",
        "http://localhost.",
    ] {
        assert_eq!(
            code(&g, HERE, &[("origin", raw), ("x-api-key", GOOD)]).await,
            403,
            "{raw}"
        );
    }
    let settings = GatewaySettings {
        cors_origins: vec![APP.into(), "*".into()],
        ..Default::default()
    };
    g.policy = Arc::new(Policy::new(Some(&settings), ""));
    assert_eq!(
        code(&g, HERE, &[("origin", APP), ("x-api-key", GOOD)]).await,
        403
    );
    assert!(
        guard::origin::Origin::configured("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.")
            .is_none()
    );
}
#[tokio::test]
async fn malformed() {
    let (_h, g) = setup();
    for host in [
        "",
        "localhost:65536",
        "local host",
        "localhost..",
        "localhost:",
        "localhost:+80",
        "foo@localhost",
        "[foo]",
        "[::1]evil",
        "::1",
        "localhost/",
        "a..b",
        "-bad",
        "bad-",
        "foo,bar",
        "[::1%3]",
    ] {
        assert_eq!(
            code(&g, HERE, &[("host", host), ("x-api-key", GOOD)]).await,
            403,
            "{host}"
        );
    }
    for origin in [
        "",
        "Null",
        "https:/localhost",
        "http://a@localhost",
        "https://localhost?x",
        "http://localhost/",
        "https://localhost#foo",
        "http://localhost:bad",
        "http://localhost, http://evil.example",
        "1abc://localhost",
        "ab$://localhost",
        "http://[::1",
        "https://localhost\\foo",
    ] {
        assert_eq!(
            code(&g, HERE, &[("origin", origin), ("x-api-key", GOOD)]).await,
            403,
            "{origin}"
        );
    }
    for (k, v) in [
        ("host", "localhost"),
        ("origin", "http://localhost"),
        ("x-api-key", GOOD),
        ("authorization", GOOD),
    ] {
        assert_eq!(code(&g, HERE, &[(k, v), (k, v)]).await, 403);
    }
    let mut req = request(HERE, "/", &[]);
    req.headers_mut().remove("host");
    assert_eq!(status(&g, &mut req).await, 403);
    let mut req = request(HERE, "http://elsewhere.example/", &[]);
    assert_eq!(status(&g, &mut req).await, 403);
    for bad in [
        "*",
        "https://*.example",
        "app://desktop",
        "chrome-extension://foo",
        "moz-extension://abcdefgh",
        "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:80",
    ] {
        assert!(guard::origin::Origin::configured(bad).is_none());
    }
    assert!(
        guard::origin::Origin::configured("moz-extension://00112233-4455-6677-8899-aabbccddeeff")
            .is_some()
    );
}
#[tokio::test]
async fn preflight() {
    let (_h, g) = setup();
    for origin in [APP, "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"] {
        let h = [
            ("origin", origin),
            ("access-control-request-method", "GET"),
            (
                "access-control-request-headers",
                "authorization, x_1, x-ok, bad name;,",
            ),
            ("access-control-request-private-network", "true"),
        ];
        let mut r = request(HERE, "/", &h);
        assert_eq!(status(&g, &mut r).await, 401);
        *r.method_mut() = Method::OPTIONS;
        let cors = g.authorize(&mut r).await.unwrap();
        assert!(cors.preflight);
        for (name, v) in [
            ("access-control-allow-origin", origin),
            ("vary", "Origin"),
            ("access-control-expose-headers", "X-Magpie-Session"),
            ("access-control-allow-methods", "GET, POST, OPTIONS"),
            ("access-control-allow-headers", "authorization, x_1, x-ok"),
            ("access-control-allow-private-network", "true"),
            ("access-control-max-age", "600"),
        ] {
            assert_eq!(cors.headers[name], v);
        }
        let mut r = request(LAN, "/", &h);
        *r.method_mut() = Method::OPTIONS;
        assert_eq!(status(&g, &mut r).await, 401);
        r.headers_mut().insert("x-api-key", GOOD.parse().unwrap());
        assert_eq!(status(&g, &mut r).await, 204);
        let mut r = request(HERE, "/", &[("origin", origin)]);
        *r.method_mut() = Method::OPTIONS;
        assert_eq!(status(&g, &mut r).await, 401);
    }
}
#[tokio::test]
async fn wsl_boundary() {
    let (home, mut g) = setup();
    let dir = home.path("private");
    assert!(WslKey::load(&dir).unwrap().is_none());
    let key = WslKey::provision(&dir).unwrap();
    assert_eq!(key.len(), 52);
    assert!(key.starts_with("wsl-"));
    assert_eq!(WslKey::provision(&dir).unwrap(), key);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(dir.join("wsl-key"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
    policy(&mut g).shared = false;
    policy(&mut g).wsl = Some(Wsl::new(
        WslKey::load(&dir).unwrap().unwrap(),
        &["172.17.32.1/20"],
        vec![ip(LAN)],
    ));
    let (guest, host) = ("172.17.38.240", "172.17.32.1");
    for (peer, dest, expected) in [
        (guest, host, 200),
        (guest, LAN, 200),
        (LAN, LAN, 200),
        (LAN, host, 403),
        (guest, "192.0.2.8", 403),
        ("192.0.2.8", LAN, 403),
        (guest, HERE, 403),
        (guest, "0.0.0.0", 403),
    ] {
        let mut r = request(peer, "/", &[("x-api-key", &format!("{key}-codex"))]);
        r.extensions_mut().insert(Destination(ip(dest)));
        assert_eq!(status(&g, &mut r).await, expected);
        if expected == 200 {
            assert!(caller(&r).local);
            assert_eq!(caller(&r).peer, ip(peer));
            assert_eq!(caller(&r).agent, "codex");
            assert_eq!(r.headers()["x-api-key"], "magpie");
        }
    }
    for v in [
        "magpie".to_owned(),
        format!("{key}x"),
        format!("{key}-"),
        format!("wsl-{}", "x".repeat(48)),
        key.clone(),
    ] {
        let mut r = request(guest, "/", &[("authorization", &format!("Bearer {v}"))]);
        assert_eq!(status(&g, &mut r).await, 403);
        r.extensions_mut().insert(Destination(ip(host)));
        if v == key {
            r.headers_mut().insert("forwarded", HERE.parse().unwrap());
        }
        assert_eq!(status(&g, &mut r).await, 403);
    }
    let mut r = request(guest, "/", &[("authorization", &format!("Bearer {key}"))]);
    r.extensions_mut().insert(Destination(ip(host)));
    assert_eq!(status(&g, &mut r).await, 200);
    std::fs::write(dir.join("wsl-key"), b"damaged").unwrap();
    assert_eq!(
        WslKey::provision(&dir).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    assert_eq!(std::fs::read(dir.join("wsl-key")).unwrap(), b"damaged");
}
#[test]
fn client_paths() {
    for path in [
        "/v1/",
        "/v1beta/models",
        "/models",
        "/chat/completions",
        "/responses",
        "/messages",
        "/images",
        "/embeddings",
        "/rerank",
        "/audio",
        "/videos",
        "/muse-code/models",
        "/backend-api/codex/responses",
        "/alpha/search",
        "/mcp/a",
        "/me",
    ] {
        assert!(client_path(path), "{path}");
    }
    for path in [
        "",
        "/",
        "/v1x",
        "/v1/../api",
        "/v1//",
        "/v1/./",
        "/api/v1",
        "/_magpie/x",
        "/v1/%2e",
        "/v1/\\",
        "/v1/a?b",
        "/v1/a#b",
        "/mcpx",
    ] {
        assert!(!client_path(path), "{path}");
    }
}
#[tokio::test]
async fn agent_and_remote() {
    let (_h, mut g) = setup();
    policy(&mut g)
        .agents
        .prefixes
        .push(("tool".into(), "recognized".into()));
    for (token, ua, want) in [
        ("magpie-alma", "ai-sdk/openai", "alma"),
        ("magpie", "ai-sdk/openai", "ai-sdk"),
        ("magpie-cli", "Bun/1", "codex"),
        ("magpie-", "OpenAI/JS 2", "OpenAI"),
        ("magpie", "Cursor/1", "cursor-local"),
        ("magpie", "Mozilla/5 Claude/1", "claude-desktop"),
        ("magpie", "toolbox/1", "recognized"),
        ("magpie", "", "other"),
    ] {
        let mut r = request(
            HERE,
            "/",
            &[
                ("authorization", token),
                ("user-agent", ua),
                ("x-magpie-agent", "forged"),
                ("x-magpie-via", "forged"),
            ],
        );
        assert_eq!(status(&g, &mut r).await, 200);
        assert_eq!(caller(&r).agent, want);
        assert_eq!(
            caller(&r).ttl.as_deref(),
            (want == "claude-desktop").then_some("default")
        );
        assert_eq!(caller(&r).via, None);
        assert_eq!(
            caller(&r).remote_headers("box.local")["x-magpie-via"],
            "box"
        );
    }
    for (h, want) in [
        (vec![("x-anthropic-surface", "Operon")], "claude-science"),
        (
            vec![("originator", "Claude Code"), ("x-codex-window-id", "1")],
            "codex",
        ),
        (
            vec![
                ("user-agent", "Claude Code"),
                ("x-codex-turn-metadata", "{}"),
            ],
            "codex",
        ),
        (vec![("originator", "Claude Code")], "other"),
    ] {
        let mut r = request(HERE, "/", &h);
        assert_eq!(status(&g, &mut r).await, 200);
        assert_eq!(caller(&r).agent, want);
    }
}

#[tokio::test]
async fn remote_metadata() {
    let (_h, g) = setup();
    for (sent, expected) in [("1h", "1h"), ("5m", "5m"), ("invalid", "default")] {
        let mut r = request(
            HERE,
            "/",
            &[
                ("user-agent", "magpie/1"),
                ("x-magpie-agent", "claude-desktop"),
                ("x-magpie-claude-cache-ttl", sent),
            ],
        );
        assert_eq!(status(&g, &mut r).await, 200);
        assert_eq!(
            caller(&r).remote_headers("box")["x-magpie-claude-cache-ttl"],
            expected
        );
    }
    let mut r = request(
        LAN,
        "/agent/cli/v1/models?a=b",
        &[
            ("x-api-key", GOOD),
            ("user-agent", "magpie/1"),
            ("x-magpie-agent", "alma"),
            ("x-magpie-via", "relay"),
            ("x-magpie-session", &"a".repeat(200)),
            ("x-session-id", "native"),
            ("x-deepseek-harness-compact", "1"),
            ("x-magpie-claude-cache-ttl", "5m"),
            ("x-magpie-searching", "1"),
            ("x-moepie-trail", "one,two"),
        ],
    );
    assert_eq!(status(&g, &mut r).await, 200);
    assert_eq!(r.uri(), "/v1/models?a=b");
    let c = caller(&r);
    assert_eq!(c.agent, "alma");
    assert!(c.searching);
    assert_eq!(c.trail, ["one", "two"]);
    let h = c.remote_headers("here");
    assert_eq!(h["x-magpie-session"].len(), 128);
    for (name, v) in [
        ("x-magpie-agent", "alma"),
        ("x-magpie-via", "relay"),
        ("x-session-id", "native"),
        ("x-deepseek-harness-compact", "1"),
        ("x-magpie-claude-cache-ttl", "5m"),
        ("x-magpie-response-model", "vendor"),
    ] {
        assert_eq!(h[name], v);
    }
    for name in [
        "x-magpie-agent",
        "x-magpie-via",
        "x-magpie-claude-cache-ttl",
        "x-moepie-trail",
        "x-magpie-searching",
    ] {
        assert!(!r.headers().contains_key(name));
    }
    let mut r = request(
        LAN,
        "/",
        &[
            ("x-api-key", GOOD),
            ("user-agent", "magpie/1"),
            ("x-magpie-agent", "cli"),
            ("x-magpie-via", "two words"),
            ("x-deepseek-harness-compact", "off"),
        ],
    );
    assert_eq!(status(&g, &mut r).await, 200);
    assert_eq!(caller(&r).via.as_deref(), Some(LAN));
    assert!(
        !caller(&r)
            .remote_headers("x")
            .contains_key("x-deepseek-harness-compact")
    );
    for bad in ["a,,b", "a:b", &"a".repeat(65), &["t"; 33].join(",")] {
        assert_eq!(code(&g, HERE, &[("x-moepie-trail", bad)]).await, 403);
    }
}
#[tokio::test]
async fn loopback_router() {
    let (_h, g) = setup();
    let routes = Router::new().route(
        "/v1/models",
        get(|Extension(c): Extension<Caller>| async move {
            format!("{}:{}:{}", c.peer, c.local, c.agent)
        }),
    );
    let sock = tokio::net::TcpListener::bind((HERE, 0)).await.unwrap();
    let addr = sock.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(
            sock,
            g.wrap(routes)
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(4))
        .build()
        .unwrap();
    let url = format!("http://{addr}/v1/models");
    let r = client
        .get(format!("http://{addr}/agent/cli/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.text().await.unwrap(), "127.0.0.1:true:codex");
    for path in ["/missing", "/v1/models"] {
        let r = client
            .post(format!("http://{addr}{path}"))
            .header("forwarded", HERE)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401);
    }
    for remote in [false, true] {
        let mut req = client
            .request(Method::OPTIONS, &url)
            .header("origin", APP)
            .header("access-control-request-method", "GET");
        if remote {
            req = req.header("x-forwarded-for", LAN);
        }
        let r = req.send().await.unwrap();
        assert_eq!(
            r.status(),
            if remote {
                StatusCode::UNAUTHORIZED
            } else {
                StatusCode::NO_CONTENT
            }
        );
        assert_eq!(
            r.headers().contains_key("access-control-allow-origin"),
            !remote
        );
    }
    let r = client
        .get(&url)
        .header("host", "rebound.example")
        .header("user-agent", "Mozilla/5")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let r = client.get(&url).header("origin", APP).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(r.headers()["access-control-allow-origin"], APP);
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
}
