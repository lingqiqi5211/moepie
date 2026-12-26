use super::*;
use moepie_core::{clock::Timestamp, providers::Provider};
use moepie_gateway::{
    live::{Accounts, Generation},
    plan::{Account, Candidate, Credential, Readings},
};

pub(super) fn route(r: &Rig) -> moepie_gateway::trace::Route {
    use moepie_gateway::trace::{Origin, Reader};
    let owner = Reader {
        origin: Origin::Local,
        who: None,
    };
    r.gateway
        .trace()
        .snapshot(owner, 0)
        .unwrap()
        .routes
        .pop()
        .unwrap()
}

#[tokio::test]
async fn anonymous_request_never_inherits_a_preset_gateway_identity() {
    use moepie_core::access::{FILE_NAME, KeyStore, NewKey};
    let mut r = Rig::configured(&[OK, OK], |_| {}, true).await;
    let keys = KeyStore::create(&r.home.path(FILE_NAME)).unwrap();
    let key = keys.add("preset", NewKey::Generated).unwrap();
    let current = keys.add("request", NewKey::Generated).unwrap();
    let preset = keys.check(key.secret(), SystemClock.now()).unwrap();
    let gateway = r.gateway.authenticated(Arc::new(preset));
    let (url, task) = listen(keyed::routes(&gateway, keys)).await;
    r.tasks.push(task);
    r.url = url;
    let reply = r.post(CHAT, request("a/m")).await;
    assert_eq!(reply.status(), 200);
    reply.bytes().await.unwrap();
    ledger::settled(&r, 1).await;
    let reply = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .bearer_auth(current.secret())
        .json(&request("a/m"))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    reply.bytes().await.unwrap();
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    assert_eq!(db.request(1).unwrap().unwrap().record.caller_key_id, "");
    assert_eq!(
        db.request(2).unwrap().unwrap().record.caller_key_id,
        current.key.id
    );
    db.close().unwrap();
}

#[tokio::test]
async fn different_gateway_keys_cannot_resume_each_others_responses() {
    use moepie_core::access::{FILE_NAME, KeyStore, NewKey};
    let mut r = Rig::new(&[OK, OK]).await;
    let keys = KeyStore::create(&r.home.path(FILE_NAME)).unwrap();
    let first_key = keys.add("first", NewKey::Generated).unwrap();
    let second_key = keys.add("second", NewKey::Generated).unwrap();
    let (base, task) = listen(keyed::routes(&r.gateway, keys)).await;
    r.tasks.push(task);
    let url = format!("{base}/v1/responses");
    let first = r
        .client
        .post(&url)
        .bearer_auth(first_key.secret())
        .json(&json!({"model":"a/m","input":"private turn","store":true}))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert!(first["id"].is_string(), "{first}");
    let body = json!({"model":"a/m","input":"next","previous_response_id":first["id"]});
    let other = r
        .client
        .post(&url)
        .bearer_auth(second_key.secret())
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), 400);
    assert!(!other.text().await.unwrap().contains("private turn"));
    assert_eq!(r.keys(), ["a1"]);
    let own = r
        .client
        .post(&url)
        .bearer_auth(first_key.secret())
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(own.status(), 200);
    assert!(
        r.seen.lock().unwrap()[1]
            .1
            .to_string()
            .contains("private turn")
    );
}

