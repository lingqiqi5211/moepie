use super::*;

const DATED: Step = (
    200,
    r#"{"model":"m-20261017","choices":[{"message":{"role":"assistant","content":"hi","model":"tool-owned"},"finish_reason":"stop"}]}"#,
);
const STREAM: Step = (
    200,
    "data: {\"model\":\"m-20261017\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\r\n\r\ndata: {\"model\":\"m-20261017\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
);

#[tokio::test]
async fn member_headers_follow_the_answering_lane() {
    let r = Rig::new(&[PROMPT, DATED]).await;
    let reply = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .header("x-magpie-response-model", " MeMbEr ")
        .json(&request("team"))
        .send()
        .await
        .unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["x-magpie-provider"], "b");
    assert_eq!(reply.headers()["x-magpie-model"], "b/m");
    let json = reply.json::<Value>().await.unwrap();
    assert_eq!(json["model"], "b/m");
    assert_eq!(json["choices"][0]["message"]["model"], "tool-owned");
    assert_eq!(r.keys(), ["a1", "b1"]);
}

#[tokio::test]
async fn actual_vendor_name_is_recorded_before_public_naming() {
    for (step, style, asked, want) in [
        (DATED, "vendor", "team", "m-20261017"),
        (DATED, "", "m", "m-20261017"),
        (DATED, "", "team", "team"),
        (STREAM, "vendor", "team", "m-20261017"),
        (STREAM, "member", "team", "a/m"),
    ] {
        let r = Rig::configured(&[step], |_| {}, true).await;
        let mut body = request(asked);
        body["stream"] = (step == STREAM).into();
        let reply = r
            .client
            .post(format!("{}{CHAT}", r.url))
            .header("x-magpie-response-model", style)
            .json(&body)
            .send()
            .await
            .unwrap();
        let text = reply.text().await.unwrap();
        assert_eq!(
            text.matches(&format!("\"model\":\"{want}\"")).count(),
            if step == STREAM { 2 } else { 1 },
            "{text}"
        );
        assert_eq!(cases::route(&r).result.served, "m-20261017");
        r.gateway.services().shutdown().await.unwrap();
        let db = SqliteLedger::open(r.home.home()).unwrap();
        let row = db.request(1).unwrap().unwrap().record;
        assert_eq!(row.served, "m-20261017");
        assert_eq!(row.upstream, "m");
        assert_eq!(row.model, "m");
        db.close().unwrap();
    }
}

#[tokio::test]
async fn translated_member_setting_has_client_exemptions_and_explicit_overrides() {
    for (agent, style, want) in [
        ("api", "", "a/m"),
        ("codex", "", "team"),
        ("claude", "member", "a/m"),
        ("claude-desktop", "", "team"),
        ("api", "vendor", "m-20261017"),
    ] {
        let r = Rig::custom(&[DATED], |_| {}, false, |s| s.member_model = true).await;
        let reply = r
            .client
            .post(format!("{}/v1/responses", r.url))
            .header("user-agent", format!("{agent}/1"))
            .header("x-magpie-response-model", style)
            .json(&json!({"model":"team","input":"hi"}))
            .send()
            .await
            .unwrap();
        let body = reply.json::<Value>().await.unwrap();
        assert_eq!(body["model"], want, "{agent} {style} {body}");
        assert_eq!(cases::route(&r).result.served, "m-20261017");
    }
}

