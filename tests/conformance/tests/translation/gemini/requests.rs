//! Exercise the actual Gemini endpoint and inspect the provider's request.
use super::*;

async fn reject(g: &Gateway, up: &mut Upstream, path: &str, body: &str) -> Value {
    tokio::select! {
        v = object(g.post(path,body),400,path) => {
            assert_eq!(v["error"]["status"],"INVALID_ARGUMENT");
            assert_eq!(v["error"]["code"],400);
            v
        }
        _ = up.answer(sse(STOP)) => panic!("invalid request reached the provider"),
    }
}

pub(super) async fn shared(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    for method in ["generateContent", "streamGenerateContent", "countTokens"] {
        let path = format!("/v1beta/models/gen/m:{method}");
        for body in [
            "",
            "null",
            "[]",
            "{\"contents\":",
            "{\"contents\":[]}junk",
            "{\"contents\":[]}{ }",
        ] {
            reject(g, up, &path, body).await;
        }
        cases.record(format!("Gemini malformed body {method}"));
    }
    let path = "/v1beta/models/ch/m:generateContent";
    let mut q = json!({"contents":[{"parts":[{"text":"hi"}]}],"tools":[{"functionDeclarations":[{"name":"known"}]}],"toolConfig":{"functionCallingConfig":{"mode":"ANY","allowedFunctionNames":["other"]}}});
    let v = reject(g, up, path, &q.to_string()).await;
    assert!(v["error"]["message"].as_str().unwrap().contains("callable"));
    cases.record("Gemini required empty allowlist rejected before forwarding".into());
    q["tools"][0] = json!({"googleSearch":{}});
    let (_, reply) = up
        .exchange(
            g.post(path, &q.to_string()),
            sse(format!("{C_HEAD}{C_END}")),
        )
        .await;
    assert_eq!(reply.status(), 200);
    assert!(reply.text().await.unwrap().contains("先到🪶"));
    cases.record("Gemini required search remains callable".into());

    // The reference scans for URL-safe runs of at least 64 bytes.
    let pad = "QUJD".repeat(16);
    let q = r#"{"contents":[{"parts":[{"text":"look"}]},{"role":"model","parts":[{"function_call":{"id":"id","name":"shot","args":{}}}]},{"role":"model","parts":[{"function_response":{"id":"id","response":{"output":"result"},"parts":[{"inline_data":{"mime_type":"image/jpeg","data":"PAD-_8"}}]}}]}]}"#.replace("PAD", &pad);
    let (sent, reply) = up
        .exchange(g.post(path, &q), sse(format!("{C_HEAD}{C_END}")))
        .await;
    assert_eq!(reply.status(), 200);
    assert!(reply.text().await.unwrap().contains("先到🪶"));
    let body: Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(body["messages"][2]["tool_call_id"], "id");
    assert_eq!(
        body["messages"][3]["content"][1]["image_url"]["url"],
        format!("data:image/jpeg;base64,{pad}+/8=")
    );
    cases.record("Gemini tool JPEG reaches Chat from a model result".into());

    let path = "/v1beta/models/gen/gemini-3-pro:generateContent";
    let q = r#"{"contents":[{"parts":[{"text":"hi"}]}],"tools":[{"url_context":{}},{"codeExecution":{}}],"generation_config":{"candidate_count":2,"top_k":40,"seed":42,"presence_penalty":0.5,"frequency_penalty":-0.5,"media_resolution":"MEDIA_RESOLUTION_LOW","response_format":{"text":{}},"response_modalities":["TEXT"],"speech_config":{"voice_config":{"prebuilt_voice_config":{"voice_name":"Aoede"}}}}}"#;
    let wire = r#"{"candidates":[{"content":{"parts":[{"inlineData":{"mimeType":"image/png","data":"draft"},"thought":true},{"text":"photo"},{"inlineData":{"mimeType":"image/png","data":"YQ=="}}]},"finishReason":"STOP"}]}"#;
    let (sent, reply) = up
        .exchange(g.post(path, q), sse(format!("data: {wire}\n\n")))
        .await;
    assert_eq!(
        sent.uri,
        "/v1beta/models/gemini-3-pro:streamGenerateContent?alt=sse"
    );
    let body: Value = serde_json::from_slice(&sent.body).unwrap();
    assert_eq!(
        body["tools"],
        json!([{"urlContext":{}},{"codeExecution":{}}])
    );
    assert_eq!(
        body["generationConfig"],
        json!({"topK":40,"seed":42,"presencePenalty":0.5,"frequencyPenalty":-0.5,"mediaResolution":"MEDIA_RESOLUTION_LOW","responseFormat":{"text":{}},"responseModalities":["TEXT"],"speechConfig":{"voiceConfig":{"prebuiltVoiceConfig":{"voiceName":"Aoede"}}}})
    );
    assert_eq!(reply.status(), 200);
    let answer: Value = reply.json().await.unwrap();
    assert_eq!(
        answer["candidates"][0]["content"]["parts"],
        json!([{"text":"photo"},{"inlineData":{"mimeType":"image/png","data":"YQ=="}}])
    );
    cases.record("Gemini generation options, Google tools and ordered image".into());

    let q = r#"{"contents":[{"parts":[{"text":"go"}]},{"role":"model","parts":[{"functionCall":{"name":"time"},"thoughtSignature":"c2ln"},{"functionCall":{"name":"time"}}]},{"role":"user","parts":[{"functionResponse":{"name":"time","response":{"output":"a"}}},{"functionResponse":{"name":"time","response":{"output":"b"}}}]},{"role":"model","parts":[{"text":"both","thoughtSignature":"text-sig"}]},{"parts":[{"text":"go"}]}]}"#;
    let (sent, reply) = up
        .exchange(g.post(path, q), sse(format!("{HEAD}{STOP}")))
        .await;
    assert_eq!(reply.status(), 200);
    let body: Value = serde_json::from_slice(&sent.body).unwrap();
    let c = &body["contents"];
    assert_eq!(c.as_array().unwrap().len(), 5);
    let calls = &c[1]["parts"];
    assert_eq!(calls[0]["thoughtSignature"], "c2ln");
    assert!(calls[1].get("thoughtSignature").is_none());
    for (i, label) in ["a", "b"].into_iter().enumerate() {
        let result = &c[2]["parts"][i]["functionResponse"];
        assert_eq!(result["response"]["output"], label);
        assert_eq!(result["id"], format!("call_g_{}", i + 1));
        assert_eq!(result["id"], calls[i]["functionCall"]["id"]);
    }
    assert_eq!(
        c[3]["parts"],
        json!([{"text":"both","thoughtSignature":"text-sig"}])
    );
    cases.record("Gemini idless parallel calls and signed text history".into());
}

