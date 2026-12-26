use super::*;
use axum::{Json, Router, routing::post};
use moepie_core::{
    providers::{ProviderFile, ProviderSettings, ProviderStore},
    routes::groups::GroupFile,
};
use serde_json::{Value, json};
use std::future::IntoFuture;

#[tokio::test]
async fn first_hop_uses_the_host_label_only_for_remote_gateways() {
    let listener = socket().await;
    let addr = address(&listener);
    let routes = Router::new().fallback(|uri: axum::http::Uri, h: axum::http::HeaderMap| async move {
        let via = h.get("x-magpie-via").map_or("absent", |s| s.to_str().unwrap());
        if uri.path().ends_with("/responses") {
            return Json(json!({"id":"resp_via","model":"m","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":via}]}]}));
        }
        Json(json!({"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":via},"finish_reason":"stop"}]}))
    });
    let peer = tokio::spawn(axum::serve(listener, routes).into_future());
    for (hostname, first) in [
        ("Desk-7.local", "Desk-7"),
        ("", "absent"),
        ("bad label.local", "absent"),
    ] {
        let h = home(GatewaySettings::default());
        let file = ProviderFile::open(&h.home().join("v2/providers.json")).unwrap();
        for id in ["remote", "vendor"] {
            let mut p = ProviderSettings::new(id);
            if id == "remote" {
                p.preset = Some("remote-magpie".into());
            }
            p.endpoints.chat = Some(format!("http://{addr}/v1"));
            p.add_keys(&["fixture"], None).unwrap();
            p.models.push("m".into());
            file.insert(p).unwrap();
        }
        let mut env = environment();
        env.hostname = hostname.into();
        let srv = TestServer::start(&h, env).await;
        for (model, relayed, expected) in [
            ("vendor/m", false, "absent"),
            ("vendor/m", true, "absent"),
            ("remote/m", true, "original"),
            ("remote/m", false, first),
        ] {
            let mut req = srv.request(Method::POST, CHAT);
            if relayed {
                req = req
                    .header("user-agent", "magpie/0.1.17")
                    .header("x-magpie-agent", "codex")
                    .header("x-magpie-via", "original");
            }
            let reply: Value = req
                .json(&json!({"model":model,"messages":[{"role":"user","content":"hi"}]}))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(
                reply["choices"][0]["message"]["content"], expected,
                "{hostname} {model} {relayed} {reply}"
            );
        }
        if first != "absent" {
            for (path, payload) in [
                ("/api/generate", json!({"prompt":"hi"})),
                ("/backend-api/codex/responses", json!({"input":"hi"})),
            ] {
                let mut body = payload;
                body["model"] = "remote/m".into();
                body["stream"] = false.into();
                let reply = srv
                    .request(Method::POST, path)
                    .json(&body)
                    .send()
                    .await
                    .unwrap();
                let text = reply.text().await.unwrap();
                assert!(text.contains(first), "{path} {text}");
            }
        }
        srv.end().await;
    }
    peer.abort();
}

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
