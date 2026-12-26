use super::*;
use moepie_gateway::trace::Failure;
use moepie_protocol::signature::{SKIP, signed_id};

const SEARCH: &str = "tool-search-tool-2025-10-19";
const ADVANCED: &str = "advanced-tool-use-2025-11-20";

pub(super) fn providers(case: &str, ps: &mut [ProviderSettings], base: &str) {
    if case == "net-proxy" {
        ps[0].proxy = Some(base.into());
    }
    if case == "vn-ua" {
        ps[0].options.pass_user_agent = true;
    }
    if case.starts_with("vn-beta") {
        ps[0].headers.insert(
            "anthropic-beta".into(),
            format!("{ADVANCED}, from-user, refused"),
        );
    }
}
pub(super) fn fixture(case: &str, attempt: usize) -> Option<Response> {
    match (case, attempt) {
        ("vn-beta" | "vn-beta-cross", 1) => Some(reply((
            400,
            "Unexpected value(s) `refused` for the `anthropic-beta` header",
        ))),
        ("vn-beta" | "vn-ua", _) => vertex_native::fixture("vn-claude", false),
        ("vn-beta-cross", _) => vertex_native::fixture("vn-claude-stream", false),
        ("vn-chain", 1) => Some(reply((400, "Invalid thought signature"))),
        ("vn-chain", 2) => Some(reply((
            400,
            "tool_choice type tool and any are not supported",
        ))),
        _ => None,
    }
}
async fn failed_transport(case: &'static str, expected: Failure) {
    let a = AccountRig::new(CHATGPT, case).await;
    let r = &a.rig;
    let res = r
        .post(
            "/v1/responses",
            json!({"model":"a/m","input":"hello","stream":true}),
        )
        .await;
    let status = res.status();
    let text = res.text().await.unwrap();
    assert_eq!(status, 200, "{text}");
    assert!(text.contains("response.completed"), "{text}");
    let urls = a.network.urls.lock().unwrap().clone();
    assert!(
        urls[0].starts_with("upgrade https://chatgpt.com/"),
        "{urls:?}"
    );
    assert!(urls[1].starts_with("https://chatgpt.com/"), "{urls:?}");
    assert_eq!(
        a.network.proxies.lock().unwrap()[0].is_some(),
        case == "net-proxy"
    );
    let trace = cases::route(r);
    assert_eq!(trace.tries.len(), 2, "{trace:?}");
    assert_eq!(trace.tries[0].result.fail, Some(expected));
    assert!(!trace.tries[0].result.rested);
    assert_eq!(*a.network.seats.lock().unwrap(), ["first", "next"]);
    r.gateway.services().with(|outages, _| {
        let lane = moepie_core::outage::Target {
            key: "a@first",
            model: "m",
            ..Default::default()
        };
        assert!(outages.active(lane, SystemClock.now()).is_none());
    });
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}
#[tokio::test]
async fn proxy_does_not_rest_codex() {
    failed_transport("net-proxy", Failure::Transport).await;
}
#[tokio::test]
async fn offline_does_not_rest_codex() {
    failed_transport("net-offline", Failure::Offline).await;
}

