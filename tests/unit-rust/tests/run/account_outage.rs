use super::*;
use moepie_core::outage::{By, Reason, Scope, Target};

pub(super) fn fixture(case: &str, first: bool) -> Option<Response> {
    if !first && case != "no_route" {
        return None;
    }
    Some(match case {
        "prompt" => reply((429, "Resource has been exhausted. Check quota.")),
        "suspended" => reply((
            403,
            "disabled in this account for violation of Terms of Service",
        )),
        "missing" => reply((404, "NOT_FOUND")),
        "third_party" => reply((429, "Third-party quota reached")),
        "no_route" => reply((400, "unsupported_input_item")),
        "native_seal" => reply((
            200,
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"invalid_encrypted_content\",\"message\":\"The encrypted content could not be verified.\",\"status\":400}}}\n\n",
        )),
        "native_limit" => reply((
            200,
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"maximum context length exceeded\",\"status\":400}}}\n\n",
        )),
        "native_quota" => reply((
            200,
            "data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"rate_limit_exceeded\",\"message\":\"too many requests\",\"status\":429}}}\n\n",
        )),
        _ => return None,
    })
}

#[tokio::test]
async fn antigravity_prompt_is_not_account_exhaustion() {
    let a = AccountRig::new("antigravity", "prompt").await;
    let r = &a.rig;
    let input = json!({"model":"a/m", "messages":[{"role":"system","content":"You are Hermes Agent"},{"role":"user","content":"hi"}]});
    let reply = r.post(CHAT, input).await;
    assert_eq!(reply.status(), 200);
    reply.bytes().await.unwrap();
    let route = super::super::cases::route(r);
    assert_eq!(route.tries[0].result.status, 429);
    assert!(!route.tries[0].result.rested);
    assert_eq!(r.keys(), ["sk-fake-first", "sk-fake-next"]);
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn google_account_cooldown_scope() {
    for (kind, case, reason, scope) in [
        ("gemini", "suspended", Reason::Restricted, Scope::Account),
        ("gemini", "missing", Reason::Unserved, Scope::Model),
        ("antigravity", "third_party", Reason::Quota, Scope::Model),
    ] {
        let a = AccountRig::new(kind, case).await;
        let r = &a.rig;
        let response = r.post(CHAT, request("a/m")).await;
        let now = r.gateway.services().clock.now();
        r.gateway.services().with(|table, _| {
            let lane = Target {
                key: "a@first",
                model: "m",
                ..Default::default()
            };
            let rest = table
                .active(lane, now)
                .unwrap_or_else(|| panic!("{case}: {} {:?}", response.status(), r.keys()));
            assert_eq!((rest.reason, rest.scope()), (reason, scope), "{case}");
            if case == "suspended" {
                assert_eq!(rest.by, By::Disabled);
            }
        });
        r.gateway.services().shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn codex_account_keeps_thread_effort_updates() {
    thread("thread").await;
}

pub(super) async fn thread(case: &'static str) {
    let a = AccountRig::new(CHATGPT, case).await;
    let r = &a.rig;
    let mut input = vec![];
    for level in ["high", "low"] {
        input.push(json!({"role":"user","content":level}));
        let body = json!({"model":"a/gpt-6","input":input,"reasoning":{"effort":level},"prompt_cache_key":"thread"});
        let response = r.post("/v1/responses", body).await;
        assert_eq!(response.status(), 200);
        response.bytes().await.unwrap();
    }
    let second = r.seen.lock().unwrap()[1].1.clone();
    assert_eq!(second["reasoning"]["effort"], "high", "{second}");
    assert!(
        second["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["type"] == "configuration_update" && i["reasoning"]["effort"] == "low")
    );
    r.gateway.services().shutdown().await.unwrap();
}

#[tokio::test]
async fn login_timeout_is_not_a_slow_first_token() {
    let a = AccountRig::new(CHATGPT, "timeout").await;
    let r = &a.rig;
    let mut body = request("a/m");
    body["stream"] = true.into();
    let response = r.post(CHAT, body).await;
    assert_eq!(response.status(), 200);
    response.bytes().await.unwrap();
    assert_eq!(r.keys(), ["sk-fake-next"]);
    let trace = super::super::cases::route(r);
    let first = &trace.tries[0].result;
    assert!(
        !matches!(first.fail, Some(moepie_gateway::trace::Failure::Slow)),
        "{first:?}"
    );
    assert_eq!(first.status, 502);
    r.gateway.services().shutdown().await.unwrap();
}
