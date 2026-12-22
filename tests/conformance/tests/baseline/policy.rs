use super::{
    CHAT, Cases, Target, Upstream, Value, catalog, json, object,
    protocols::Protocol::{Anthropic, Chat},
    reply,
};

const KEY: &str = "sk-contract-sandbox-key-011";

pub(super) async fn exercise(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    caller(target, up, cases).await;
    fallback(target, up, cases).await;
    headers(target, up, cases).await;
}

async fn caller(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let config = json!([
        {"id":"fake","name":"Fake","key":"provider-test","models":["m1"],"chat":format!("{}/v1", up.url)},
        {"id":"other","name":"Other","key":"provider-other","models":["m2"],"chat":format!("{}/v1",up.url)},
        {"id":"rpm","name":"Rpm","key":"provider-rpm","models":["m3"],"chat":format!("{}/v1",up.url),"maxRPM":1,"queueWait":1}
    ]);
    let keys = json!([{"id":"alice","name":"Alice","secret":KEY,"models":["fake/m1"],"limit":{"period":"day","tokens":1}},
        {"id":"off","name":"Off","secret":"off-secret","off":true}]);
    let g = target.launch(config, Some(keys), false).await;
    for path in [
        "/v1/magpie/quotas",
        "/v1/magpie/concurrency",
        "/v1/magpie/trace",
        "/v1/magpie/usage",
        "/v1/magpie/keys",
    ] {
        let v = object(g.get(path).bearer_auth(KEY), 403, path).await;
        assert_eq!(v["error"]["type"], "permission_error");
        if !path.ends_with("/keys") {
            assert_eq!(v["error"]["code"], "gateway_key_held");
        }
        cases.record(format!("held key denied {path}"));
    }
    let get = |path: &str| g.get(path).bearer_auth(KEY);
    let v = object(get("/v1/models"), 200, "scoped list").await;
    assert_eq!(v["data"].as_array().unwrap().len(), 1);
    assert_eq!(v["data"][0]["id"], "fake/m1");
    cases.record("scoped catalog".into());
    let v = object(get("/v1/models/other/m2"), 404, "hidden model").await;
    assert_eq!(v["error"]["type"], "not_found_error");
    cases.record("hidden model lookup".into());
    let v = object(get("/v1/magpie/usage/requests"), 200, "own history").await;
    assert_eq!(v["rows"], json!([]));
    cases.record("empty private history".into());
    let v = object(
        g.get("/v1/magpie/me").bearer_auth("off-secret"),
        401,
        "disabled",
    )
    .await;
    assert_eq!(v["error"]["type"], "authentication_error");
    cases.record("disabled key /me".into());
    let v = object(get("/v1/magpie/me"), 200, "self").await;
    assert_eq!(v["name"], "Alice");
    assert_eq!(v["limits"][0]["tokensLeft"], 1);
    assert!(!v.to_string().contains(KEY));
    cases.record("self-service limit before spend".into());
    let ask = |model: &str| g.post(CHAT, &Chat.input(model, false).to_string());
    let v = object(ask("other/m2").bearer_auth(KEY), 403, "blocked model").await;
    assert_eq!(v["error"]["type"], "permission_error");
    up.assert_idle();
    cases.record("direct model restriction".into());
    let (call, r) = up
        .exchange(ask("fake/m1").bearer_auth(KEY), Chat.mock(false))
        .await;
    assert_eq!(r.status(), 200);
    assert_eq!(call.headers["authorization"], "Bearer provider-test");
    assert_eq!(r.json::<Value>().await.unwrap()["usage"]["total_tokens"], 9);
    cases.record("first allowed request charged in full".into());
    let v = object(ask("fake/m1").bearer_auth(KEY), 429, "spent").await;
    assert_eq!(v["error"]["code"], "insufficient_quota");
    cases.record("next request blocked by daily budget".into());
    let v = object(
        g.get("/v1/magpie/limit").header("x-api-key", KEY),
        200,
        "spent via x-api-key",
    )
    .await;
    assert_eq!(v["limit"]["tokens"], 9);
    assert_eq!(v["limit"]["tokensLeft"], 0);
    assert_eq!(v["limit"]["spent"], true);
    cases.record("spent limit via alternate header".into());
    up.assert_idle();
    let (_, r) = up.exchange(ask("rpm/m3"), Chat.mock(false)).await;
    assert_eq!(r.status(), 200);
    let v = object(ask("rpm/m3"), 429, "requests per minute").await;
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("requests a minute")
    );
    up.assert_idle();
    cases.record("provider RPM exceeds queue deadline".into());
}

