use moepie_protocol::{Protocol::*, reply::UsageAccumulator};
use serde_json::json;

#[test]
fn gemini_thoughts_and_candidates_arrive_separately() {
    for reverse in [false, true] {
        let mut frames = [
            json!({"promptTokenCount":100,"thoughtsTokenCount":50}),
            json!({"promptTokenCount":100,"candidatesTokenCount":30}),
        ];
        if reverse {
            frames.reverse();
        }
        let mut counts = UsageAccumulator::default();
        for frame in frames {
            counts.update(Gemini, &frame);
            counts.update(Gemini, &frame);
        }
        let u = counts.snapshot();
        assert_eq!(
            (u.input, u.output, u.reasoning),
            (Some(100), Some(80), Some(50))
        );
        counts.update(
            Gemini,
            &json!({"thoughtsTokenCount":0,"candidatesTokenCount":0,"promptTokenCount":0}),
        );
        let merged = counts.snapshot();
        assert_eq!(
            (merged.input, merged.output, merged.reasoning),
            (Some(100), Some(80), Some(50))
        );
    }
}

#[test]
fn zero_filled_usage_is_not_a_reset() {
    for (wire, input, output, detail) in [
        (
            Chat,
            "prompt_tokens",
            "completion_tokens",
            "completion_tokens_details",
        ),
        (
            Responses,
            "input_tokens",
            "output_tokens",
            "output_tokens_details",
        ),
    ] {
        let mut counts = UsageAccumulator::default();
        counts.update(
            wire,
            &json!({(input):19,(output):7,(detail):{"reasoning_tokens":3}}),
        );
        counts.update(
            wire,
            &json!({(input):0,(output):0,(detail):{"reasoning_tokens":0}}),
        );
        let u = counts.snapshot();
        assert_eq!(
            (u.input, u.output, u.reasoning),
            (Some(19), Some(7), Some(3))
        );
    }
}

#[test]
fn attempt_counters_merge_without_counting_the_cache_twice() {
    for (wire, start, end, expected) in [
        (
            Chat,
            json!({"prompt_tokens":17,"prompt_cache_hit_tokens":8}),
            json!({"completion_tokens":6,"completion_tokens_details":{"reasoning_tokens":2}}),
            (17, 6, 8, None, None, Some(2)),
        ),
        (
            Messages,
            json!({"input_tokens":5,"cache_read_input_tokens":8,"cache_creation":{"ephemeral_1h_input_tokens":3,"ephemeral_5m_input_tokens":1}}),
            json!({"input_tokens":0,"output_tokens":6,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"cache_creation":{"ephemeral_1h_input_tokens":0}}),
            (17, 6, 8, Some(4), Some(3), None),
        ),
        (
            Responses,
            json!({"input_tokens":17,"input_tokens_details":{"cached_tokens":8,"cache_write_tokens":1}}),
            json!({"output_tokens":6,"output_tokens_details":{"reasoning_tokens":2}}),
            (17, 6, 8, Some(1), None, Some(2)),
        ),
        (
            Gemini,
            json!({"promptTokenCount":17,"cachedContentTokenCount":8}),
            json!({"candidatesTokenCount":4,"thoughtsTokenCount":2}),
            (17, 6, 8, None, None, Some(2)),
        ),
    ] {
        let mut counts = UsageAccumulator::default();
        assert!(counts.snapshot().input.is_none());
        counts.update(wire, &start);
        assert_eq!(counts.snapshot().input, Some(17));
        counts.update(wire, &end);
        counts.update(wire, &end);
        let u = counts.snapshot();
        assert_eq!(
            (
                u.input.unwrap(),
                u.output.unwrap(),
                u.cache_read.unwrap(),
                u.cache_write,
                u.cache_write_1h,
                u.reasoning
            ),
            expected,
            "{wire:?}"
        );
    }
}
