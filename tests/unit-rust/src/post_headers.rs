use super::*;

#[test]
fn socket_post_keeps_only_session_and_protocol_fields() {
    let mut input = HeaderMap::new();
    let keep = [
        "x-claude-code-agent-id",
        "x-claude-code-parent-agent-id",
        "x-codex-turn-metadata",
        "x-opencode-session-id",
        "x-parent-session-id",
        "x-magpie-session",
        "x-deepseek-harness-session-id",
        "session_id",
        "x-opencode-project",
        "user-agent",
        "originator",
        "thread-id",
        "x-openai-subagent",
        "x-bili-plugin",
        "anthropic-version",
        "anthropic-beta",
    ];
    let drop = [
        "authorization",
        "cookie",
        "x-api-key",
        "proxy-authorization",
        "sec-websocket-key",
        "sec-websocket-extensions",
        "sec-websocket-protocol",
        "openai-beta",
        "x-codex-authorization",
        "x-codex-turn-state",
        "x-openai-codex-luna-reserve",
        "x-unknown",
    ];
    for key in keep.into_iter().chain(drop) {
        input.insert(key, "fixture".parse().unwrap());
    }
    let result = post_headers(&input, None);
    for k in keep {
        assert_eq!(result[k], "fixture");
    }
    assert_eq!(result.len(), keep.len() + 2);
    assert_eq!(result["content-type"], "application/json");
    assert_eq!(result["accept"], "text/event-stream");
}

#[test]
fn lite_marker_in_turn_metadata_becomes_a_header() {
    let key = "ws_request_header_x_openai_internal_codex_responses_lite";
    for (value, lite) in [
        (json!("true"), true),
        (json!(true), true),
        (json!("false"), false),
        (json!(1), false),
    ] {
        let meta = json!({key:value}).to_string();
        let h = post_headers(&HeaderMap::new(), Some(&meta));
        assert_eq!(h.contains_key(quirks::LITE), lite);
    }
}
