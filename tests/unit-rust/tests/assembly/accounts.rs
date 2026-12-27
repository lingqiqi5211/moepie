use super::*;
use axum::{Json, Router, routing::post};
use moepie_core::{
    accounts::{Discovery, Store},
    providers::{ProviderFile, ProviderSettings, ProviderStore},
};
use serde_json::{Value, json};
use std::{fs, future::IntoFuture};

const DATA: &str = r#"[{"agent":"pool","user":"Test","id":"one","on":true}]"#;

async fn key_request(s: &TestServer) {
    let response = s
        .request(Method::POST, CHAT)
        .json(&json!({"model":"keys/m","messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let result: Value = response.json().await.unwrap();
    assert_eq!(
        result["choices"][0]["message"]["content"],
        "reached upstream"
    );
}

pub(super) async fn wait_for_discovery(s: &TestServer, expected: Discovery) {
    timeout(Duration::from_secs(15), async {
        loop {
            let frame = s.runtime.pin();
            let snapshot = frame
                .accounts
                .as_ref()
                .unwrap()
                .snapshot(
                    &frame.generation.providers,
                    moepie_core::clock::Timestamp::UNIX_EPOCH,
                )
                .unwrap();
            if snapshot.discovery == expected {
                assert_eq!(snapshot.accounts["pool"][0].login.key.id, "one");
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the file watcher did not publish the account change");
}

async fn exercise(h: &TestSandbox) {
    let listener = socket().await;
    let addr = address(&listener);
    let routes = Router::new().route(CHAT, post(|headers: axum::http::HeaderMap| async move {
        assert_eq!(headers["authorization"], "Bearer fixture-key");
        Json(json!({
            "model":"m",
            "choices":[{"index":0, "message":{"role":"assistant", "content":"reached upstream"}, "finish_reason":"stop"}]
        }))
    }));
    let peer = tokio::spawn(axum::serve(listener, routes).into_future());
    let file = ProviderFile::open(&h.path("v2/providers.json")).unwrap();
    let mut pool = ProviderSettings::new("pool");
    pool.account_only = true;
    pool.models.push("m".into());
    file.insert(pool).unwrap();
    let mut keys = ProviderSettings::new("keys");
    keys.endpoints.chat = Some(format!("http://{addr}/v1"));
    keys.add_keys(&["fixture-key"], None).unwrap();
    keys.models.push("m".into());
    file.insert(keys).unwrap();
    let s = TestServer::start(h, environment()).await;
    key_request(&s).await;
    let refusal = s
        .request(Method::POST, CHAT)
        .json(&json!({"model":"pool/m","messages":[{"role":"user","content":"hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(refusal.status(), 503);
    assert!(
        refusal
            .text()
            .await
            .unwrap()
            .contains("subscription account data unavailable")
    );
    let path = h.path("logins.json");
    fs::remove_file(&path).unwrap();
    fs::write(&path, DATA).unwrap();
    wait_for_discovery(&s, Discovery::Enabled).await;
    key_request(&s).await;
    fs::write(&path, "damaged").unwrap();
    wait_for_discovery(&s, Discovery::Stale).await;
    key_request(&s).await;
    assert_eq!(fs::read_to_string(path).unwrap(), "damaged");
    s.end().await;
    peer.abort();
}

#[tokio::test]
async fn key_provider_survives_damaged_login_file_and_recovery() {
    let h = home(Default::default());
    fs::write(h.path("logins.json"), "damaged").unwrap();
    exercise(&h).await;
}

#[cfg(unix)]
#[tokio::test]
async fn key_provider_survives_unreadable_login_file() {
    use std::os::unix::fs::PermissionsExt;
    let h = home(Default::default());
    let path = h.path("logins.json");
    fs::write(&path, DATA).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(&path).is_ok() {
        eprintln!("SKIP: privileged process can read mode 000");
        return;
    }
    assert_eq!(
        fs::read(&path).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    exercise(&h).await;
}
