use super::*;
use std::time::Duration;

#[tokio::test]
async fn codex_probe_discovers_the_model_and_requests_a_stream() {
    use axum::{
        Json, Router,
        routing::{get, post},
    };
    use serde_json::{Value, json};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    let app = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(json!({"data":[{"id":"alpha"}]})) }),
        )
        .route(
            "/v1/chat/completions",
            post(|Json(body): Json<Value>| async move {
                if body["model"] == "alpha" && body["stream"] == true {
                    // The last SSE record can end at EOF without a blank line.
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}"
                } else {
                    "data: {\"error\":\"unexpected model or stream mode\"}"
                }
            }),
        );
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        let mut p = ProviderSettings::new("relay");
        p.endpoints.chat = Some(format!("http://{addr}/v1"));
        p.add_key("synthetic-codex", None).unwrap();
        providers(&s).insert(p).unwrap();
        let report = invoke(&s, "provider test relay --as=codex");
        assert!(report.contains("alpha") && report.contains("✓"));
    })
    .await
    .unwrap();
    task.abort();
    let _ = task.await;
}

#[tokio::test]
async fn saved_lan_http_probe_reaches_the_configured_loopback_proxy() {
    let proxy =
        server::Server::new([server::ok(r#"{"choices":[{"message":{"content":"ok"}}]}"#)]).await;
    let base = proxy.base.clone();
    assert!(!base.ends_with(":3425") && !base.ends_with(":3430"));
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        let mut p = ProviderSettings::new("office");
        // The loopback proxy answers the absolute-form request itself. No DNS
        // lookup or connection to the name in the request target is needed.
        p.endpoints.chat = Some("http://office.invalid/v1".into());
        p.proxy = Some(base);
        p.add_key("synthetic-lan", None).unwrap();
        providers(&s).insert(p).unwrap();
        assert!(invoke(&s, "provider test office alpha").contains("✓ Chat"));
    })
    .await
    .unwrap();
    let request = proxy.finish().await.remove(0);
    assert!(request.starts_with("post http://office.invalid/v1/chat/completions "));
    assert!(request.contains("authorization: bearer synthetic-lan"));
}

#[test]
fn probe_deadline_depends_on_the_requested_model_list() {
    use moepie_core::providers::probe::Probe;
    assert_eq!(Probe::timeout(&[]), Duration::from_secs(30));
    assert_eq!(Probe::timeout(&["alpha".into()]), Duration::from_secs(90));
}

#[test]
fn decision_only_providers_cannot_simulate_chat_clients() {
    let s = fixture();
    let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = socket.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    socket.set_nonblocking(true).unwrap();
    let mut p = ProviderSettings::new("judge");
    p.decide = Some(format!("http://{addr}/v1"));
    p.add_key("synthetic-decision", None).unwrap();
    providers(&s).insert(p).unwrap();
    let error = run(s.home(), &["provider", "test", "judge", "--as=codex"]).unwrap_err();
    assert!(error.to_string().contains("Invalid management arguments"));
    assert_eq!(
        socket.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
}

#[test]
fn declined_import_keeps_the_snapshot_and_never_contacts_the_upstream() {
    use moepie_cli::management::Commands;
    let s = fixture();
    seed(&s);
    let bytes = fs::read(s.path("v2/providers.json")).unwrap();
    let socket = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = socket.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    socket.set_nonblocking(true).unwrap();
    for reply in ["", "n", "NO", "not sure"] {
        let import = Commands::Import {
            link: format!(
                "magpie://import?name=Relay&chat=http://{addr}/v1&key=synthetic-replacement"
            ),
            yes: false,
        };
        let error = import
            .execute_with_prompt(s.home(), now(), || Ok(reply.into()))
            .unwrap_err();
        assert_eq!(error.to_string(), "nothing added");
        assert_eq!(fs::read(s.path("v2/providers.json")).unwrap(), bytes);
        assert_eq!(
            socket.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}

#[tokio::test]
async fn accepting_the_preview_saves_before_fetching() {
    use moepie_cli::management::Commands;
    let upstream = server::Server::new([server::ok(r#"{"data":[{"id":"alpha"}]}"#)]).await;
    let base = upstream.base.clone();
    assert!(!base.ends_with(":3425") && !base.ends_with(":3430"));
    tokio::task::spawn_blocking(move || {
        let s = fixture();
        let import = Commands::Import {
            link: format!("moepie://import?name=Relay&chat={base}/v1&key=synthetic-approve"),
            yes: false,
        };
        let text = import
            .execute_with_prompt(s.home(), now(), || {
                assert!(providers(&s).snapshot().providers.is_empty());
                Ok(" Y\n".into())
            })
            .unwrap();
        assert!(text.contains("1 models from 127.0.0.1"));
        assert_eq!(providers(&s).snapshot().providers.len(), 1);
    })
    .await
    .unwrap();
    let requests = upstream.finish().await;
    assert_eq!(requests.len(), 1);
    assert!(requests[0].starts_with("get /v1/models"));
}

// A separate process lets the CLI read its actual stdin without changing
// the test runner's own input, working directory or environment.
#[test]
fn read_keys() {
    if moepie_unit_tests::role().as_deref() != Some("management-input") {
        return;
    }
    let root = std::env::current_dir().unwrap();
    assert!(root.join("input").is_file() && root.join("v2").is_dir());
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    assert!(!matches!(addr.port(), 3425 | 3430));
    listener.set_nonblocking(true).unwrap();
    let link = format!("magpie://import?name=Relay&chat=http://{addr}/v1&key=synthetic-private");
    let err = run(&root, &["import", &link]).unwrap_err();
    assert!(err.to_string().contains("not a terminal"));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    if std::env::var_os("CHECK_GATEWAY_STDIN").is_some() {
        let result = run(&root, &["gateway-key", "add", "stdin", "--key", "-"]);
        if std::env::var_os("EXPECT_SUCCESS").is_some() {
            assert_eq!(result.unwrap().trim(), "synthetic-stdin");
        } else {
            assert!(result.is_err());
        }
        return;
    }
    let add = || run(&root, &["provider", "key", "relay", "-"]);
    assert!(add().is_err());
    assert!(add().is_err());
    let inserted = add().unwrap();
    assert!(!inserted.contains("synthetic-stdin"));
    let output = run(&root, &["provider", "key", "relay", "-"]).unwrap();
    assert!(output.contains("••••") && !output.contains("synthetic"));
    assert!(add().is_err());
}

#[tokio::test]
async fn gateway_stdin_requires_one_complete_bounded_key() {
    for (bytes, ok) in [
        ("synthetic-first\nsynthetic-extra\n".to_owned(), false),
        (
            format!(
                "synthetic-stdin{}",
                " ".repeat(4097 - "synthetic-stdin".len())
            ),
            false,
        ),
        (
            format!(
                "synthetic-stdin{}",
                " ".repeat(4096 - "synthetic-stdin".len())
            ),
            true,
        ),
        ("\n synthetic-stdin\r\n".into(), true),
        ("  \n".into(), false),
    ] {
        let s = fixture();
        let input = s.path("input");
        fs::write(&input, bytes).unwrap();
        let mut cmd = s.command(std::env::current_exe().unwrap());
        if ok {
            cmd = cmd.env("EXPECT_SUCCESS", "1");
        }
        let out = cmd
            .args(["streams::read_keys", "--exact"])
            .env("MOEPIE_TEST_ROLE", "management-input")
            .env("CHECK_GATEWAY_STDIN", "1")
            .stdin(fs::File::open(input).unwrap())
            .output(Duration::from_secs(20))
            .await
            .unwrap();
        assert!(out.status.success());
        assert_eq!(keys(&s).list().unwrap().keys.len(), usize::from(ok));
        assert_eq!(keys(&s).check("synthetic-stdin", now()).is_ok(), ok);
    }
}
#[tokio::test]
async fn stdin_is_bounded_and_consumes_just_one_line_per_secret() {
    let s = fixture();
    seed(&s);
    let input = s.path("input");
    fs::write(
        &input,
        format!(
            "{}\n\nsynthetic-stdin\r\nsynthetic-provider-stdin\n",
            "a".repeat(65536)
        ),
    )
    .unwrap();
    let out = s
        .command(std::env::current_exe().unwrap())
        .args(["streams::read_keys", "--exact"])
        .env("MOEPIE_TEST_ROLE", "management-input")
        .stdin(fs::File::open(input).unwrap())
        .output(Duration::from_secs(20))
        .await
        .unwrap();
    assert!(out.status.success());
    assert!(keys(&s).list().unwrap().keys.is_empty());
    assert_eq!(
        providers(&s).snapshot().get("relay").unwrap().keys[0].secret(),
        "synthetic-provider-stdin"
    );
}