#[tokio::test]
async fn native_names_use_protocol_fields_and_ignore_tool_models() {
    let cases = [
        (
            "/v1/messages",
            json!({"model":"team","max_tokens":40,"messages":[{"role":"user","content":"hi"}]}),
            r#"{"type":"message","model":"actual","role":"assistant","content":[{"type":"text","text":"hi"}],"stop_reason":"end_turn"}"#,
            "model",
        ),
        (
            "/v1/responses",
            json!({"model":"team","input":"hi"}),
            r#"{"id":"resp_12","model":"actual","status":"completed","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"hi"}]}]}"#,
            "model",
        ),
        (
            "/v1beta/models/team:generateContent",
            json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}),
            r#"{"modelVersion":"actual","candidates":[{"content":{"role":"model","parts":[{"text":"hi"}]},"finishReason":"STOP"}]}"#,
            "modelVersion",
        ),
    ];
    for (path, body, answer, field) in cases {
        for (style, name) in [("", "team"), ("vendor", "actual"), ("member", "a/m")] {
            let r = Rig::configured(
                &[(200, answer)],
                |p| {
                    let e = &mut p[0].endpoints;
                    let url = e.chat.take();
                    match path {
                        "/v1/messages" => e.anthropic = url,
                        "/v1/responses" => e.responses = url,
                        _ => e.gemini = url,
                    }
                },
                false,
            )
            .await;
            let reply = r
                .client
                .post(format!("{}{path}", r.url))
                .header("x-magpie-response-model", style)
                .json(&body)
                .send()
                .await
                .unwrap();
            let v = reply.json::<Value>().await.unwrap();
            assert_eq!(v[field], name, "{path} {style} {v}");
            assert_eq!(cases::route(&r).result.served, "actual");
        }
    }
}

#[tokio::test]
async fn wrapped_google_native_hides_both_versions() {
    use moepie_core::access::Edit;
    const JSON: &str = r#"{"modelVersion":"outer-real","response":{"modelVersion":"inner-real","candidates":[{"content":{"role":"model","parts":[{"text":"hi"}]},"finishReason":"STOP"}],"extra":1.2300}}"#;
    for (path, answer) in [
        ("generateContent", JSON),
        (
            "streamGenerateContent?alt=sse",
            concat!(
                "data: ",
                r#"{"response":{"modelVersion":"inner-real","candidates":[{"content":{"role":"model","parts":[{"text":"hi"}]},"finishReason":"STOP"}],"extra":1.2300},"modelVersion":"outer-real"}"#,
                "\n\n"
            ),
        ),
    ] {
        for (restricted, mode, expected) in [
            (true, "vendor", "a/m"),
            (false, "vendor", ""),
            (false, "member", "a/m"),
        ] {
            let mut r = Rig::configured(
                &[(200, answer)],
                |p| {
                    p[0].keys.truncate(1);
                    p[0].endpoints.gemini = p[0].endpoints.chat.take();
                },
                false,
            )
            .await;
            if restricted {
                r.restricted([Edit::Models(vec!["a/m".into()])]).await;
            }
            let response = r
                .client
                .post(format!("{}/v1beta/models/a/m:{path}", r.url))
                .header("x-magpie-response-model", mode)
                .json(&json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), 200);
            let text = response.text().await.unwrap();
            assert_eq!(r.keys(), ["a1"]);
            if path == "generateContent" {
                // The gateway collects this path through the cross-protocol encoder.
                let body: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(
                    body["modelVersion"],
                    if expected.is_empty() {
                        "inner-real"
                    } else {
                        expected
                    },
                    "{text}"
                );
            } else {
                let want = if expected.is_empty() {
                    answer.to_owned()
                } else {
                    answer
                        .replace("inner-real", expected)
                        .replace("outer-real", expected)
                };
                assert_eq!(text, want, "{path} {mode} restricted={restricted}");
            }
            assert_eq!(cases::route(&r).result.served, "inner-real");
        }
    }
}

#[test]
fn wrapped_google_whole_replaces_only_model_fields() {
    use moepie_protocol::reply::Gemini;
    for data in [
        r#"{"response":{"modelVersion":"secret","extra":1.2300,"tool":{"modelVersion":"owned"}}}"#,
        r#"{"modelVersion":"secret-top","response":{"modelVersion":"secret"}}"#,
        r#"{"response":{"modelVersion":"secret"},"modelVersion":"secret-top"}"#,
    ] {
        let actual = Gemini::new("public").whole(data.as_bytes()).unwrap();
        let want = data
            .replace("secret-top", "public")
            .replace("secret", "public");
        assert_eq!(actual, want.as_bytes());
    }
}

