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
        "x-unknown",
    ];
    for key in keep.into_iter().chain(drop) {
        input.insert(key, "fixture".parse().unwrap());
    }
    let result = post_headers(&input);
    for k in keep {
        assert_eq!(result[k], "fixture");
    }
    assert_eq!(result.len(), keep.len() + 2);
    assert_eq!(result["content-type"], "application/json");
    assert_eq!(result["accept"], "text/event-stream");
}
