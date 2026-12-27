use super::*;
use futures_util::SinkExt;
use moepie_core::access::Edit;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Message, client::IntoClientRequest},
};
const POST: &str = "/backend-api/codex/responses";
const MODELS: &str = "/backend-api/codex/models";
const PROXY: &str = "http://127.0.0.1:1";

pub(super) fn account(case: &str, id: &str) -> Account {
    let mut a = Account::default();
    match case {
        "writer" | "pool-writer" | "prefer" | "capped-reader" | "held-reader" if id == "next" => {
            a.listed = Some(vec!["n".into()])
        }
        "pin-off" if id == "next" => {
            a.test_off = true;
            a.label = "Shared display name".into();
            a.disabled = true;
        }
        "fallback" | "expired" => a.expires_ms = Some(1),
        "alias" => a.models = Some(vec!["original".into()]),
        _ => (),
    }
    a
}
pub(super) fn deferred(case: &str, readings: &mut Readings) {
    use moepie_core::allowance::{Allowance, Limit};
    let key = "codex@first".to_owned();
    if matches!(case, "pin-unicode" | "pin-unicode-quota") {
        let accounts = readings.accounts.get_mut("a").unwrap();
        for id in [
            "Étage", "Ä", "Σigma", "ςigma", "a%2Fb", "b", "%6Eext", "a+b",
        ] {
            accounts.push(Account {
                id: id.into(),
                user: format!("user-{id}"),
                agent: "codex".into(),
                ..Default::default()
            });
        }
    }
    if matches!(case, "pin-names" | "pin-expired-name") {
        let accounts = readings.accounts.get_mut("a").unwrap();
        accounts[0].user = "a@example.test".into();
        accounts[1].user = "b@example.test".into();
        for (id, user, off) in [
            ("foo/bar", "with-slash", false),
            ("alias", "a@foo/bar", false),
            ("stopped", "off", true),
            ("other", "a@stopped", false),
        ] {
            accounts.push(Account {
                id: id.into(),
                user: user.into(),
                agent: "codex".into(),
                disabled: off,
                test_off: off,
                expires_ms: (case == "pin-expired-name" && id == "foo/bar").then_some(1),
                ..Default::default()
            });
        }
    }
    if case == "gemini-mates" {
        let logins = readings.accounts.get_mut("a").unwrap();
        let other = logins.split_off(1);
        readings.accounts.insert("b".into(), other);
    }
    if case == "pool-writer" {
        readings.accounts.get_mut("codex").unwrap().insert(
            1,
            Account {
                id: "peer".into(),
                agent: "codex".into(),
                listed: Some(vec![]),
                ..Default::default()
            },
        );
    }
    if matches!(case, "held-reader" | "capped-reader") {
        // Keep the writer in plan.unlisted. With no ready lane at all, the
        // scheduler would promote that entire tier before checking seals.
        readings.accounts.get_mut("codex").unwrap().push(Account {
            id: "other".into(),
            agent: "gemini".into(),
            ..Default::default()
        });
        readings.caps.insert(
            key.clone(),
            moepie_gateway::plan::Cap {
                percent: if case == "held-reader" { 100 } else { 80 },
                no_credits: true,
                ..Default::default()
            },
        );
        readings.allowances.insert(
            key,
            Allowance {
                limits: vec![Limit {
                    used: 100.,
                    ..Default::default()
                }],
                ..Default::default()
            },
        );
    }
}
pub(super) fn providers(case: &str, ps: &mut [ProviderSettings]) {
    if matches!(
        case,
        "legacy"
            | "fallback"
            | "pool-writer"
            | "proxy"
            | "prefer"
            | "capped-reader"
            | "held-reader"
    ) {
        ps[0].id = "codex".into();
        ps[0].proxy = Some(PROXY.into());
    }
    if case == "fallback" {
        ps[0].routing.insert(
            "fallback".into(),
            serde_json::value::to_raw_value(&["b/n"]).unwrap(),
        );
    }
    if case == "list-plan" {
        let mut p = ProviderSettings::from_preset("volcengine", None).unwrap();
        p.id = "b".into();
        p.models = vec!["m".into()];
        p.add_key("b1", None).unwrap();
        let key = p.add_key("b2", None).unwrap();
        p.set_key_plan(&key, Some("api")).unwrap();
        ps[1] = p;
    }
    if case == "list-live" {
        ps[1].add_key("b2", None).unwrap();
    }
    if case == "pin-source" {
        ps[0].keys.clear();
        ps[0].account_only = true;
        ps[1].enabled = false;
    }
    if case == "list-missing" {
        ps[1].keys.clear();
        ps[1].account_only = true;
        ps[1].endpoints = Default::default();
    }
    if case == "grant" {
        ps[1].keys[0].models = Some(vec!["n".into()]);
    }
    if case == "lead" {
        ps[1].endpoints.responses = ps[1].endpoints.chat.take();
        ps[1].models.extend(["solo".into(), "local".into()]);
    }
}
pub(super) fn listing_frame(case: &str, frame: &mut Arc<Frame>) {
    use moepie_core::catalog::{Live, Metadata, Model, Snapshot};
    if !matches!(case, "list-live" | "list-missing" | "pin-source") {
        return;
    }
    let g = Arc::get_mut(&mut Arc::get_mut(frame).unwrap().generation).unwrap();
    let keys = &g.providers.get("b").unwrap().keys;
    let mut live = std::collections::HashMap::new();
    if case == "list-live" {
        let models = ["n", "m"]
            .into_iter()
            .zip(keys)
            .map(|(id, k)| Model {
                id: id.into(),
                keys: vec![k.id.clone()],
                ..Default::default()
            })
            .collect();
        live.insert(
            "b".into(),
            Live {
                models,
                ..Default::default()
            },
        );
    }
    let now = SystemClock.now();
    let preferences = Arc::new(Default::default());
    let (catalog, metadata) =
        Snapshot::build_shared(&g.providers, &preferences, Metadata::default(), &live, now)
            .unwrap();
    g.catalog = Arc::new(catalog);
    let inputs = groups::Inputs {
        catalog: g.catalog.clone(),
        providers: g.providers.clone(),
        preferences,
        metadata,
        now,
        defaults: Default::default(),
    };
    let signed = if case == "pin-source" {
        ["a".into()].into()
    } else if case == "list-missing" {
        ["b".into()].into()
    } else {
        Default::default()
    };
    g.groups = Arc::new(groups::Snapshot::build_with_accounts(
        inputs,
        groups::Config {
            no_auto_groups: case == "pin-source",
            ..Default::default()
        },
        &signed,
    ));
}
pub(super) fn preferences(case: &str, p: &mut moepie_core::catalog::Preferences) {
    if case == "lead" {
        p.model_ids.insert("b/local".into(), "vendor-name".into());
    }
    if case == "alias" {
        p.model_ids.insert("a/m".into(), "original".into());
    }
    if case == "disabled" {
        p.disabled_models = vec!["codex/cach*".into(), "codex/from-client".into()];
        p.picked_models
            .insert("codex".into(), vec!["cached".into(), "from-client".into()]);
    }
}
pub(super) fn fixture(case: &str) -> Option<Response> {
    match case {
        "pin-unicode-quota" => Some(reply(QUOTA)),
        "fallback" => Some(reply((400, "unexpected fallback"))),
        "legacy" => Some(reply((200, backend::SEALED))),
        "disabled" => Some(
            axum::Json(
                json!({"models":[{"slug":"from-client"},{"slug":"internal","visibility":"hide"}]}),
            )
            .into_response(),
        ),
        "tag" => Some(
            (
                [("x-models-etag", "\"revision\""), ("etag", "\"revision\"")],
                axum::Json(json!({"models":[]})),
            )
                .into_response(),
        ),
        "list-plan" | "list-live" => Some(reply(OK)),
        "lead" => Some(reply((200, ANSWER))),
        _ => None,
    }
}
#[tokio::test]
async fn pin_unicode_login_id_keeps_the_stored_identity() {
    let a = AccountRig::new(API, "pin-unicode").await;
    let r = &a.rig;
    // pinTargets matches stable IDs. A1 permits final sigma as a separate ID.
    // pinTo compares internal keys exactly. pinnedName decodes only once.
    let cases = [
        ("%C3%A9tage", "Étage"),
        ("A%2F%C3%A9tage", "Étage"),
        ("%C3%A4", "Ä"),
        ("A%2F%C3%A4", "Ä"),
        ("%CF%83igma", "Σigma"),
        ("A%2F%CF%83igma", "Σigma"),
        ("%CF%82igma", "ςigma"),
        ("A%2F%CF%82igma", "ςigma"),
        ("a%40%C3%A9tage", "Étage"),
        ("a%252Fb", "a%2Fb"),
        ("a%2Fb", "b"),
    ];
    for (pin, id) in cases {
        pin::send(r, "a/m", pin, 200).await;
        assert_eq!(*a.host.refreshed.lock().unwrap(), [id], "{pin}");
        a.host.refreshed.lock().unwrap().clear();
        assert_eq!(cases::route(r).order.len(), 1);
    }
    for pin in [
        "b%2F%C3%A9tage",
        "A%40%C3%A9tage",
        "a%40%C3%89tage",
        "%D0%90%2F%C3%A9tage", // Cyrillic A, not the provider a
        "%C3%A9t%D0%B0ge",     // Cyrillic a in the ID
        "e%CC%81tage",         // decomposed accent
    ] {
        pin::send(r, "a/m", pin, 404).await;
    }
    assert!(a.host.refreshed.lock().unwrap().is_empty());
    assert_eq!(r.keys().len(), cases.len());
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn pin_unicode_login_id_never_switches_after_quota_failure() {
    let mut a = AccountRig::new(API, "pin-unicode-quota").await;
    a.restrict(&["a/Étage", "a/next"]).await;
    let hidden = pin::send(&a.rig, "a/m", "A%2F%C3%A4", 404).await;
    assert!(!hidden.contains('Ä') && !hidden.contains('ä'));
    assert!(a.host.refreshed.lock().unwrap().is_empty());
    pin::send(&a.rig, "a/m", "A%2F%C3%A9tage", 429).await;
    assert_eq!(*a.host.refreshed.lock().unwrap(), ["Étage"]);
    assert_eq!(a.rig.keys(), ["sk-fake-unicode"]);
    a.rig.gateway.services().shutdown().await.unwrap();
    a.rig.idle();
}

#[tokio::test]
async fn pin_stopped_login_by_user_or_stable_id() {
    let a = AccountRig::new(CHATGPT, "pin-off").await;
    let r = &a.rig;
    for path in ["/v1/responses", POST] {
        for pin in ["%E5%8C%97%E5%86%A5", "a/next", "next", "a@next"] {
            let response = r
                .client
                .post(format!("{}{path}", r.url))
                .header("x-magpie-account", pin)
                .json(&json!({"model":"a/m","input":"ping","stream":true}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
            assert!(
                response
                    .text()
                    .await
                    .unwrap()
                    .contains("response.completed")
            );
        }
    }
    assert_eq!(r.keys(), ["sk-fake-next"; 8]);
    let label = r
        .client
        .post(format!("{}/v1/responses", r.url))
        .header("x-magpie-account", "Shared display name")
        .json(&json!({"model":"a/m","input":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(label.status(), 404);
    assert_eq!(r.keys().len(), 8);
    let regular = r.post(CHAT, request("a/m")).await;
    assert_eq!(regular.status(), 200);
    regular.bytes().await.unwrap();
    assert_eq!(r.keys().last().unwrap(), "sk-fake-first");
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}

#[tokio::test]
async fn socket_seat_follows_local_login_only() {
    for (restricted, login, expected) in [
        (true, false, "next"),
        (false, false, ""),
        (false, true, "local-seat"),
    ] {
        let mut a = AccountRig::new(CHATGPT, "").await;
        if restricted {
            a.rig
                .restricted([Edit::Accounts(credentials::only("a", "next"))])
                .await;
        }
        let r = &a.rig;
        let mut req = format!("{}{POST}", r.url.replace("http://", "ws://"))
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("chatgpt-account-id", "local-seat".parse().unwrap());
        if login {
            req.headers_mut()
                .insert("authorization", "Bearer fake-client".parse().unwrap());
        }
        let (mut socket, _) = connect_async(req).await.unwrap();
        let turn = json!({"type":"response.create","model":if restricted {"a/m"}else{"m"},"input":"hello"});
        socket.send(Message::text(turn.to_string())).await.unwrap();
        for _ in 0..8 {
            let frame = backend::socket_event(&mut socket).await;
            assert_ne!(frame["type"], "error", "{frame}");
            if frame["type"] == "response.completed" {
                break;
            }
        }
        socket.close(None).await.unwrap();
        assert_eq!(*a.network.seats.lock().unwrap(), [expected]);
        a.settled().await;
    }
}
async fn checkpoint(case: &'static str, provider: &str, expected: &str) {
    let a = AccountRig::new(CHATGPT, case).await;
    let item = json!({"type":"compaction","encrypted_content":"sealed"});
    let digest =
        moepie_gateway::codex::seals::checkpoint(&serde_json::value::to_raw_value(&item).unwrap())
            .unwrap();
    a.host.checkpoints.lock().unwrap().push((
        String::new(),
        digest,
        Writer {
            provider: provider.into(),
            key: format!("{provider}@next"),
            model: "m".into(),
        },
    ));
    let r = &a.rig;
    let res = r
        .post(
            "/v1/responses",
            json!({"model":format!("{provider}/m"),"stream":true,"input":[item]}),
        )
        .await;
    let status = res.status();
    let text = res.text().await.unwrap();
    if expected.is_empty() {
        assert!(r.keys().is_empty(), "{case} {:?}", r.keys());
        assert!(
            status.is_client_error() || status.is_server_error(),
            "{case} {status} {text}"
        );
        r.gateway.services().shutdown().await.unwrap();
        return;
    }
    assert_eq!(status, 200, "{case} {text}");
    assert_eq!(r.keys(), [expected]);
    let route = cases::route(r);
    assert_eq!(route.order.len(), 1);
    assert!(!route.left.iter().any(|l| l.id() == route.order[0].id()));
    a.settled().await;
}
#[tokio::test]
async fn unlisted_checkpoint_writer_only() {
    checkpoint("writer", "a", "sk-fake-next").await;
}
#[tokio::test]
async fn unlisted_pool_writer_only() {
    checkpoint("pool-writer", "codex", "sk-fake-next").await;
}
#[tokio::test]
async fn listed_pool_reader_first() {
    checkpoint("prefer", "codex", "sk-fake-first").await;
}
#[tokio::test]
async fn deferred_reader_still_has_priority() {
    for case in ["capped-reader", "held-reader"] {
        checkpoint(case, "codex", "").await;
    }
}
#[tokio::test]
async fn legacy_compact_ids() {
    let mut a = AccountRig::new(CHATGPT, "legacy").await;
    a.rig
        .restricted([Edit::Accounts(credentials::only("codex", "next"))])
        .await;
    let r = &a.rig;
    let item = json!({"type":"custom_tool_call","name":"ls","id":"fc_a.b","call_id":"z".repeat(70),"input":""});
    let res = r
        .post(
            &format!("{POST}/compact"),
            json!({"model":"m","input":[item]}),
        )
        .await;
    assert_eq!(res.text().await.unwrap(), backend::SEALED);
    let item = r.seen.lock().unwrap()[0].1["input"][0].clone();
    assert_eq!(item["id"], "ctc_a_b", "{item}");
    assert_eq!(item["call_id"].as_str().unwrap().len(), 64);
    r.gateway.services().shutdown().await.unwrap();
}
#[tokio::test]
async fn legacy_compact_never_uses_fallback() {
    let mut a = AccountRig::new(CHATGPT, "fallback").await;
    a.rig
        .restricted([Edit::Models(vec!["codex/m".into(), "b/n".into()])])
        .await;
    let r = &a.rig;
    let response = r
        .client
        .post(format!("{}{POST}/compact", r.url))
        .json(&json!({"model":"m","input":"hi"}))
        .send()
        .await;
    assert!(r.keys().is_empty(), "{:?}", r.keys());
    assert!(!response.unwrap().status().is_success());
    r.gateway.services().shutdown().await.unwrap();
}
async fn get(a: &AccountRig, path: &str, login: bool) -> Value {
    let r = &a.rig;
    let mut req = r.client.get(format!("{}{path}", r.url));
    if login {
        req = req.bearer_auth("fake-client");
    }
    let res = req.send().await.unwrap();
    assert_eq!(res.status(), 200);
    res.json().await.unwrap()
}
#[tokio::test]
async fn restricted_key_lists_match() {
    let mut a = AccountRig::new(CHATGPT, "grant").await;
    let key = &a.rig.frame.generation.providers.get("b").unwrap().keys[0];
    a.rig
        .restricted([Edit::Accounts(credentials::only("b", &key.id))])
        .await;
    let v1 = get(&a, "/v1/models", false).await;
    let list = get(&a, MODELS, false).await;
    for (name, visible) in [("b/n", true), ("b/m", false)] {
        for (rows, id) in [(&v1["data"], "id"), (&list["models"], "slug")] {
            assert_eq!(
                rows.as_array().unwrap().iter().any(|e| e[id] == name),
                visible,
                "{name} {rows}"
            );
        }
    }
    a.rig.gateway.services().shutdown().await.unwrap();
}
async fn fallback_list(case: &'static str) {
    let mut a = AccountRig::new(CHATGPT, case).await;
    let r = &mut a.rig;
    let g = &r.frame.generation;
    let key = &g.providers.get("b").unwrap().keys[0];
    let list = g.catalog.listing("b").unwrap();
    assert!(!list.serves(key, g.groups.lookup("b/m").unwrap()));
    assert_eq!(list.plan_models.contains_key(&key.id), case == "list-plan");
    r.restricted([Edit::Accounts(credentials::only("b", &key.id))])
        .await;
    let reply = r.post(CHAT, request("b/m")).await;
    assert_eq!(reply.status(), 200, "{}", reply.text().await.unwrap());
    assert_eq!(r.keys(), ["b1"]);
    for (path, field, id, expected) in [
        ("/v1/models", "data", "id", "b/m"),
        ("/models", "data", "id", "b/m"),
        ("/v1beta/models", "models", "name", "models/b/m"),
        (MODELS, "models", "slug", "b/m"),
    ] {
        let rows = get(&a, path, false).await;
        assert!(
            rows[field]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e[id] == expected),
            "{path} {rows}"
        );
    }
    assert_eq!(get(&a, "/v1/models/b/m", false).await["id"], "b/m");
    a.rig.gateway.services().shutdown().await.unwrap();
}
#[tokio::test]
async fn list_unlisted_fallback() {
    fallback_list("list-live").await;
}
#[tokio::test]
async fn list_planless_fallback() {
    fallback_list("list-plan").await;
}
#[tokio::test]
async fn list_missing_login_directory() {
    let mut a = AccountRig::new(CHATGPT, "list-missing").await;
    assert!(
        a.rig
            .frame
            .generation
            .groups
            .listed("codex")
            .iter()
            .any(|e| e.id == "b/m")
    );
    no_missing_provider(&a).await;
    a.rig
        .restricted([Edit::Models(vec!["b/m".into(), "a/m".into()])])
        .await;
    no_missing_provider(&a).await;
    a.rig.gateway.services().shutdown().await.unwrap();
}
async fn no_missing_provider(a: &AccountRig) {
    let list = get(a, MODELS, false).await;
    let rows = list["models"].as_array().unwrap();
    assert!(rows.iter().any(|e| e["slug"] == "a/m"), "{list}");
    assert!(!rows.iter().any(|e| e["slug"] == "b/m"), "{list}");
}
async fn login_list(case: &'static str, visible: bool) {
    let mut a = AccountRig::new(CHATGPT, case).await;
    a.rig
        .restricted([Edit::Accounts(credentials::only("a", "next"))])
        .await;
    let list = get(&a, MODELS, false).await;
    assert_eq!(
        list["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["slug"] == "a/m"),
        visible,
        "{list}"
    );
    a.rig.gateway.services().shutdown().await.unwrap();
}
#[tokio::test]
async fn expired_login_hidden() {
    login_list("expired", false).await;
}
#[tokio::test]
async fn original_login_name_visible() {
    login_list("alias", true).await;
}
async fn task(model: &str, meta: bool) {
    let a = AccountRig::new("gemini", "lead").await;
    let r = &a.rig;
    let post = |id: &str| {
        r.client
            .post(format!("{}/v1/responses", r.url))
            .header("session_id", id.to_owned())
    };
    let res = post("main")
        .json(&json!({"model":model,"input":"write a function","stream":true}))
        .send()
        .await
        .unwrap();
    assert!(res.text().await.unwrap().contains("response.completed"));
    assert_eq!(r.keys(), ["b1"]);
    let mut body = sealed("TASK");
    body["model"] = model.into();
    let mut req = post("child");
    if meta {
        body["client_metadata"] = json!({"parent_thread_id":"main"});
    } else {
        req = req.header("x-codex-parent-thread-id", "main");
    }
    let res = req.json(&body).send().await.unwrap();
    let status = res.status();
    let text = res.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    assert_eq!(r.keys(), ["b1", "b1"]);
    assert!(r.seen.lock().unwrap()[1].1.to_string().contains("gAAAAABc"));
    r.gateway.services().shutdown().await.unwrap();
}
#[tokio::test]
async fn bare_parent() {
    task("solo", false).await;
}
#[tokio::test]
async fn alias_parent() {
    task("local", true).await;
}

async fn child(r: &Rig, model: &str, metadata: Option<&str>, header: &str) -> StatusCode {
    let mut body = sealed("TASK");
    body["model"] = model.into();
    if let Some(id) = metadata {
        body["client_metadata"] = json!({"parent_thread_id":id});
    }
    let res = r
        .client
        .post(format!("{}/v1/responses", r.url))
        .header("session_id", "child")
        .header("x-codex-parent-thread-id", header)
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = res.status();
    let text = res.text().await.unwrap();
    if status.is_success() {
        assert!(text.contains("response.completed"), "{text}");
    }
    status
}

#[tokio::test]
async fn affinity_parent_stays_on_one_key_and_group() {
    let mut a = AccountRig::new("gemini", "lead").await;
    let r = &mut a.rig;
    let (keys, owner) = r.credential([]);
    let other = keys.add("other", NewKey::Generated).unwrap();
    let url = r.keyed_url(keys.clone(), &owner).await;
    let lead = r
        .client
        .post(format!("{url}/v1/responses"))
        .header("session_id", "main")
        .json(&json!({"model":"ruled","stream":true,"input":"hello"}))
        .send()
        .await
        .unwrap();
    assert!(lead.text().await.unwrap().contains("response.completed"));
    r.url = r.keyed_url(keys, &other).await;
    assert_eq!(child(r, "ruled", None, "main").await, 400);
    r.url = url;
    assert_eq!(child(r, "keep", None, "main").await, 400);
    assert_eq!(child(r, "ruled", None, "main").await, 200);
    assert_eq!(r.keys(), ["b1", "b1"]);
    r.gateway.services().shutdown().await.unwrap();
}

async fn logged_parent(meta: Option<&str>, header: &str) {
    let mut a = AccountRig::new("gemini", "lead").await;
    let r = &mut a.rig;
    let (keys, owner) = r.credential([]);
    let other = keys.add("other", NewKey::Generated).unwrap();
    *a.host.logged.lock().unwrap() =
        Some((owner.key.id.clone(), "group/ruled".into(), "main".into()));
    r.url = r.keyed_url(keys.clone(), &other).await;
    assert_eq!(child(r, "ruled", meta, header).await, 400);
    r.url = r.keyed_url(keys, &owner).await;
    assert_eq!(child(r, "keep", meta, header).await, 400);
    assert_eq!(child(r, "ruled", Some("other"), "main").await, 400);
    assert!(r.keys().is_empty());
    assert_eq!(child(r, "ruled", meta, header).await, 200);
    assert_eq!(r.keys(), ["b1"]);
    assert!(r.seen.lock().unwrap()[0].1.to_string().contains("gAAAAABc"));
    r.gateway.services().shutdown().await.unwrap();
}
#[tokio::test]
async fn logged_parent_from_header() {
    logged_parent(None, "main").await;
}
#[tokio::test]
async fn logged_parent_metadata_precedes_header() {
    logged_parent(Some("main"), "other").await;
}
#[tokio::test]
async fn metadata_parent() {
    task("b/n", true).await;
}
#[tokio::test]
async fn header_parent() {
    task("b/n", false).await;
}
#[tokio::test]
async fn ruled_parent() {
    task("ruled", true).await;
}
#[tokio::test]
async fn proxy_on_all_relays() {
    let a = AccountRig::new(CHATGPT, "proxy").await;
    let r = &a.rig;
    for path in [MODELS, "/backend-api/codex/misc"] {
        let _ = r
            .client
            .get(format!("{}{path}", r.url))
            .bearer_auth("fake-client")
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
    }
    let res = r
        .client
        .post(format!("{}{POST}", r.url))
        .bearer_auth("fake-client")
        .json(&json!({"model":"m","stream":true,"input":"hello"}))
        .send()
        .await
        .unwrap();
    assert!(res.text().await.unwrap().contains("response.completed"));
    assert_eq!(
        *a.network.proxies.lock().unwrap(),
        vec![Some(PROXY.to_owned()); 3]
    );
    a.settled().await;
}
#[tokio::test]
async fn native_disabled_and_hidden() {
    let a = AccountRig::new(CHATGPT, "disabled").await;
    for login in [false, true] {
        let list = get(&a, MODELS, login).await;
        let rows = list["models"].as_array().unwrap();
        assert!(rows.iter().any(|e| e["slug"] == "internal"));
        assert!(
            !rows
                .iter()
                .any(|e| matches!(e["slug"].as_str(), Some("cached" | "from-client"))),
            "{rows:?}"
        );
    }
    a.rig.gateway.services().shutdown().await.unwrap();
}
#[tokio::test]
async fn tagged_relay() {
    let a = AccountRig::new(CHATGPT, "tag").await;
    let r = &a.rig;
    let fetch = |path: &str| {
        r.client
            .get(format!("{}{path}", r.url))
            .bearer_auth("fake-client")
            .send()
    };
    let list = fetch(MODELS).await.unwrap();
    let relay = fetch("/backend-api/codex/misc").await.unwrap();
    assert_eq!(list.headers()["etag"], "\"revision+magpie-fixture\"");
    assert_eq!(relay.headers()["x-models-etag"], list.headers()["etag"]);
    r.gateway.services().shutdown().await.unwrap();
}
