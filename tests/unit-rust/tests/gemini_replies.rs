use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol::{self, *},
    reply::{Error, Translation},
};
use serde_json::{Value, json};

fn reply(client: Protocol, stream: bool) -> Translation {
    Translation::new(
        client,
        Gemini,
        ReplyMeta::new("visible", "local", 7),
        stream,
    )
}
const BODY: &str = r#"{"responseId":"rx","candidates":[{"content":{"parts":[{"thought":true,"text":"think","thoughtSignature":"private"},{"thought":true,"inlineData":{"data":"draft"}},{"text":"答","thoughtSignature":"text-signature"},{"inlineData":{"mimeType":"image/png","data":"YQ=="}},{"functionCall":{"name":"default_api._x_7a","id":"c","args":{"z":1.50,"a":9223372036854775808123}},"thoughtSignature":"c2ln"}]},"groundingMetadata":{"webSearchQueries":["a","b"],"groundingChunks":[{"web":{"uri":"https://a.invalid","title":"A"}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":8,"cachedContentTokenCount":3,"candidatesTokenCount":4,"thoughtsTokenCount":2}}"#;

#[test]
fn translated_function_names_strip_only_the_wire_prefix() {
    for (sent, expected) in [
        ("default_api:run", "run"),
        ("default_api.run", "run"),
        ("_x_run", "run"),
        ("default_api:_x_7a", "7a"),
        ("keep_x_run", "keep_x_run"),
    ] {
        let data = json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":sent,"args":{}}}]},"finishReason":"STOP"}]});
        let bytes = reply(Chat, false)
            .whole(data.to_string().as_bytes())
            .unwrap();
        let v: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            v["choices"][0]["message"]["tool_calls"][0]["function"]["name"], expected,
            "{sent}"
        );
    }
}

#[test]
fn images_sources_usage_and_call_ids() {
    for client in [Gemini, Chat, Responses, Messages] {
        let bytes = reply(client, false).whole(BODY.as_bytes()).unwrap();
        let s = String::from_utf8(bytes).unwrap();
        let v: Value = serde_json::from_str(&s).unwrap();
        for keep in [
            "答",
            "think",
            "YQ==",
            "https://a.invalid",
            "7a",
            "1.50",
            "9223372036854775808123",
        ] {
            assert!(s.contains(keep), "{s}");
        }
        assert!(!s.contains("draft") && !s.contains("private"));
        if client != Gemini {
            assert!(s.contains("c__ts4__c2ln") && !s.contains("text-signature"));
        }
        match client {
            Gemini => {
                let p = &v["candidates"][0]["content"]["parts"];
                assert_eq!(p[1]["thoughtSignature"], "text-signature");
                assert_eq!(p[3]["thoughtSignature"], "c2ln");
                assert_eq!(v["usageMetadata"]["totalTokenCount"], 14);
            }
            Chat => {
                assert_eq!(v["id"], "chatcmpl-rx");
                assert_eq!(v["choices"][0]["finish_reason"], "tool_calls");
                assert_eq!(v["usage"]["completion_tokens"], 6);
                assert_eq!(v["usage"]["prompt_tokens_details"]["cached_tokens"], 3);
            }
            Responses => {
                assert_eq!(v["id"], "resp_rx");
                assert_eq!(v["output"][4]["action"]["query"], "a; b");
                assert_eq!(v["usage"]["output_tokens_details"]["reasoning_tokens"], 2);
            }
            Messages => {
                assert_eq!(v["id"], "msg_rx");
                assert_eq!(v["content"][4]["id"], v["content"][5]["tool_use_id"]);
                assert_eq!(v["usage"]["input_tokens"], 5);
                assert_eq!(v["usage"]["output_tokens"], 6);
            }
        }
    }
}

#[test]
fn every_byte_can_be_an_sse_boundary() {
    for client in [Chat, Responses, Messages, Gemini] {
        let wire = format!("data: {BODY}\r\n\r\n");
        let mut r = reply(client, true);
        let mut out = Vec::new();
        for b in wire.as_bytes() {
            r.read(Some(std::slice::from_ref(b)), &mut out).unwrap();
        }
        assert!(String::from_utf8_lossy(&out).contains("答"));
        r.read(None, &mut out).unwrap();
        assert!(r.complete());
        let s = String::from_utf8(out).unwrap();
        for key in [
            "YQ==",
            "https://a.invalid",
            "1.50",
            "9223372036854775808123",
        ] {
            assert!(s.contains(key), "{s}");
        }
        assert!(!s.contains("private") && !s.contains("draft"));
    }
}

