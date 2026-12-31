#[path = "own/accounts.rs"]
mod accounts_api;
#[path = "own/conversation.rs"]
mod conversation;
#[path = "own/oidc_wire.rs"]
mod oidc_wire;
#[path = "own/quotas.rs"]
mod quotas_api;
#[path = "own/read_only.rs"]
mod read_only;
#[path = "own/review.rs"]
mod review;
#[path = "own/workers.rs"]
mod review_workers;
use super::*;
use moepie_core::{
    access::Edit,
    clock::Clock,
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use serde_json::{Value, json};

fn providers(h: &TestSandbox, addr: SocketAddr) {
    let file = ProviderFile::open(&h.home().join("v2/providers.json")).unwrap();
    for id in ["visible", "secretprovider"] {
        let mut p = ProviderSettings::new(id);
        p.endpoints.chat = Some(format!("http://{addr}/{id}/v1"));
        p.add_keys(&["test-provider-only"], None).unwrap();
        p.models.push("m".into());
        file.insert(p).unwrap();
    }
}
fn restricted(s: &TestServer) -> String {
    let keys = s.control.keys();
    let k = keys.add("held", NewKey::Custom(KEY)).unwrap();
    keys.edit(
        &k.key.id,
        &keys.list().unwrap().revision,
        Edit::Models(vec!["visible/*".into()]),
        SystemClock.now(),
    )
    .unwrap();
    k.key.id
}
async fn reply(req: RequestBuilder, status: u16) -> Value {
    let r = req.send().await.unwrap();
    assert_eq!(r.status(), status, "{}", r.url());
    r.json().await.unwrap()
}
const ROOT: &str = "/v1/magpie/";
#[tokio::test]
async fn fix3_catalog_count_respects_only_key_scope() {
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let file = GatewayFile::open(h.home()).unwrap();
    let old = file.snapshot();
    let mut settings = old.settings.clone();
    settings.preferences.hidden_models.insert(
        "cli".into(),
        vec![
            "visible/m".into(),
            "secretprovider/m".into(),
            "auto/m".into(),
        ],
    );
    file.replace(&old.revision(), settings).unwrap();
    let s = TestServer::start(&h, environment()).await;
    restricted(&s);
    for held in [false, true] {
        let get = |path| {
            let req = if held {
                s.remote(path).bearer_auth(KEY)
            } else {
                s.request(Method::GET, path)
            };
            req.header("user-agent", "cli/1")
        };
        assert_eq!(reply(get("/v1/models"), 200).await["data"], json!([]));
        assert_eq!(
            reply(get("/"), 200).await["models"],
            if held { 1 } else { 3 }
        );
    }
    s.end().await;
}

#[tokio::test]
async fn permissions_on_all_management_paths() {
    use reqwest::Method as M;
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let s = TestServer::start(&h, environment()).await;
    restricted(&s);
    let mut failures = vec![];
    for (method, path, local, held) in [
        (M::GET, "/", 200, 200),
        (M::GET, "/v1", 200, 200),
        (M::GET, "/v1/", 200, 200),
        (M::GET, "/api/hello", 200, 200),
        (M::GET, "/models", 200, 200),
        (M::GET, "/v1/models", 200, 200),
        (M::GET, "/v1beta/models", 200, 200),
        (M::GET, "/v1/models/visible/m", 200, 200),
        (M::GET, "/v1/models/secretprovider/m", 200, 404),
        (M::GET, "usage", 200, 403),
        (M::GET, "usage/requests", 200, 200),
        (M::POST, "usage/requests", 400, 403),
        (M::GET, "quotas", 200, 403),
        (M::GET, "quotas/cards", 200, 403),
        (M::GET, "quotas/history", 200, 403),
        (M::POST, "quotas/refresh", 200, 403),
        (M::GET, "limit", 200, 200),
        (M::GET, "/me", 200, 200),
        (M::GET, "me", 401, 200),
        (M::GET, "keys", 200, 403),
        (M::POST, "keys", 400, 403),
        (M::DELETE, "keys/no-such", 404, 403),
        (M::POST, "keys/oidc", 401, 401),
        (M::GET, "/api/version", 200, 200),
        (M::GET, "/api/tags", 200, 200),
        (M::POST, "/api/show", 200, 200),
        (M::POST, "/api/chat", 200, 200),
        (M::POST, "/api/generate", 200, 200),
        (M::GET, "route?session=x", 200, 200),
        (M::GET, "concurrency", 200, 403),
        (M::GET, "trace", 200, 403),
        (M::GET, "mcp", 404, 404),
        (M::POST, "trace", 404, 404),
    ] {
        let url = if path.starts_with('/') {
            path.into()
        } else {
            format!("{ROOT}{path}")
        };
        let public = path == "/me";
        for (i, code) in [local, held, if public { 200 } else { 401 }, 403]
            .into_iter()
            .enumerate()
        {
            let mut req = s.request(method.clone(), &url);
            if method == M::POST {
                req = req.json(&json!({"model":"visible/m"}));
            }
            req = match i {
                1 => req.header(PAGE, "1").bearer_auth(KEY),
                2 => req.header(PAGE, "1"),
                3 if path == "keys/oidc" => req
                    .bearer_auth("fixture.oidc.token")
                    .header("origin", "https://foreign.invalid"),
                3 => req.header("origin", "https://foreign.invalid"),
                _ => req,
            };
            let r = req.send().await.unwrap();
            if r.status() != code {
                failures.push(format!(
                    "{method} {path} {i}: {} expected {code}",
                    r.status()
                ));
            }
            let body = r.text().await.unwrap();
            if i == 1 {
                for private in [
                    KEY,
                    "secretprovider",
                    "test-provider-only",
                    "\"pid\"",
                    "\"serves\"",
                ] {
                    assert!(!body.contains(private), "{path} leaked {private}");
                }
            }
        }
    }
    // Without a bearer the guard rejects an exchange before CORS.
    expect(
        s.request(Method::POST, "/v1/magpie/keys/oidc")
            .header("origin", "https://foreign.invalid"),
        401,
    )
    .await;
    s.end().await;
    assert!(failures.is_empty(), "{failures:?}");
}
#[tokio::test]
async fn scoped_discovery_and_immediate_revocation() {
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let s = TestServer::start(&h, environment()).await;
    let key = restricted(&s);
    let get = |p| s.remote(p).bearer_auth(KEY);
    assert_eq!(reply(get("/"), 200).await["models"], 1);
    for path in [
        "/models",
        "/v1/models",
        "/v1beta/models",
        "/api/tags",
        "/v1/magpie/me",
    ] {
        let raw = reply(get(path), 200).await.to_string();
        assert!(
            raw.contains("visible/m") && !raw.contains("secretprovider") && !raw.contains("auto/m"),
            "{path} {raw}"
        );
    }
    let trace = "/v1/magpie/trace";
    expect(s.request(Method::GET, trace).bearer_auth(KEY), 403).await;
    let keys = s.control.keys();
    keys.add("full", NewKey::Custom("fixture-full-local"))
        .unwrap();
    expect(s.remote(trace).bearer_auth("fixture-full-local"), 403).await;
    expect(
        s.remote("/v1/magpie/concurrency")
            .bearer_auth("fixture-full-local"),
        200,
    )
    .await;
    keys.edit(
        &key,
        &keys.list().unwrap().revision,
        Edit::Enabled(false),
        SystemClock.now(),
    )
    .unwrap();
    expect(get("/models"), 401).await;
    s.end().await;
}
#[tokio::test]
async fn storage_uses_listener_identity() {
    use moepie_gateway::trace::{ResultInfo, Start};
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let s = TestServer::start(&h, environment()).await;
    let key = restricted(&s);
    let post = |p| s.request(Method::POST, p);
    let issued = reply(
        post("/v1/magpie/keys")
            .json(&json!({"name":"short","ttl":120,"tokens":75,"models":["visible/m"]})),
        201,
    )
    .await;
    let token = issued["key"].as_str().unwrap();
    let list = reply(s.request(Method::GET, "/v1/magpie/keys"), 200).await;
    assert_eq!(list["keys"][0]["id"], issued["id"]);
    assert!(!list.to_string().contains(token));
    let limit = reply(s.remote("/v1/magpie/limit").bearer_auth(token), 200).await;
    assert_eq!(limit["limit"]["tokensLeft"], 75, "{limit}");
    let imported = json!({"t":SystemClock.now().to_string(),"rid":"test-entry","agent":"client","provider":"secretprovider","model":"hidden","in":7,"out":5,"status":200});
    let path = "/v1/magpie/usage/requests";
    for count in [1, 0] {
        let v = reply(post(path).json(&imported), 200).await;
        assert_eq!(v["accepted"], count, "{v}");
    }
    assert_eq!(reply(s.request(Method::GET, path), 200).await["total"], 1);
    for path in [
        path,
        "/v1/magpie/me",
        "/v1/magpie/usage/requests?group=session&provider=secretprovider",
    ] {
        let v = reply(s.remote(path).bearer_auth(KEY), 200).await;
        assert!(!v.to_string().contains("secretprovider"));
        if path.ends_with("/me") {
            assert_eq!(v["usage"]["30d"]["calls"], 0);
            assert_eq!(v["topModels"], json!([]));
        } else {
            assert_eq!(v["total"], 0);
        }
    }
    for (owner, model) in [
        (key.as_str(), "visible/m"),
        ("other", "secretprovider/hidden"),
    ] {
        let req = s.trace.begin(Start {
            key_id: owner,
            session: "same",
            model,
            ..Default::default()
        });
        req.finish(ResultInfo {
            status: 200,
            ..Default::default()
        });
    }
    let route = reply(
        s.remote("/v1/magpie/route?session=same").bearer_auth(KEY),
        200,
    )
    .await;
    assert_eq!(route["route"]["asked"], "visible/m", "{route}");
    assert!(!route.to_string().contains("secretprovider"));
    let path = format!("/v1/magpie/keys/{}", issued["id"].as_str().unwrap());
    assert_eq!(
        reply(s.request(Method::DELETE, &path), 200).await["revoked"],
        issued["id"]
    );
    expect(s.remote("/v1/models").bearer_auth(token), 401).await;
    s.end().await;
}
#[tokio::test]
async fn socket_checks_each_turn() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let s = TestServer::start(&h, environment()).await;
    let (mut ws, _) = connect_async(format!("ws://{}/v1/responses", s.at()))
        .await
        .unwrap();
    let send = |generate| {
        Message::Text(
            json!({"type":"response.create","model":"visible/m","generate":generate,"input":"hi"})
                .to_string()
                .into(),
        )
    };
    ws.send(send(false)).await.unwrap();
    for kind in ["response.created", "response.completed"] {
        let frame = timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&frame.into_data()).unwrap()["type"],
            kind
        );
    }
    disable(&s, &h);
    for generate in [true, false] {
        ws.send(send(generate)).await.unwrap();
        let msg = timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let v: Value = serde_json::from_slice(&msg.into_data()).unwrap();
        assert_eq!(v["status"], 403, "{v}");
        assert!(v["error"]["message"].as_str().unwrap().contains("disabled"));
    }
    ws.close(None).await.unwrap();
    s.end().await;
}
fn disable(s: &TestServer, h: &TestSandbox) {
    let file = GatewayFile::open(h.home()).unwrap();
    let old = file.snapshot();
    let mut cfg = old.settings.clone();
    cfg.preferences.disabled_models.push("visible/m".into());
    file.replace(&old.revision(), cfg).unwrap();
    s.runtime.reload().unwrap();
}
#[tokio::test]
async fn disabled_before_every_protocol_and_count() {
    let h = shared();
    let peer = socket().await;
    providers(&h, address(&peer));
    let s = TestServer::start(&h, environment()).await;
    assert_eq!(reply(s.request(Method::GET, "/"), 200).await["models"], 3);
    disable(&s, &h);
    expect(s.request(Method::GET, "/v1/models/visible/m"), 404).await;
    for path in [
        CHAT,
        "/responses",
        "/messages",
        "/v1/messages/count_tokens",
        "/v1beta/models/visible/m:countTokens",
        "/v1beta/models/visible/m:generateContent",
        "/v1beta/interactions",
    ] {
        let body = if path.starts_with("/v1beta/models/") {
            json!({"contents":[{"parts":[{"text":"hi"}]}]})
        } else {
            json!({"model":"visible/m","messages":[{"role":"user","content":"hi"}],"input":"hi"})
        };
        let v = reply(s.request(Method::POST, path).json(&body), 403).await;
        assert_eq!(
            v["error"]["message"], "model disabled in gateway settings",
            "{path} {v}"
        );
        if path.starts_with("/v1beta/") {
            assert_eq!(v["error"]["status"], "PERMISSION_DENIED");
        }
        if path.contains("messages") {
            assert_eq!(v["type"], "error");
        }
    }
    s.end().await;
}
