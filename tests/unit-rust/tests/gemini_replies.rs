use moepie_protocol::{
    Protocol::{self, *},
    reply::{Error, Translation},
};
use serde_json::{Value, json};

fn reply(client: Protocol, stream: bool) -> Translation {
    Translation::new(client, Gemini, "visible", stream, "local", 7)
}
const BODY: &str = r#"{"responseId":"rx","candidates":[{"content":{"parts":[{"thought":true,"text":"think","thoughtSignature":"private"},{"thought":true,"inlineData":{"data":"draft"}},{"text":"答","thoughtSignature":"text-signature"},{"inlineData":{"mimeType":"image/png","data":"YQ=="}},{"functionCall":{"name":"default_api._x_7a","id":"c","args":{"z":1.50,"a":9223372036854775808123}},"thoughtSignature":"c2ln"}]},"groundingMetadata":{"webSearchQueries":["a","b"],"groundingChunks":[{"web":{"uri":"https://a.invalid","title":"A"}}]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":8,"cachedContentTokenCount":3,"candidatesTokenCount":4,"thoughtsTokenCount":2}}"#;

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
fn search_grounding_deduplicates_by_url() {
    let v = json!({"output":[{"type":"web_search_call","action":{"query":"a; b","sources":[{"url":"https://a.invalid","title":"A"},{"url":"https://a.invalid"},{"url":"https://b.invalid"}]}}]});
    for stream in [true, false] {
        let mut t = Translation::new(Gemini, Responses, "m", stream, "local", 7);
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
