#[path = "catalog/server.rs"]
mod server;
use jiff::Timestamp;
use moepie_core::{
    catalog::{
        FetchError, Fetcher, Kind, LiveCache, Metadata, Preferences, RefreshInput, Schedule,
        Snapshot,
    },
    providers::{
        Conversation, Protocol, ProviderFile, ProviderSet, ProviderSettings, ProviderStore,
    },
};
use reqwest::{Method, Request};
use serde_json::{json, value::to_raw_value};
use server::{Local, Server, ok, reply};
use std::collections::HashMap;
const NOW: Timestamp = Timestamp::UNIX_EPOCH;
fn remote(root: &str) -> ProviderSettings {
    let mut p = ProviderSettings::from_preset("remote-magpie", None).unwrap();
    p.id = "peer".into();
    p.endpoints.chat = Some(root.into());
    p.add_key("sample-peer", None).unwrap();
    parse(p)
}
fn parse(p: ProviderSettings) -> ProviderSettings {
    let bytes = serde_json::to_vec(&ProviderSet {
        version: 1,
        providers: vec![p],
    })
    .unwrap();
    ProviderSet::parse(&bytes).unwrap().providers.remove(0)
}
#[test]
fn remote_rebases_from_any_endpoint_without_changing_custom_providers() {
    for suffix in [
        "",
        "/v1",
        "/v1/messages",
        "/v1/messages/count_tokens",
        "/v1/chat/completions",
        "/v1/responses",
        "/v1/systemone",
        "/v1/embeddings",
        "/v1/rerank",
        "/v1/audio/transcriptions",
        "/v1/audio/translations",
        "/v1/images/generations",
        "/v1/images/edits",
        "/v1/videos",
    ] {
        let addr = format!("peer.invalid:8080/prefix{suffix}/");
        for i in 0..4 {
            let mut p = ProviderSettings::from_preset("remote-magpie", None).unwrap();
            let e = &mut p.endpoints;
            *[
                &mut e.chat,
                &mut e.responses,
                &mut e.anthropic,
                &mut p.decide,
            ][i] = Some(addr.clone());
            let p = parse(p);
            assert_eq!(
                p.endpoints.chat.as_deref(),
                Some("http://peer.invalid:8080/prefix/v1")
            );
            assert_eq!(p.endpoints.chat, p.endpoints.responses);
            assert_eq!(p.decide, p.endpoints.chat);
            assert_eq!(
                p.endpoints.anthropic.as_deref(),
                Some("http://peer.invalid:8080/prefix")
            );
        }
    }
    let mut p = ProviderSettings::new("custom");
    p.endpoints.chat = Some("peer.invalid:8080/v1".into());
    assert_eq!(
        parse(p).endpoints.chat.as_deref(),
        Some("https://peer.invalid:8080/v1")
    );
}
#[tokio::test]
async fn peer_headers_pin_the_key_preserve_proxy_auth_and_use_a_list_session() {
    let s = Server::new([ok(r#"{"data":[{"id":"a"}]}"#), ok("{}")]).await;
    let mut p = remote(&s.base);
    for (k, v) in [
        ("Host", "other.invalid"),
        ("X-Api-KEY", "wrong"),
        ("X-Magpie-Prices", "0"),
        ("X-Proxy", "proxy"),
        ("X-Ids", "${sessionId}:${threadId}:${subagentId}"),
    ] {
        p.headers.insert(k.into(), v.into());
    }
    Fetcher::new(&Local)
        .fetch(&p, &Metadata::default(), None, NOW)
        .await
        .unwrap();
    p.headers
        .insert("Authorization".into(), "Basic proxy".into());
    let req = Request::new(
        Method::POST,
        format!("{}/v1/chat/completions", s.base).parse().unwrap(),
    );
    p.send_remote(
        &Local,
        p.keys.first(),
        req,
        Conversation {
            session: "turn",
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let h = s.finish().await;
    for request in &h {
        assert!(!request.contains("wrong") && !request.contains("other.invalid"));
        assert_eq!(request.matches("x-api-key:").count(), 1);
        assert!(
            request.contains("x-api-key: sample-peer\r\n") && request.contains("x-proxy: proxy")
        );
    }
    assert!(h[0].contains("authorization: bearer sample-peer"));
    assert!(h[1].contains("authorization: basic proxy") && h[1].contains("x-ids: turn:turn:"));
    for flag in ["drawers", "videomakers", "prices", "deciders"] {
        assert!(h[0].contains(&format!("x-magpie-{flag}: 1\r\n")));
    }
    let v = h[0]
        .split_once("x-ids: ")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap();
    let session = v.split(':').next().unwrap();
    assert_eq!(session.len(), 19);
    assert!(session.starts_with("magpie-"));
    assert_eq!(v, format!("{session}:{session}:"));
}
#[tokio::test]
async fn peer_rejects_foreign_lists_and_does_not_follow_redirects() {
    let trap = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let other = format!("http://{}/v1/models", trap.local_addr().unwrap());
    let redirect = format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: {other}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    let s = Server::new([redirect.clone(), redirect]).await;
    let mut p = remote(&s.base);
    let f = Fetcher::new(&Local).with_timeout(std::time::Duration::from_secs(3));
    let db = Metadata::default();
    assert!(matches!(
        f.fetch(&p, &db, None, NOW).await,
        Err(FetchError::Status(307))
    ));
    let req = Request::new(
        Method::POST,
        format!("{}/v1/messages", s.base).parse().unwrap(),
    );
    assert_eq!(
        tokio::time::timeout(
            std::time::Duration::from_secs(4),
            p.send_remote(&Local, p.keys.first(), req, Default::default())
        )
        .await
        .unwrap()
        .unwrap()
        .status(),
        307
    );
    for at in [
        other,
        format!(
            "{}/v1/models",
            s.base.replace("127.0.0.1", "127.0.0.1.invalid")
        ),
        s.base.replace("http:", "https:"),
    ] {
        p.discovery
            .insert("modelsURL".into(), to_raw_value(&at).unwrap());
        assert!(matches!(
            f.fetch(&p, &db, None, NOW).await,
            Err(FetchError::Denied)
        ));
        let req = Request::new(Method::GET, at.parse().unwrap());
        assert!(matches!(
            p.send_remote(&Local, p.keys.first(), req, Default::default())
                .await,
            Err(FetchError::Denied)
        ));
    }
    s.finish().await;
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(20), trap.accept())
            .await
            .is_err()
    );
}
#[tokio::test]
async fn peer_keeps_labels_prices_media_and_only_explicit_decisions() {
    let data = json!({"data":[
        {"id":"relay/jev-router","display_name":"Talk","magpie_label":"Talk · Relay","context_length":8192,"web_search":"native","magpie_price":{"input":1.5,"tiers":[{"above":4000,"output":7}]},"native_endpoints":["/v1/messages"]},
        {"id":"a/embedding","magpie_price":{"input":-1}},{"id":"art","kind":"image","magpie_price":{"output":1000001}},{"id":"imagine","kind":"video","magpie_price":{"input":0}},
        {"id":"judge/image","kind":"decision","modalities":{"input":["image"]},"context_length":65536}
    ]});
    let s = Server::new([ok(&data.to_string())]).await;
    let mut p = remote(&s.base);
    let db = Metadata::default();
    let r = Fetcher::new(&Local)
        .fetch(&p, &db, None, NOW)
        .await
        .unwrap();
    assert_eq!(s.finish().await.len(), 1);
    let mut prefs = Preferences {
        default_model_limit: Some(1),
        plain_names: true,
        ..Default::default()
    };
    prefs
        .model_names
        .insert("peer/judge/image".into(), "Judge".into());
    let live = HashMap::from([("peer".into(), r.live)]);
    for picked in [false, true] {
        if picked {
            p.models = vec!["relay/jev-router".into()];
        }
        let snap = Snapshot::build(
            &ProviderSet {
                version: 1,
                providers: vec![p.clone()],
            },
            &prefs,
            Metadata::default(),
            &live,
            NOW,
        )
        .unwrap();
        let list = snap.listing("peer").unwrap();
        let e = snap.resolve("relay/jev-router").unwrap();
        assert_eq!(e.model.name, "Talk · Relay");
        assert_eq!(prefs.labels("", &[e]), ["Talk"]);
        assert_eq!(e.model.context, 8192);
        assert_eq!(e.model.apis, [Protocol::Messages]);
        assert_eq!(e.model.web_search, "native");
        assert!(e.model.cost.as_ref().unwrap().get().contains("4000"));
        assert_eq!(list.media.len(), 2);
        assert_eq!(list.media[1].model.kind, Kind::Video);
        assert!(list.media[0].model.cost.is_none() && list.media[1].model.cost.is_some());
        assert_eq!(list.decisions.len(), 1);
        let judge = list.decision("judge/image").unwrap();
        assert!(judge.images && judge.model.context == 65536 && judge.model.name == "Judge");
        assert!(
            list.decision("relay/jev-router").is_none() && list.decision("jev-latest").is_none()
        );
        if !picked {
            assert!(snap.resolve("a/embedding").unwrap().model.cost.is_none());
        }
    }
}
#[tokio::test]
async fn bad_threshold_invalidates_the_entire_peer_quote() {
    let data: Vec<_> = [json!({}),json!({"above":null}),json!({"above":0}),json!({"above":-1})].into_iter().enumerate().map(|(i,t)|json!({"id":format!("model-{i}"),"magpie_price":{"input":3,"tiers":[{"above":10,"output":5},t]}})).collect();
    let s = Server::new([ok(&json!({"data":data}).to_string())]).await;
    let rows = Fetcher::new(&Local)
        .fetch(&remote(&s.base), &Metadata::default(), None, NOW)
        .await
        .unwrap()
        .live
        .models;
    s.finish().await;
    assert_eq!(rows.len(), 4);
    assert!(rows.iter().all(|m| m.cost.is_none()));
}
#[tokio::test]
async fn remote_schedule_and_refresh_preserve_manual_picks_on_failure() {
    let s = Server::new([
        ok(r#"{"data":[{"id":"gone"},{"id":"kept"},{"id":"judge","kind":"decision"}]}"#),
        ok(r#"{"data":[{"id":"kept"}]}"#),
        reply(502, "down"),
    ])
    .await;
    let mut p = remote(&s.base);
    let mut schedule = Schedule::default();
    let at = Timestamp::from_second(600).unwrap();
    assert!(!schedule.list_due(&p, Some(NOW), Timestamp::from_second(599).unwrap()));
    assert!(schedule.list_due(&p, Some(NOW), at));
    p.discovery
        .insert("refreshEvery".into(), to_raw_value("off").unwrap());
    assert!(!Schedule::default().list_due(&p, None, at));
    let tmp = tempfile::tempdir().unwrap();
    let store = ProviderFile::create(&tmp.path().join("p.json")).unwrap();
    p.models = vec!["gone".into(), "kept".into(), "typed".into()];
    let set = store.insert(p).unwrap();
    let p = &set.providers[0];
    let cache = LiveCache::new(tmp.path(), "peer");
    let f = Fetcher::new(&Local);
    let db = Metadata::default();
    let old = cache.refresh(&f, p, &db, NOW).await.unwrap();
    let fresh = cache.refresh(&f, p, &db, at).await.unwrap();
    fresh
        .apply(
            &store,
            RefreshInput {
                source: p,
                old: Some(&old.live),
                prefs: &Preferences::default(),
                db: &db,
            },
        )
        .unwrap();
    assert_eq!(store.snapshot().providers[0].models, ["kept", "typed"]);
    assert!(cache.refresh(&f, p, &db, at).await.is_err());
    assert_eq!(cache.load().unwrap().unwrap().value.models.len(), 1);
    assert_eq!(
        store.reload().unwrap().providers[0].models,
        ["kept", "typed"]
    );
    s.finish().await;
}