#[derive(Default)]
pub(super) struct Logins(std::sync::atomic::AtomicBool);
impl Accounts for Logins {
    fn readings<'a>(
        &'a self,
        generation: &'a Generation,
        _: Timestamp,
    ) -> futures_util::future::BoxFuture<'a, Option<Readings>> {
        Box::pin(async move {
            let mut r = Readings::default();
            let provider = generation.providers.get("a").unwrap();
            if provider.name == "login-after-first"
                && !self.0.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                return Some(r);
            }
            if provider.name == "cap-after-first"
                && self.0.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                r.caps.insert(
                    "a@listed".into(),
                    moepie_gateway::plan::Cap {
                        percent: 85,
                        unread: "missing".into(),
                        ..Default::default()
                    },
                );
            }
            let more = provider.keys.len() == 3;
            r.accounts.insert(
                "a".into(),
                ["listed", "second", "extra"]
                    .into_iter()
                    .filter(|id| more || *id != "second")
                    .map(|id| Account {
                        id: id.into(),
                        agent: "codex".into(),
                        user: id.into(),
                        listed: (id == "extra").then(|| vec!["n".into()]),
                        ..Default::default()
                    })
                    .collect(),
            );
            Some(r)
        })
    }
    fn checkpoint(&self, body: &[u8]) -> bool {
        body.windows(10).any(|s| s == b"known-seal")
    }
    fn eligible(&self, body: &[u8], c: &Candidate) -> bool {
        c.provider.id != "a" || !body.windows(16).any(|s| s == b"fixture_evidence")
    }
    fn provider(&self, c: &Candidate) -> Option<Provider> {
        let Credential::Account { id, .. } = &c.credential else {
            return None;
        };
        let mut provider = Provider::selected(
            &c.provider,
            c.provider.keys.get(match id.as_str() {
                "second" => 1,
                "extra" => c.provider.keys.len() - 1,
                _ => 0,
            }),
            None,
        )?;
        if id == "second" && c.provider.name == "mixed-logins" {
            provider.responses = None;
        }
        Some(provider)
    }
}

