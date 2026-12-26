//! Same-wire Vertex requests retain SDK fields and use the actual HTTP method suffix.
use super::*;
use moepie_core::access::Edit;

const WHOLE: &str = "/v1beta/models/a/m:generateContent";
const STREAM: &str = "/v1beta/models/a/m:streamGenerateContent";

pub(super) fn fixture(case: &str, first: bool) -> Option<Response> {
    if !case.starts_with("vn-") {
        return None;
    }
    let answer = json!({
        "modelVersion":"dated-v1", "opaqueReply":"kept",
        "candidates":[{"index":0,"content":{"role":"model","parts":[{"text":"ok"}]},"finishReason":"MAX_TOKENS"}],
        "usageMetadata":{"promptTokenCount":8,"candidatesTokenCount":2,"totalTokenCount":10}
    });
    Some(match case {
        "vn-stream" => ([("content-type","text/event-stream")],format!("data: {answer}\n\n")).into_response(),
        "vn-level" if first => reply((400, "Thinking level MINIMAL is not supported")),
        "vn-bad" if first => reply((400, "Invalid thought signature")),
        "vn-bad" | "vn-whole" | "vn-level" | "vn-tail" => axum::Json(answer).into_response(),
        "vn-claude" => axum::Json(json!({"id":"msg_a","type":"message","model":"dated-v1","role":"assistant","content":[{"type":"text","text":"ok"}],"stop_reason":"end_turn","usage":{"input_tokens":8,"output_tokens":2},"opaqueReply":"kept"})).into_response(),
        "vn-claude-stream" => reply(continuing::FINISH),
        "vn-chat" => reply(OK),
        "vn-chat-stream" => reply((200,"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")),
        _ => return None,
    })
}
fn gemini() -> Value {
    json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}],
        "safetySettings":[{"category":"HARM_CATEGORY_HARASSMENT","threshold":"BLOCK_NONE"}],
        "generationConfig":{"topK":17,"responseSchema":{"type":"OBJECT","properties":{"raw_key":{"type":"STRING"}}},"thinkingConfig":{"thinkingBudget":0}},"opaqueRequest":"kept"})
}
#[tokio::test]
async fn gemini_whole_and_stream_keep_native_fields_and_account_before_masking() {
    for (case, path, suffix, restricted) in [
        ("vn-whole", WHOLE, ":generateContent", false),
        ("vn-whole", WHOLE, ":generateContent", true),
        ("vn-stream", STREAM, ":streamGenerateContent?alt=sse", false),
    ] {
        let mut a = AccountRig::new(VERTEX, case).await;
        let r = &mut a.rig;
        if restricted {
            r.restricted([Edit::Models(vec!["a/m".into()])]).await;
        }
        let response = r
            .client
            .post(format!("{}{path}", r.url))
            .header("x-magpie-response-model", "vendor")
            .json(&gemini())
            .send()
            .await
            .unwrap();
        let status = response.status();
        let hidden = !response.headers().contains_key("x-magpie-provider");
        let text = response.text().await.unwrap();
        assert_eq!(status, 200, "{text}");
        assert_eq!(
            a.network.urls.lock().unwrap()[0],
            format!(
                "https://aiplatform.googleapis.com/v1/projects/fixture/locations/global/publishers/google/models/m{suffix}"
            )
        );
        assert_eq!(r.seen.lock().unwrap()[0].1, gemini());
        assert_eq!(text.contains("data:"), path == STREAM, "{text}");
        assert!(
            text.contains("opaqueReply") && text.contains("MAX_TOKENS"),
            "{text}"
        );
        assert_eq!(hidden, restricted);
        assert_eq!(text.contains("dated-v1"), !restricted, "{text}");
        if restricted {
            assert_eq!(
                serde_json::from_str::<Value>(&text).unwrap()["modelVersion"],
                "a/m"
            );
        }
        assert_eq!(cases::route(r).result.served, "dated-v1");
        a.settled().await;
    }
}
#[test]
fn referenced_signature_keeps_explicit_proof_and_raw_arguments() {
    use moepie_protocol::{
        quirks::vertex::{restore_calls, retry_calls},
        signature::{SKIP, signed_id},
    };
    let id = signed_id("call_2", "stored", true);
    let raw = r#"{"contents":[{"parts":[{"functionCall":{"id":"ID","args":{"x":1.2300e-30}},"thoughtSignature":"explicit"},{"functionResponse":{"id":"ID"}}]}]}"#.replace("ID", &id);
    let mut lookups = 0;
    let restored = restore_calls(raw.as_bytes().to_vec(), |_| {
        lookups += 1;
        Some("stored".into())
    });
    assert_eq!(lookups, 1);
    assert_eq!(restored, raw.replace(&id, "call_2").as_bytes());
    assert_eq!(
        restore_calls(raw.as_bytes().to_vec(), |_| None),
        raw.as_bytes()
    );
    let msg = "Invalid thought signature";
    assert!(retry_calls(&restored, 403, msg).is_none());
    assert!(retry_calls(&restored, 400, "other").is_none());
    let retried = retry_calls(&restored, 400, msg).unwrap();
    assert_eq!(
        retried,
        raw.replace(&id, "call_2")
            .replace("explicit", SKIP)
            .as_bytes()
    );
    assert!(retry_calls(&retried, 400, msg).is_none());
}