async fn fallback(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let providers = json!([
        {"id":"plan","name":"Plan","key":"primary","models":["m1"],"chat":format!("{}/v1",up.url),"fallback":["spare/m2"]},
        {"id":"spare","name":"Spare","key":"backup","models":["m2"],"chat":format!("{}/v1",up.url)}
    ]);
    for (status, message) in [
        (400, "messages: field required"),
        (401, "invalid api key"),
        (402, "Insufficient Balance"),
        (403, "您的套餐额度已用完"),
        (404, "Model not found"),
        (429, "slow down"),
        (500, "Internal server error"),
        (502, "bad gateway"),
        (503, "overloaded"),
        (529, "overloaded"),
    ] {
        let g = target.launch(providers.clone(), None, false).await;
        let request = || g.post(CHAT, &Chat.input("plan/m1", false).to_string());
        let problem = reply(
            status,
            "application/json",
            json!({"error":{"message":message}}).to_string(),
        );
        if status == 400 {
            let (call, r) = up.exchange(request(), problem).await;
            assert_eq!(call.headers["authorization"], "Bearer primary");
            assert_eq!(r.status(), 400);
            assert!(r.text().await.unwrap().contains(message));
        } else {
            let (calls, r) = up.sequence(request(), [problem, Chat.mock(false)]).await;
            for (call, auth, model) in [
                (&calls[0], "Bearer primary", "m1"),
                (&calls[1], "Bearer backup", "m2"),
            ] {
                assert_eq!(call.headers["authorization"], auth);
                assert_eq!(
                    serde_json::from_slice::<Value>(&call.body).unwrap()["model"],
                    model
                );
            }
            assert_eq!(r.status(), 200);
            assert_eq!(r.json::<Value>().await.unwrap()["model"], "plan/m1");
            if status == 429 {
                let (call, r) = up.exchange(request(), Chat.mock(false)).await;
                assert_eq!(r.status(), 200);
                assert_eq!(call.headers["authorization"], "Bearer backup");
                cases.record("rested primary bypassed on follow-up".into());
            }
        }
        up.assert_idle();
        cases.record(format!("fallback policy for {status}"));
    }
}

async fn headers(target: &Target, up: &mut Upstream, cases: &mut Cases) {
    let g = target.launch(catalog(&up.url), None, false).await;
    let refusal = reply(
        401,
        "application/json",
        r#"{"error":{"type":"authentication_error","message":"鉴权 header， x-api-key 和 Authorization 不可以同时存在"}}"#,
    );
    let request = g.post(
        "/v1/messages",
        &Anthropic.input(Anthropic.model(), false).to_string(),
    );
    let (calls, r) = up.sequence(request, [refusal, Anthropic.mock(false)]).await;
    assert_eq!(r.status(), 200);
    assert_eq!(
        calls[0].headers["authorization"],
        "Bearer provider-anthropic"
    );
    assert_eq!(calls[0].headers["x-api-key"], "provider-anthropic");
    assert!(!calls[1].headers.contains_key("authorization"));
    assert_eq!(calls[1].headers["x-api-key"], "provider-anthropic");
    assert_eq!(calls[0].body, calls[1].body);
    cases.record("dual-header relay retries with just x-api-key".into());
    let request = g.post(CHAT, &Chat.input(Anthropic.model(), false).to_string());
    let (call, r) = up.exchange(request, Anthropic.mock(true)).await;
    assert_eq!(r.status(), 200);
    assert_eq!(call.headers["x-api-key"], "provider-anthropic");
    assert!(!call.headers.contains_key("authorization"));
    up.assert_idle();
    cases.record("learned header applies across protocols".into());
}