#[tokio::test]
async fn eligibility_filters_before_pin_without_opening_a_session() {
    let r = Rig::configured(&[OK], |p| p[0].name = "logins".into(), false).await;
    assert_eq!(
        r.frame
            .generation
            .groups
            .lookup("a/n")
            .unwrap()
            .model
            .image_input,
        Some(false)
    );
    for reason in ["image", "sealed", "checkpoint"] {
        let mut body = request("room");
        if reason == "image" {
            body["messages"][0]["content"] =
                json!([{"type":"image_url","image_url":{"url":"data:image/png;base64,YQ=="}}]);
        } else {
            body["fixture_evidence"] = reason.into();
        }
        let reply = r
            .client
            .post(format!("{}{CHAT}", r.url))
            .header("x-magpie-account", "a@listed")
            .header("x-magpie-session", "first-turn")
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(reply.status(), 404, "{reason} {:?}", r.keys());
        assert!(reply.text().await.unwrap().contains("no account"));
        assert!(r.keys().is_empty());
        r.idle();
        let reply = r.post(CHAT, body).await;
        assert_eq!(reply.status(), 200);
        assert_eq!(r.keys(), ["b1"]);
        r.seen.lock().unwrap().clear();
        r.idle();
    }
}
#[tokio::test]
async fn explicit_effort_preserves_raw_extension_values() {
    let r = Rig::new(&[OK]).await;
    let reply = r.client.post(format!("{}{CHAT}", r.url))
        .header("content-type", "application/json")
        .body(r#"{"model":"fixed","messages":[{"role":"user","content":"hi"}],"exact_blob":12345678901234567890123}"#)
        .send().await.unwrap();
    assert_eq!(reply.status(), 200);
    let seen = r.seen.lock().unwrap();
    assert!(seen[0].1.get("exact_blob").is_some());
    assert_eq!(seen[0].1["reasoning_effort"], "low");
}
#[tokio::test]
async fn unlisted_only_when_listed_accounts_do_not_serve_the_model() {
    for (bad, status, keys) in [(MISS, 200, vec!["a1", "a2"]), (QUOTA, 429, vec!["a1"])] {
        let r = Rig::configured(&[bad, OK], |p| p[0].name = "logins".into(), false).await;
        let v = r.post(CHAT, request("a/m")).await;
        assert_eq!(
            v.status(),
            status,
            "{} {:?}",
            v.text().await.unwrap(),
            r.keys()
        );
        assert_eq!(r.keys(), keys);
        r.idle();
    }
}

#[tokio::test]
async fn intent_reenters_without_recursive_classification() {
    let reply = (
        200,
        r#"{"id":"choice","model":"n","choices":[{"index":0,"message":{"role":"assistant","content":"1"},"finish_reason":"stop"}]}"#,
    );
    let r = Rig::new(&[reply, OK]).await;
    let body = r
        .post(CHAT, request("class"))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(body["model"], "class", "{body}");
    assert_eq!(r.keys(), ["a1", "b1"]);
    let seen = r.seen.lock().unwrap();
    assert_eq!(seen[0].1["model"], "n");
    assert_eq!(seen[1].1["model"], "m");
    assert_eq!(seen[1].1["reasoning_effort"], "high");
    r.idle();
}

#[tokio::test]
async fn slow_headers_switch_without_recording_a_vendor_failure() {
    let r = Rig::new(&[(1, ""), OK]).await;
    let mut input = request("slow");
    input["stream"] = true.into();
    let body = r.post(CHAT, input).await.text().await.unwrap();
    assert!(body.contains("slow") && body.contains("ok"), "{body}");
    assert_eq!(
        route(&r).tries[0].result.fail,
        Some(moepie_gateway::trace::Failure::Slow)
    );
    assert_eq!(r.keys(), ["a1", "a2"]);
    assert!(!r.resting(0));
    r.idle();
}

#[tokio::test]
async fn kept_lane_records_a_substitute_using_the_new_rests() {
    let r = Rig::new(&[QUOTA, QUOTA, OK]).await;
    let body = request("keep");
    let raw = serde_json::to_vec(&body).unwrap();
    let ir = moepie_protocol::request::parse(moepie_protocol::Protocol::Chat, &raw).unwrap();
    let session = moepie_gateway::session::Session::identify(&HeaderMap::new(), &raw, &ir);
    let response = r.post(CHAT, body).await.json::<Value>().await.unwrap();
    assert_eq!(response["model"], "keep");
    assert_eq!(r.keys(), ["a1", "a2", "b1"]);
    let answer = r
        .gateway
        .services()
        .affinity
        .get(
            session.routing_key("", "group/keep", false),
            SystemClock.now().as_millisecond(),
        )
        .unwrap();
    assert!(answer.key.starts_with("b#"));
    assert!(answer.stood_in);
    r.idle();
}

#[tokio::test]
async fn kept_lane_retries_a_transient_once() {
    let r = Rig::new(&[OK, BUSY, BUSY, OK]).await;
    for _ in 0..2 {
        let v = r
            .client
            .post(format!("{}{CHAT}", r.url))
            .header("x-magpie-session", "fixture")
            .json(&request("keep"))
            .send()
            .await
            .unwrap()
            .json::<Value>()
            .await
            .unwrap();
        assert_eq!(v["model"], "keep", "{v}");
    }
    assert_eq!(r.keys(), ["a1", "a1", "a1", "a2"]);
    r.idle();
}

#[tokio::test]
async fn paid_handoff_counts_both_calls_and_one_request() {
    let paid = (
        400,
        r#"{"error":{"code":"content_filter","message":"filtered"},"usage":{"prompt_tokens":11,"completion_tokens":3}}"#,
    );
    let r = Rig::configured(&[paid, OK], |_| {}, true).await;
    let v = r
        .post(CHAT, request("team"))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(v["model"], "team");
    assert_eq!(r.keys(), ["a1", "a2"]);
    r.gateway.services().shutdown().await.unwrap();
    let db = SqliteLedger::open(r.home.home()).unwrap();
    let rows = db
        .requests(&Default::default(), &Default::default())
        .unwrap()
        .items;
    assert_eq!(rows.len(), 2);
    let paid = &rows.iter().find(|row| row.record.handed_on).unwrap().record;
    let last = &rows
        .iter()
        .find(|row| !row.record.handed_on)
        .unwrap()
        .record;
    assert_eq!((paid.input, paid.output, paid.tries), (11, 3, 1));
    assert_eq!((last.input, last.output, last.tries), (8, 2, 2));
    assert_eq!(paid.route_id, last.route_id);
    assert_ne!(paid.provider_key_id, last.provider_key_id);
    db.close().unwrap();
}

#[tokio::test]
async fn small_routes_are_only_used_after_the_large_window_fails() {
    let r = Rig::new(&[QUOTA, OK]).await;
    let mut input = request("room");
    input["messages"][0]["content"] = "x".repeat(8192).into();
    let v = r.post(CHAT, input).await.json::<Value>().await.unwrap();
    assert_eq!(v["model"], "room", "{v}");
    assert_eq!(r.keys(), ["b1", "a1"]);
    r.idle();
}

#[tokio::test]
async fn demoting_mates_never_promotes_the_deferred_small_batch() {
    let r = Rig::new(&[PROMPT, QUOTA, OK]).await;
    let mut input = request("team");
    input["messages"][0]["content"] = "x".repeat(12288).into();
    let body = r.post(CHAT, input).await.json::<Value>().await.unwrap();
    assert_eq!(body["model"], "team", "{body}");
    assert_eq!(r.keys(), ["a1", "b1", "a2"]);
    assert_eq!(r.seen.lock().unwrap()[2].1["model"], "m");
    r.idle();
}

#[tokio::test]
async fn fixed_member_effort_precedes_a_rule() {
    let r = Rig::new(&[OK]).await;
    let v = r
        .post(CHAT, request("fixed"))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(v["model"], "fixed", "{v}");
    assert_eq!(r.keys(), ["b1"]);
    assert_eq!(r.seen.lock().unwrap()[0].1["reasoning_effort"], "low");
}

#[tokio::test]
async fn ordinary_failure_allows_a_followup_probe() {
    let fail = (500, "internal server error");
    let r = Rig::configured(
        &[fail, fail, fail, OK],
        |p| p[1].options.patience_seconds = -1,
        false,
    )
    .await;
    let failed = super::passing::delayed(&r, request("b/m"), &[(1, 1), (2, 2)]).await;
    assert_eq!(failed.status(), 500);
    assert_eq!(r.post(CHAT, request("b/m")).await.status(), 200);
    assert_eq!(r.keys(), ["b1"; 4]);
}

#[tokio::test]
async fn counting_never_starts_a_generation() {
    let r = Rig::new(&[]).await;
    let v = r
        .post("/v1/messages/count_tokens", request("a/m"))
        .await
        .json::<Value>()
        .await
        .unwrap();
    assert!(v["input_tokens"].as_u64().unwrap() > 0);
    assert!(r.keys().is_empty());
    r.idle();
}

const STREAM: Step = (
    200,
    concat!(
        "data: {\"id\":\"chatcmpl-1\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hello\"}}]}\n\n",
        "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
    ),
);
#[tokio::test]
async fn four_clients_switch_in_whole_and_streaming_modes() {
    for stream in [false, true] {
        let gemini = if stream {
            "/v1beta/models/team:streamGenerateContent?alt=sse"
        } else {
            "/v1beta/models/team:generateContent"
        };
        for (path, mut body) in [
            (CHAT, request("team")),
            (
                "/v1/messages",
                json!({"model":"team","max_tokens":12,"messages":[{"role":"user","content":"say hi"}]}),
            ),
            ("/v1/responses", json!({"model":"team","input":"say hi"})),
            (
                gemini,
                json!({"contents":[{"role":"user","parts":[{"text":"say hi"}]}]}),
            ),
        ] {
            if path != gemini {
                body["stream"] = stream.into()
            }
            let r = Rig::new(&[PROMPT, if stream { STREAM } else { OK }]).await;
            let resp = r.post(path, body).await;
            let code = resp.status();
            let data = resp.text().await.unwrap();
            assert_eq!(code, 200, "{path} {data}");
            assert_eq!(r.keys(), ["a1", "b1"], "{path}");
            assert!(
                data.contains(if stream { "hello" } else { "\"ok\"" }),
                "{path} {data}"
            );
            assert_eq!(data.contains("data:"), stream, "{path} {data}");
            r.idle();
        }
    }
}