#[tokio::test]
async fn translated_requests_still_stream_each_upstream_api() {
    for (case, model, suffix, field) in [
        (
            "vn-stream",
            "a/m",
            ":streamGenerateContent?alt=sse",
            "contents",
        ),
        (
            "vn-claude-stream",
            "a/claude-test",
            ":streamRawPredict",
            "messages",
        ),
        (
            "vn-chat-stream",
            "a/partner/test",
            "/endpoints/openapi/chat/completions",
            "messages",
        ),
    ] {
        let a = AccountRig::new(VERTEX, case).await;
        let res = a
            .rig
            .post(
                "/v1/responses",
                json!({"model":model,"input":"hi","stream":false}),
            )
            .await;
        let status = res.status();
        let text = res.text().await.unwrap();
        assert_eq!(status, 200, "{model} {text}");
        assert!(a.network.urls.lock().unwrap()[0].ends_with(suffix));
        let v = a.rig.seen.lock().unwrap()[0].1.clone();
        assert!(v[field].is_array() && v.get("input").is_none(), "{v}");
        if field == "messages" {
            assert_eq!(v["stream"], true);
        }
        assert!(serde_json::from_str::<Value>(&text).unwrap()["output"].is_array());
        a.rig.gateway.services().shutdown().await.unwrap();
        a.rig.idle();
    }
}

#[tokio::test]
async fn fixed_effort_overrides_only_the_thinking_settings() {
    let a = AccountRig::new(VERTEX, "vn-whole").await;
    let mut expected = gemini();
    let result = a
        .rig
        .post("/v1beta/models/b/m:high:generateContent", expected.clone())
        .await;
    assert_eq!(result.status(), 200);
    result.bytes().await.unwrap();
    expected["generationConfig"]["thinkingConfig"] = json!({"thinkingLevel":"high"});
    assert_eq!(a.rig.seen.lock().unwrap()[0].1, expected);
    a.settled().await;
}