pub(super) async fn local(g: &Gateway, up: &mut Upstream, cases: &mut Cases) {
    let path = "/v1beta/models/gen/m:streamGenerateContent";
    let q = r#"{ "contents" : [{"parts":[{"text":"weather"}]}], "tools":[{"googleSearch":{}},{"functionDeclarations":[{"name":"weather"}]}], "labels":{"a_b":1.50}, "extra":987654321098765432101 }"#;
    let (sent, reply) = up
        .exchange(g.post(path, q), sse(format!("{HEAD}{STOP}")))
        .await;
    assert_eq!(sent.body, q);
    assert_eq!(reply.status(), 200);
    assert_eq!(frames(&reply.text().await.unwrap()).len(), 2);
    cases.record("Gemini native search and extensions keep exact request bytes".into());
    let wire = Response::builder()
        .status(401)
        .header("content-type", "application/json")
        .body(Body::from(
            r#"{"error":{"message":"bad test-gem-key given"}}"#,
        ))
        .unwrap();
    let (_, reply) = up.exchange(g.post(path, Q), wire).await;
    assert_eq!(reply.status(), 401);
    let v: Value = reply.json().await.unwrap();
    assert_eq!(v["error"]["status"], "UNAUTHENTICATED");
    assert_eq!(v["error"]["message"], "bad [redacted] given");
    cases.record("Gemini credential redaction before stream commitment".into());
}
