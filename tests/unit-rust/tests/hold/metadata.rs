use super::*;
use serde_json::{Value, json};

async fn success(p: Protocol, value: Value) {
    let raw = value.to_string();
    for whole in [true, false] {
        let mut r = rules(p);
        r.whole = whole;
        let (wire, o) = collect(ready(attempt(raw.clone(), r).await)).await;
        assert_eq!(wire.len(), raw.len());
        assert_eq!(wire, raw);
        assert_eq!(o.ended, Ended::Complete);
        assert_eq!((o.usage.input, o.usage.output), (Some(5000), Some(3000)));
    }
}

#[tokio::test]
async fn plugin_counters_survive_projection_without_rewriting_the_body() {
    for n in [40, 1 << 20] {
        for (flag, hit, unknown) in [
            (json!(true), 0, true),
            (json!(true), 17, false),
            (json!("true"), 0, false),
            (json!(1), 0, false),
            (json!(false), 0, false),
        ] {
            let value = json!({"choices":[{"message":{"content":"x".repeat(n)},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":1717,"completion_tokens":2,"prompt_tokens_details":{"cached_tokens":hit},
                "magpie_cache_unknown":flag,"magpie_deferred":{"prompt_tokens":2619,"completion_tokens":106,"cached_tokens":2533}}});
            let raw = value.to_string();
            let (wire, o) = collect(ready(attempt(raw.clone(), rules(Chat)).await)).await;
            assert_eq!(wire, raw);
            assert_eq!(o.ended, Ended::Complete);
            assert_eq!(o.usage.cache_not_counted(), unknown);
            assert_eq!((o.usage.input, o.usage.output), (Some(1717), Some(2)));
            let d = o.usage.deferred.unwrap();
            assert_eq!(
                (d.input, d.output, d.cache_read, d.cache_write),
                (2619, 106, 2533, 0)
            );
        }
    }
}

#[tokio::test]
async fn tool_result_content_can_be_an_object() {
    success(Messages, json!({"type":"message","content":[
        {"type":"web_search_tool_result","content":{"type":"web_search_tool_result_error","error_code":"unavailable"}},
        {"type":"text","text":"x".repeat(1<<20)}],"stop_reason":"end_turn",
        "usage":{"input_tokens":5000,"output_tokens":3000}})).await;
}

#[tokio::test]
async fn compaction_can_carry_a_string() {
    for n in [1 << 20, 40] {
        success(
            Responses,
            json!({"object":"response","status":"completed","output":[
            {"type":"compaction","content":"x".repeat(n)}],
            "usage":{"input_tokens":5000,"output_tokens":3000}}),
        )
        .await;
    }
}

#[tokio::test]
async fn long_error_keeps_status_and_context_limit() {
    for n in [40, 1 << 20] {
        let pad = "界".repeat(n);
        for (error, status) in [
            (
                json!({"message":format!("upstream failed (HTTP 503): {pad}")}),
                503,
            ),
            (
                json!({"code":500, "message": format!("prompt is too long: {pad}")}),
                400,
            ),
            (json!(format!("\"relay\" (HTTP 504): {pad}")), 504),
        ] {
            let raw = json!({"error":error}).to_string();
            let f = failed(attempt(raw.clone(), rules(Chat)).await);
            assert_eq!((f.kind, f.effective_status), (Failed::StreamError, status));
            assert_eq!(f.body, raw);
        }
    }
}

#[tokio::test]
async fn status_hints_end_at_a_decoded_character_boundary() {
    let hint = "(HTTP 503)";
    for prefix in ["a", "\""] {
        for (extra, expected) in [(0, 503), (1, 502)] {
            let pad = "a".repeat(32768 + extra - hint.len() - prefix.len());
            let message = format!("{prefix}{pad}{hint}界");
            let raw =
                json!({"padding":"z".repeat(1 << 20), "error":{"message":message}}).to_string();
            let f = failed(attempt(raw, rules(Chat)).await);
            assert_eq!(f.effective_status, expected);
        }
    }
}

#[tokio::test]
async fn chat_output_has_the_same_shape_at_both_sizes() {
    for n in [40, 1 << 20] {
        for content in [json!([]), json!({}), json!(false)] {
            for finish in ["stop", "content_filter"] {
                let raw =
                    json!({"choices":[{"message":{"content": content},"finish_reason":finish}],
                    "padding":"x".repeat(n)})
                    .to_string();
                let (wire, o) = collect(ready(attempt(raw.clone(), rules(Chat)).await)).await;
                assert_eq!(wire, raw);
                assert_eq!(o.ended, Ended::Complete);
            }
        }
    }
}

#[tokio::test]
async fn irrelevant_shapes_do_not_hide_errors() {
    for extra in [
        json!({"output":[{"summary":{},"content":42}]}),
        json!({"content":[{"type":[]}]}),
        json!({"candidates":[{"finishReason":true,"content":"no"}]}),
        json!({"choices":[{"finish_reason":{},"message":false}]}),
        json!({"choices":"ignored"}),
    ] {
        let mut v = json!({"type":"response.failed","response":{"error":{"code":429,"message":"busy"}},
            "padding":"x".repeat(1<<20),"usage":{"output_tokens":17}});
        v.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let f = failed(attempt(v.to_string(), rules(Responses)).await);
        assert_eq!((f.kind, f.effective_status), (Failed::StreamError, 429));
        assert_eq!(f.usage.unwrap().output, Some(17));
    }
}

#[tokio::test]
async fn mixed_choices_keep_status_and_usage() {
    let raw = json!({"choices":[{"finish_reason":{},"message":42},null,
        {"message":{"reasoning":"x".repeat(1<<20)},"finish_reason":"error"}],"usage":{"completion_tokens":19}});
    let f = failed(attempt(raw.to_string(), rules(Chat)).await);
    assert_eq!(f.kind, Failed::StreamError);
    assert_eq!(f.usage.unwrap().output, Some(19));
}

#[tokio::test]
async fn wrapped_gemini_usage_and_bytes() {
    for n in [1 << 20, 40] {
        success(Gemini, json!({"response":{"candidates":[{"content":{"parts":[{"text":"x".repeat(n)}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":5000,"candidatesTokenCount":3000}}})).await;
    }
}

#[tokio::test]
async fn wrapped_gemini_faults_and_empty() {
    for n in [40, 1 << 20] {
        for (inner, kind, status) in [
            (
                json!({"candidates":[{"finishReason":"SAFETY"}]}),
                Failed::Refused,
                400,
            ),
            (
                json!({"promptFeedback":{"blockReason":"SAFETY"}}),
                Failed::Refused,
                400,
            ),
            (
                json!({"candidates":[{"finishReason":"STOP","content":{"parts":[]}}]}),
                Failed::Empty,
                502,
            ),
            (
                json!({"error":{"code":429,"message":"busy"}}),
                Failed::StreamError,
                429,
            ),
        ] {
            let mut v = json!({"response":inner,"padding":"x".repeat(n)});
            v["response"]["usageMetadata"] = json!({"promptTokenCount":51});
            let f = failed(attempt(v.to_string(), rules(Gemini)).await);
            assert_eq!((f.kind, f.effective_status), (kind, status));
            assert_eq!(f.usage.unwrap().input, Some(51));
        }
    }
}
