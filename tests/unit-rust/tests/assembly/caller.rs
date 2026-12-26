use super::*;
use axum::{Json, Router, routing::post};
use moepie_core::{
    providers::{ProviderFile, ProviderSettings, ProviderStore},
    routes::groups::GroupFile,
};
use serde_json::{Value, json};
use std::future::IntoFuture;

#[tokio::test]
async fn caller_drives_routing_pauses_and_member_names() {
    let h = home(GatewaySettings {
        member_model: true,
        ..Default::default()
    });
    let listener = socket().await;
    let addr = address(&listener);
    let mut routes = Router::new();
    let file = ProviderFile::open(&h.home().join("v2/providers.json")).unwrap();
    for id in ["one", "two"] {
        let mut provider = ProviderSettings::new(id);
        provider.endpoints.chat = Some(format!("http://{addr}/{id}/v1"));
        provider.add_keys(&["fixture"], None).unwrap();
        provider.models.push("m".into());
        file.insert(provider).unwrap();
        routes = routes.route(&format!("/{id}{CHAT}"),post(move || async move {
            Json(json!({"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":id},"finish_reason":"stop"}]}))
        }));
    }
    let peer = tokio::spawn(axum::serve(listener, routes).into_future());
    let groups = GroupFile::open(&h.home().join("v2/groups.json")).unwrap();
    let config = json!({"groups":[{"id":"team","routing":"order","members":["one/m","two/m"],"rules":[
        {"agents":["codex"],"use":"two/m"},{"agents":["cli"],"use":"one/m","pause":true}
    ]}]});
    groups
        .replace(
            &groups.snapshot().revision(),
            serde_json::from_value(config).unwrap(),
        )
        .unwrap();
    let mut env = environment();
    env.agents.ids = ["codex", "claude", "cli"]
        .map(|name| (name.into(), name.into()))
        .into();
    let srv = TestServer::start(&h, env).await;
    for (caller, via, model) in [
        ("codex", "two", "team"),
        ("cli", "two", "two/m"),
        ("claude", "one", "team"),
        ("other", "one", "one/m"),
    ] {
        let reply: Value = srv
            .request(Method::POST, CHAT)
            .header("user-agent", caller)
            .json(&json!({"model":"team","messages":[{"role":"user","content":"hi"}]}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(reply["model"], model, "{caller} {reply}");
        assert_eq!(
            reply["choices"][0]["message"]["content"], via,
            "{caller} {reply}"
        );
    }
    srv.end().await;
    peer.abort();
}