#[tokio::test]
async fn native_names_preserve_the_vendor_version_in_each_gemini_frame() {
    let stream = concat!(
        "data: {\"modelVersion\":\"first\",\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hi\"}]}}]}\n\n",
        "data: {\"modelVersion\":\"last\",\"candidates\":[{\"finishReason\":\"STOP\"}]}\n\n"
    );
    let r = Rig::configured(
        &[(200, stream)],
        |p| p[0].endpoints.gemini = p[0].endpoints.chat.take(),
        false,
    )
    .await;
    let response = r
        .client
        .post(format!(
            "{}/v1beta/models/team:streamGenerateContent?alt=sse",
            r.url
        ))
        .header("x-magpie-response-model", "vendor")
        .json(&json!({"contents":[{"role":"user","parts":[{"text":"hi"}]}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body = response.text().await.unwrap();
    let versions: Vec<_> = body
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .map(|s| serde_json::from_str::<Value>(s).unwrap()["modelVersion"].clone())
        .collect();
    assert_eq!(versions, ["first", "last"], "{body}");
    assert_eq!(cases::route(&r).result.served, "first");
}

#[tokio::test]
async fn vendor_survives_translation_into_stream_events() {
    let r = Rig::new(&[STREAM]).await;
    let reply = r
        .client
        .post(format!("{}/v1/responses", r.url))
        .header("x-magpie-response-model", "vendor")
        .json(&json!({"model":"team","input":"hi","stream":true}))
        .send()
        .await
        .unwrap();
    let text = reply.text().await.unwrap();
    assert!(text.contains("response.completed"), "{text}");
    assert!(
        text.matches(r#""model":"m-20261017""#).count() >= 2,
        "{text}"
    );
    assert_eq!(cases::route(&r).result.served, "m-20261017");
}

#[tokio::test]
async fn native_responses_keep_vendor_events_when_adding_the_final_phase() {
    let events = concat!(
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"dated-a\"}}\n\n",
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"model\":\"dated-b\",",
        "\"status\":\"completed\",\"output\":[{\"type\":\"message\",\"role\":\"assistant\",",
        "\"content\":[{\"type\":\"output_text\",\"text\":\"hi\"}]}]}}\n\n"
    );
    for (style, created, completed) in [("vendor", "dated-a", "dated-b"), ("member", "a/m", "a/m")]
    {
        let r = Rig::configured(
            &[(200, events)],
            |p| p[0].endpoints.responses = p[0].endpoints.chat.take(),
            false,
        )
        .await;
        let reply = r
            .client
            .post(format!("{}/v1/responses", r.url))
            .header("x-magpie-response-model", style)
            .json(&json!({"model":"team","input":"hi","stream":true}))
            .send()
            .await
            .unwrap();
        let text = reply.text().await.unwrap();
        let items: Vec<Value> = text
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .map(|data| serde_json::from_str(data).unwrap())
            .collect();
        assert_eq!(items.len(), 3, "{text}");
        assert_eq!(items[0]["response"]["model"], created);
        assert_eq!(items[2]["response"]["model"], completed);
        assert_eq!(items[2]["response"]["output"][0]["phase"], "final_answer");
        assert_eq!(cases::route(&r).result.served, "dated-a");
    }
}

#[tokio::test]
async fn vendor_keeps_late_and_changing_names_in_native_chat() {
    let late = (
        200,
        "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\ndata: {\"model\":\"dated-a\",\"choices\":[{\"delta\":{\"content\":\"!\"}}]}\n\ndata: {\"model\":\"dated-b\",\"usage\":{\"completion_tokens\":2},\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
    );
    let r = Rig::new(&[late]).await;
    let mut body = request("b/m");
    body["stream"] = true.into();
    let reply = r
        .client
        .post(format!("{}{CHAT}", r.url))
        .header("x-magpie-response-model", "vendor")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(reply.text().await.unwrap(), late.1);
    assert_eq!(cases::route(&r).result.served, "dated-a");
}
