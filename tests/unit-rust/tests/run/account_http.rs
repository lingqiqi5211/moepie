//! The host supplies normal HTTP endpoints for these logins.
use super::*;
use moepie_core::outage::{By, Reason, Scope, Target};

pub(super) fn fixture(case: &str, first: bool) -> Option<Response> {
    if !case.starts_with("http-") {
        return None;
    }
    if case == "http-thread" {
        return Some(reply((200, ANSWER)));
    }
    if !first {
        return Some(reply(OK));
    }
    Some(reply(match case {
        "http-revoked" => (403, "OAuth token revoked"),
        "http-org" => (403, "This organization has been disabled"),
        "http-copilot" => (402, "payment required"),
        "http-workbuddy" => (403, r#"{"data":{"code":11140}}"#),
        "http-grok" => (402, "Grok Build usage balance exhausted"),
        "http-google" => (
            403,
            "disabled in this account for violation of Terms of Service",
        ),
        _ => return None,
    }))
}

async fn failure(agent: &'static str, case: &'static str, reason: Reason) {
    let a = AccountRig::new(agent, case).await;
    let r = &a.rig;
    let services = r.gateway.services();
    let start = services.clock.now();
    let res = r.post(CHAT, request("a/m")).await;
    let status = res.status();
    let reply = res.text().await.unwrap();
    let now = services.clock.now();
    services.with(|table, _| {
        let lane = Target {
            key: "a@first",
            model: "m",
            ..Default::default()
        };
        if reason == Reason::Auth {
            // Waiting cannot restore a revoked login. Switch without a timed rest.
            assert!(table.active(lane, now).is_none());
            return;
        }
        let rest = table
            .active(lane, now)
            .unwrap_or_else(|| panic!("{case} {status} {reply} {:?}", r.keys()));
        assert_eq!(
            (rest.reason, rest.scope()),
            (reason, Scope::Account),
            "{case}"
        );
        if agent == "copilot" {
            assert_eq!((rest.by, rest.failures), (By::Quota, 1));
            let delay = Duration::from_secs(900);
            assert!((start + delay..=now + delay).contains(&rest.until));
        }
    });
    assert_eq!(status, 200, "{case} {reply}");
    assert_eq!(r.keys(), ["a1", "a2"]);
    services.shutdown().await.unwrap();
}

#[tokio::test]
async fn http_codex_thread() {
    super::outage::thread("http-thread").await;
}

#[tokio::test]
async fn ordinary_key_keeps_credit_failure() {
    let a = AccountRig::new("grok", "http-grok").await;
    let r = &a.rig;
    let res = r.post(CHAT, request("b/m")).await;
    assert_eq!(res.status(), 402);
    let services = r.gateway.services();
    let key = &r.frame.generation.providers.get("b").unwrap().keys[0].id;
    services.with(|table, _| {
        let lane = Target {
            key: &format!("b#{key}"),
            model: "m",
            ..Default::default()
        };
        assert_eq!(
            table.active(lane, services.clock.now()).unwrap().reason,
            Reason::Credit
        );
    });
    services.shutdown().await.unwrap();
}

#[tokio::test]
async fn revoked_claude_login() {
    failure("claude", "http-revoked", Reason::Auth).await;
}
#[tokio::test]
async fn disabled_claude_organization() {
    failure("claude", "http-org", Reason::Restricted).await;
}
#[tokio::test]
async fn copilot_starts_progressive_quota_rest() {
    failure("copilot", "http-copilot", Reason::Quota).await;
}
#[tokio::test]
async fn workbuddy_disabled_code() {
    failure("workbuddy", "http-workbuddy", Reason::Restricted).await;
}
#[tokio::test]
async fn grok_balance_is_quota() {
    failure("grok", "http-grok", Reason::Quota).await;
}
#[tokio::test]
async fn google_logins_over_http() {
    for agent in ["antigravity", "gemini"] {
        failure(agent, "http-google", Reason::Restricted).await;
    }
}