#[test]
fn thought_only_usage_and_partial_candidates() {
    for client in [Chat, Messages, Responses, Gemini] {
        for (reason, expected) in [
            ("STOP", Some(Error::Empty)),
            ("", Some(Error::Interrupted)),
            ("MAX_TOKENS", None),
            ("SAFETY", None),
        ] {
            let data = json!({"candidates":[{"content":{"parts":[{"text":"x","thought":true}]},"finishReason":reason}],"usageMetadata":{"promptTokenCount":5}});
            assert_eq!(
                reply(client, false)
                    .whole(data.to_string().as_bytes())
                    .err(),
                expected
            );
        }
        let mut t = reply(client, true);
        let mut buf = Vec::new();
        t.read(Some(b"data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"partial\"}]}}]}\n\ndata: {\"usageMetadata\":{}}\n\n"),&mut buf).unwrap();
        assert!(String::from_utf8_lossy(&buf).contains("partial"));
        assert_eq!(t.read(None, &mut buf), Err(Error::Interrupted));
        assert_eq!(
            reply(client, false).whole(br#"{"usageMetadata":{"promptTokenCount":3}}"#),
            Err(Error::Empty)
        );
    }
}

#[test]
fn media_between_blocks_keeps_indices_and_order() {
    let data=br#"{"candidates":[{"content":{"parts":[{"thought":true,"text":"a"},{"inlineData":{"mimeType":"image/png","data":"AQID"}},{"thought":true,"text":"b"},{"functionCall":{"name":"go","args":{"n":1}}}]},"finishReason":"STOP"}]}"#;
    for (client, added, field, types) in [
        (
            Messages,
            "content_block_start",
            "content_block",
            ["thinking", "image", "thinking", "tool_use"],
        ),
        (
            Responses,
            "response.output_item.added",
            "item",
            [
                "reasoning",
                "image_generation_call",
                "reasoning",
                "function_call",
            ],
        ),
    ] {
        let wire = String::from_utf8(reply(client, true).whole(data).unwrap()).unwrap();
        let frames: Vec<Value> = wire
            .lines()
            .filter_map(|l| l.strip_prefix("data: "))
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        let starts: Vec<_> = frames.iter().filter(|v| v["type"] == added).collect();
        assert_eq!(starts.len(), 4, "{wire}");
        let index = if client == Messages {
            "index"
        } else {
            "output_index"
        };
        for (i, expected) in types.iter().enumerate() {
            assert_eq!(starts[i][index], i);
            assert_eq!(starts[i][field]["type"], *expected);
        }
        assert!(wire.contains("AQID"));
        assert!(frames.iter().any(|f| f[index] == 3
            && (f["type"] == "response.function_call_arguments.delta"
                || f["delta"]["type"] == "input_json_delta")));
    }
}

#[test]
fn image_and_search_from_each_upstream() {
    let url = "https://source.invalid/";
    for (src, obj) in [
        (
            Chat,
            json!({"choices":[{"message":{"images":[{"image_url":{"url":"data:image/png;base64,AQID"}}],"annotations":[{"url_citation":{"url":url}}]}}]}),
        ),
        (
            Messages,
            json!({"content":[{"type":"server_tool_use","name":"web_search","id":"q1","input":{"query":"ask"}},{"type":"web_search_tool_result","tool_use_id":"q1","content":[{"type":"web_search_result","url":url}]},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"AQID"}}],"stop_reason":"end_turn"}),
        ),
        (
            Responses,
            json!({"output":[{"type":"image_generation_call","id":"im","result":"AQID"},{"type":"web_search_call","id":"s","action":{"query":"ask","sources":[{"url":url}]}}]}),
        ),
    ] {
        for stream in [false, true] {
            let mut c = Translation::new(Gemini, src, ReplyMeta::new("m", "local", 7), stream);
            let out = String::from_utf8(c.whole(obj.to_string().as_bytes()).unwrap()).unwrap();
            assert_eq!(out.matches("AQID").count(), 1, "{out}");
            assert_eq!(out.matches("image/png").count(), 1);
            assert_eq!(out.matches(url).count(), 2, "{out}");
            assert_eq!(out.contains(r#""webSearchQueries":["ask"]"#), src != Chat);
        }
    }
}

#[test]
fn executable_code_and_its_output_stay_in_order() {
    let raw=br#"{"candidates":[{"content":{"parts":[{"executableCode":{"language":"PYTHON","code":"print(6*7)\n"}},{"codeExecutionResult":{"outcome":"OUTCOME_OK","output":"42\n"}},{"text":"done"}]},"finishReason":"STOP"}]}"#;
    let obj: Value = serde_json::from_slice(&reply(Chat, false).whole(raw).unwrap()).unwrap();
    assert_eq!(
        obj["choices"][0]["message"]["content"],
        "\n```python\nprint(6*7)\n```\n\n```\n42\n```\ndone"
    );
}

#[test]
fn separate_text_signature_and_late_usage_survive_parallel_calls() {
    let chunks = [
        json!({"content":{"parts":[{"functionCall":{"id":"a","name":"first","args":{"n":1}},"thoughtSignature":"c2ln"}]}}),
        json!({"content":{"parts":[{"functionCall":{"id":"b","name":"second"}},{"text":"hello"}]}}),
        json!({"content":{"parts":[{"text":"","thoughtSignature":"signed-text"}]},"finishReason":"STOP"}),
    ];
    for stream in [false, true] {
        let mut t = reply(Gemini, stream);
        let mut out = Vec::new();
        for candidate in &chunks {
            let record = format!(
                "data: {}\n\n",
                json!({"response":{"candidates":[candidate]}})
            );
            t.read(Some(record.as_bytes()), &mut out).unwrap();
        }
        t.read(Some(b"data: {\"usageMetadata\":{\"promptTokenCount\":7,\"cachedContentTokenCount\":2,\"candidatesTokenCount\":4,\"thoughtsTokenCount\":3}}\n\n"), &mut out).unwrap();
        t.read(None, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let frames: Vec<Value> = text
            .lines()
            .filter(|s| !s.is_empty())
            .map(|s| serde_json::from_str(s.trim_start_matches("data: ")).unwrap())
            .collect();
        let parts: Vec<_> = frames
            .iter()
            .flat_map(|v| v["candidates"][0]["content"]["parts"].as_array().unwrap())
            .collect();
        assert_eq!(parts[0]["functionCall"]["id"], "a");
        assert_eq!(parts[0]["thoughtSignature"], "c2ln");
        assert_eq!(parts[1]["functionCall"]["id"], "b");
        assert!(parts[1].get("thoughtSignature").is_none());
        assert_eq!(parts[2]["text"], "hello");
        assert_eq!(parts.last().unwrap()["thoughtSignature"], "signed-text");
        assert_eq!(
            frames.last().unwrap()["usageMetadata"],
            json!({"promptTokenCount":7,"cachedContentTokenCount":2,"candidatesTokenCount":4,"thoughtsTokenCount":3,"totalTokenCount":14})
        );
    }
}

#[test]
fn search_grounding_deduplicates_by_url() {
    let v = json!({"output":[{"type":"web_search_call","action":{"query":"a; b","sources":[{"url":"https://a.invalid","title":"A"},{"url":"https://a.invalid"},{"url":"https://b.invalid"}]}}]});
    for stream in [true, false] {
        let mut t = Translation::new(Gemini, Responses, ReplyMeta::new("m", "local", 7), stream);
        let bytes = t.whole(v.to_string().as_bytes()).unwrap();
        let s = String::from_utf8(bytes).unwrap();
        let v: Value =
            serde_json::from_str(s.lines().next().unwrap().trim_start_matches("data: ")).unwrap();
        assert_eq!(
            v["candidates"][0]["groundingMetadata"],
            json!({"webSearchQueries":["a","b"],"groundingChunks":[{"web":{"uri":"https://a.invalid","title":"A"}},{"web":{"uri":"https://b.invalid","title":"https://b.invalid"}}]})
        );
    }
}