#[tokio::test]
async fn gemini_tail_moves_results_but_not_calls() {
    for (part, role) in [
        (json!({"text":"partial"}), "user"),
        (
            json!({"functionResponse":{"name":"f","response":{"x":1}}}),
            "user",
        ),
        (json!({"functionCall":{"name":"f","args":{}}}), "model"),
    ] {
        let a = AccountRig::new(VERTEX, "vn-tail").await;
        let mut v = gemini();
        v["contents"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"model","parts":[part]}));
        let result = a.rig.post(WHOLE, v).await;
        assert_eq!(result.status(), 200);
        result.bytes().await.unwrap();
        let sent = a.rig.seen.lock().unwrap()[0].1.clone();
        let tail = sent["contents"].as_array().unwrap().last().unwrap();
        assert_eq!(tail["role"], role, "{sent}");
        if part.get("text").is_some() {
            assert_eq!(tail["parts"][0]["text"], "Continue.");
        } else {
            assert_eq!(tail["parts"][0], part);
        }
        assert_eq!(sent["opaqueRequest"], "kept");
        a.settled().await;
    }
}
#[tokio::test]
async fn gemini_retry_changes_only_the_rejected_call_signature() {
    let a = AccountRig::new(VERTEX, "vn-bad").await;
    let mut v = gemini();
    let id = moepie_protocol::signature::signed_id("call_1", "fixture-sig", false);
    v["contents"].as_array_mut().unwrap().extend([
        json!({"role":"model","parts":[{"text":"plan","thoughtSignature":"text-sig"},{"functionCall":{"id":id,"name":"f","args":{"id":id}}}]}),
        json!({"role":"user","parts":[{"functionResponse":{"id":id,"name":"f","response":{"id":id}}}]}),
    ]);
    let res = a.rig.post(WHOLE, v.clone()).await;
    assert_eq!(res.status(), 200);
    res.bytes().await.unwrap();
    let sent = a.rig.seen.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    v["contents"][1]["parts"][1]["functionCall"]["id"] = "call_1".into();
    v["contents"][2]["parts"][0]["functionResponse"]["id"] = "call_1".into();
    v["contents"][1]["parts"][1]["thoughtSignature"] = moepie_protocol::signature::SKIP.into();
    assert_eq!(sent[1].1, v);
    v["contents"][1]["parts"][1]["thoughtSignature"] = "fixture-sig".into();
    assert_eq!(sent[0].1, v);
    a.settled().await;
}
#[tokio::test]
async fn gemini_refused_level_preserves_schema_and_safety() {
    let a = AccountRig::new(VERTEX, "vn-level").await;
    let mut v = gemini();
    v["generationConfig"]["thinkingConfig"] = json!({"thinkingLevel":"minimal"});
    let res = a.rig.post(WHOLE, v.clone()).await;
    assert_eq!(res.status(), 200, "{}", res.text().await.unwrap());
    res.bytes().await.unwrap();
    let sent = a.rig.seen.lock().unwrap().clone();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].1, v);
    v["generationConfig"]["thinkingConfig"]["thinkingLevel"] = "low".into();
    assert_eq!(sent[1].1, v);
    a.settled().await;
}
#[tokio::test]
async fn claude_keeps_messages_and_uses_publisher_path() {
    for (case, stream, verb) in [
        ("vn-claude", false, "rawPredict"),
        ("vn-claude-stream", true, "streamRawPredict"),
    ] {
        let a = AccountRig::new(VERTEX, case).await;
        let mut body = request("a/claude-test");
        body["max_tokens"] = 2048.into();
        body["stream"] = stream.into();
        body["custom_field"] = json!({"count":42});
        let res = a.rig.post("/v1/messages", body.clone()).await;
        let status = res.status();
        let text = res.text().await.unwrap();
        assert_eq!(status, 200, "{text}");
        assert!(
            a.network.urls.lock().unwrap()[0]
                .ends_with(&format!("/publishers/anthropic/models/claude-test:{verb}"))
        );
        body.as_object_mut().unwrap().remove("model");
        body["anthropic_version"] = "vertex-2023-10-16".into();
        assert_eq!(a.rig.seen.lock().unwrap()[0].1, body);
        if stream {
            assert!(text.contains("message_stop"));
            a.rig.gateway.services().shutdown().await.unwrap();
        } else {
            assert!(text.contains("opaqueReply"));
            a.settled().await;
        }
    }
}
#[tokio::test]
async fn partner_keeps_chat_options_and_strips_provider_prefix() {
    for (case, stream) in [("vn-chat", false), ("vn-chat-stream", true)] {
        let a = AccountRig::new(VERTEX, case).await;
        let mut body = request("a/partner/test");
        body["stream"] = stream.into();
        body["extra_body"] = json!({"partner_setting":42});
        let signed = moepie_protocol::signature::signed_id("call_3", "from-gemini", false);
        body["messages"].as_array_mut().unwrap().extend([
            json!({"role":"assistant","tool_calls":[{"id":signed,"type":"function","function":{"name":"f","arguments":"{}"}}]}),
            json!({"role":"tool","tool_call_id":signed,"content":"ok"}),
        ]);
        let res = a.rig.post(CHAT, body.clone()).await;
        let status = res.status();
        let text = res.text().await.unwrap();
        assert_eq!(status, 200, "{text}");
        assert!(a.network.urls.lock().unwrap()[0].ends_with("/endpoints/openapi/chat/completions"));
        body["model"] = "partner/test".into();
        body["messages"][1]["tool_calls"][0]["id"] = "call_3".into();
        body["messages"][2]["tool_call_id"] = "call_3".into();
        assert_eq!(a.rig.seen.lock().unwrap()[0].1, body);
        if stream {
            assert!(text.contains("[DONE]"));
            a.rig.gateway.services().shutdown().await.unwrap();
        } else {
            a.settled().await;
        }
    }
}