async fn betas(case: &'static str, path: &str) {
    let a = AccountRig::new(VERTEX, case).await;
    let r = &a.rig;
    for _ in 0..2 {
        let mut body = request("a/claude-test");
        body["max_tokens"] = 128.into();
        let res = r
            .client
            .post(format!("{}{path}", r.url))
            .header("user-agent", "claude-cli/1")
            .header("anthropic-version", "fixture-version")
            .header(
                "anthropic-beta",
                format!("oauth-login, {ADVANCED}, keep, keep"),
            )
            .header(
                "anthropic-beta",
                format!("{SEARCH}, redact-thinking-2026-02-12"),
            )
            .header("x-stainless-lang", "ts")
            .header("x-app", "cli")
            .header("x-claude-code-test", "marker")
            .header("anthropic-api-key", "private")
            .header("x-stainless-api-key", "private")
            .header("x-claude-code-authorization", "private")
            .header("x-api-key", "private")
            .header("x-goog-api-key", "private")
            .header("authorization", "Bearer private")
            .header("x-other", "ignore")
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = res.status();
        let text = res.text().await.unwrap();
        assert_eq!(status, 200, "{text}");
    }
    let headers = a.network.sent.lock().unwrap().clone();
    assert_eq!(headers.len(), 3);
    for (i, h) in headers.iter().enumerate() {
        let refused = if i == 0 { ",refused" } else { "" };
        assert_eq!(
            h["anthropic-beta"],
            format!("{SEARCH},keep,redact-thinking-2026-02-12,from-user{refused}")
        );
        assert_eq!(h.get_all("anthropic-beta").iter().count(), 1);
        assert_eq!(h["anthropic-version"], "fixture-version");
        assert_eq!(h["x-stainless-lang"], "ts");
        assert_eq!(h["x-app"], "cli");
        assert_eq!(h["x-claude-code-test"], "marker");
        assert_eq!(h["user-agent"], "claude-cli/1");
        assert_eq!(h["authorization"], "Bearer sk-fake-a");
        for name in [
            "anthropic-api-key",
            "x-stainless-api-key",
            "x-claude-code-authorization",
            "x-api-key",
            "x-goog-api-key",
            "x-other",
        ] {
            assert!(!h.contains_key(name), "{name}");
        }
    }
    r.gateway.services().shutdown().await.unwrap();
    r.idle();
}
#[tokio::test]
async fn native_betas() {
    betas("vn-beta", "/v1/messages").await;
}
#[tokio::test]
async fn translated_betas() {
    betas("vn-beta-cross", CHAT).await;
}
#[tokio::test]
async fn vertex_client_identity_is_scoped() {
    for case in ["vn-claude", "vn-ua"] {
        let a = AccountRig::new(VERTEX, case).await;
        let r = &a.rig;
        for ua in [
            "sdk/1",
            "magpie/2",
            "magpie-router/1",
            "sdk/2 magpie-image/1",
            "",
        ] {
            let res = r
                .client
                .post(format!("{}/v1/messages", r.url))
                .header("user-agent", ua)
                .header("x-stainless-lang", "private")
                .header("anthropic-beta", "oauth-only")
                .json(&request("a/claude-test"))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            res.bytes().await.unwrap();
            let sent = a.network.sent.lock().unwrap();
            let h = sent.last().unwrap();
            if case == "vn-ua" && ua == "sdk/1" {
                assert_eq!(h["user-agent"], ua);
            } else {
                assert!(h["user-agent"].to_str().unwrap().starts_with("magpie/"));
                assert_ne!(h["user-agent"], ua);
            }
            assert_eq!(h["anthropic-version"], "2023-06-01");
            assert!(!h.contains_key("x-stainless-lang"));
            assert!(!h.contains_key("anthropic-beta"));
        }
        r.gateway.services().shutdown().await.unwrap();
        r.idle();
    }
}

#[test]
fn empty_call_signature_is_restored() {
    use moepie_protocol::quirks::vertex::{restore_calls, retry_calls};
    for empty in ["null", "\"\""] {
        let id = signed_id("call_1", "proof", false);
        let original = r#"{"contents":[{"parts":[{"thoughtSignature":EMPTY,"functionCall":{"name":"f","args":{"v":3.1400},"id":"ID"}}]}]}"#;
        let raw = original.replace("ID", &id).replace("EMPTY", empty);
        let body = restore_calls(raw.into_bytes(), |_| None);
        let expected = original
            .replace("ID", "call_1")
            .replace("EMPTY", r#""proof""#);
        assert_eq!(body, expected.as_bytes());
        let retried = retry_calls(&body, 400, "Invalid thought signature").unwrap();
        assert_eq!(retried, expected.replace("proof", SKIP).as_bytes());
    }
}
#[tokio::test]
async fn unforce_keeps_rejected_signature_out() {
    let a = AccountRig::new(VERTEX, "vn-chain").await;
    let id = signed_id("call_1", "bad-proof", false);
    let body = json!({"model":"a/m","messages":[{"role":"user","content":"hi"},
        {"role":"assistant","tool_calls":[{"id":id,"type":"function","function":{"name":"ping","arguments":"{}"}}]},
        {"role":"tool","tool_call_id":id,"content":"ok"}],
        "tools":[{"type":"function","function":{"name":"ping","parameters":{"type":"object"}}}],"tool_choice":"required"});
    let res = a.rig.post(CHAT, body).await;
    let status = res.status();
    let text = res.text().await.unwrap();
    let sent = a.rig.seen.lock().unwrap().clone();
    assert_eq!(status, 200, "{text} {sent:?}");
    assert_eq!(sent.len(), 3);
    for (i, (_, v)) in sent.iter().enumerate() {
        let sig = &v["contents"][1]["parts"][0]["thoughtSignature"];
        assert_eq!(sig, if i == 0 { "bad-proof" } else { SKIP }, "{v}");
        assert_eq!(
            v["toolConfig"]["functionCallingConfig"]["mode"] == "ANY",
            i < 2,
            "{v}"
        );
    }
    a.settled().await;
}
