use super::*;
use serde_json::Value;

#[tokio::test]
async fn prefixed_malformed_origins_keep_the_protocol() {
    let h = shared();
    let mut env = environment();
    env.agents.ids.push(("demo".into(), "cli".into()));
    let srv = TestServer::start(&h, env).await;
    for (path, field, value) in [
        ("v1/messages", "type", "error"),
        (
            "v1beta/models/m:generateContent",
            "error",
            "PERMISSION_DENIED",
        ),
    ] {
        let r = srv
            .request(Method::POST, &format!("/agent/demo/{path}"))
            .header("origin", "null")
            .header("origin", "null")
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403);
        let v: Value = r.json().await.unwrap();
        let got = if field == "error" {
            &v[field]["status"]
        } else {
            &v[field]
        };
        assert_eq!(got, value, "{v}");
    }
    srv.end().await;
}

#[tokio::test]
async fn client_compaction_uses_the_size_error_type() {
    let h = shared();
    let srv = TestServer::start(&h, environment()).await;
    let mut tcp = listener_support::Client::to(srv.at()).await;
    tcp.send("POST /v1/messages HTTP/1.1\r\nHost: localhost\r\nContent-Length: 536870913\r\n\r\n")
        .await;
    let r = tcp.reply().await;
    assert_eq!(r.status, 413);
    let v: Value = serde_json::from_str(&r.body).unwrap();
    assert_eq!(v["error"]["type"], "request_too_large");
    srv.end().await;
}

#[tokio::test]
async fn unreadable_keys_use_api_error() {
    let h = shared();
    let srv = TestServer::start(&h, environment()).await;
    std::fs::write(h.home().join("v2").join(access::FILE_NAME), b"broken").unwrap();
    let r = srv
        .request(Method::GET, "/")
        .bearer_auth(KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 503);
    assert_eq!(
        r.json::<Value>().await.unwrap()["error"]["type"],
        "api_error"
    );
    srv.end().await;
}

#[tokio::test]
async fn local_machine_aliases_do_not_trust_other_names() {
    for name in ["Box", "Box.local"] {
        let h = shared();
        let mut env = environment();
        env.hostname = name.into();
        let srv = TestServer::start(&h, env).await;
        for (host, status) in [
            ("box.local:4567", 200),
            ("BOX", 200),
            ("box.local.local", 403),
            ("other.local", 403),
        ] {
            expect(
                srv.request(Method::GET, "/")
                    .header("sec-fetch-site", "same-origin")
                    .header("host", host),
                status,
            )
            .await;
        }
        srv.end().await;
    }
}

#[tokio::test]
async fn persistent_media_compatibility_is_limited_to_guarded_requests() {
    let h = shared();
    let srv = TestServer::start(&h, environment()).await;
    let sock = socket().await;
    let at = address(&sock);
    let app = moepie_gateway::router(Default::default()).unwrap();
    let task = tokio::spawn(async move {
        axum::serve(
            sock,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    for (header, value) in [
        ("content-type", "text/json; charset=utf-8"),
        ("content-type", ""),
        ("content-encoding", ""),
    ] {
        let explicit = srv.http.post(format!("http://{at}{CHAT}"));
        expect(explicit.header(header, value).body("{"), 415).await;
        expect(
            srv.request(Method::POST, CHAT)
                .header(header, value)
                .body("{"),
            400,
        )
        .await;
    }
    expect(
        srv.request(Method::POST, CHAT)
            .header("content-type", "text/json")
            .header("origin", "https://other.invalid")
            .body("{"),
        403,
    )
    .await;
    task.abort();
    srv.end().await;
}
