use moepie_core::plugins::rpc::model_protocol;
use moepie_protocol::{Protocol::*, vendor::plugin_sdk_base};

#[test]
fn plugin_only_login_advice_bounds_the_401_prefix_without_mutating_it() {
    use moepie_core::plugins::{SignIn::*, rpc::Advice};
    let plain = Advice::default();
    for (body, expected) in [
        ("unknown model", Kept),
        ("model not supported", Kept),
        (
            r#"{"error":[{"message":"\u6a21\u578b\u4e0d\u5b58\u5728"}]}"#,
            Kept,
        ),
        (
            r#"{"code":"invalid_model","detail":"\u767b\u5f55"}"#,
            Expired,
        ),
        ("model unknown, INVALID TOKEN", Expired),
        ("model unknown, api-key", Expired),
        ("model_not_found for session", Expired),
        ("model not allowed, 令牌过期", Expired),
        ("", Expired),
    ] {
        assert_eq!(plain.outcome(401, body.as_bytes()), Some(expected));
        assert_eq!(plain.outcome(502, body.as_bytes()), None);
        assert_eq!(plain.outcome(204, body.as_bytes()), Some(Renewed));
        for said in [Expired, Kept, Renewed] {
            let explicit = Advice {
                sign_in: Some(said),
                shape_refused: false,
            };
            assert_eq!(explicit.outcome(401, body.as_bytes()), Some(said));
            assert_eq!(explicit.outcome(502, body.as_bytes()), Some(said));
        }
    }
    let mut prefix = vec![b' '; (64 << 10) - 13];
    prefix.extend_from_slice(b"unknown model token");
    let before = prefix.clone();
    assert_eq!(plain.outcome(401, &prefix), Some(Kept));
    assert_eq!(prefix, before);
    prefix.insert(0, b' ');
    assert_eq!(plain.outcome(401, &prefix), Some(Expired));
}

#[test]
fn sdk_bases_and_protocols_match_the_legacy_table_without_making_a_request() {
    for (name, url, protocol) in [
        ("anthropic", "https://api.anthropic.com/v1", Messages),
        ("openai", "https://api.openai.com/v1", Responses),
        (
            "google",
            "https://generativelanguage.googleapis.com/v1beta",
            Gemini,
        ),
        ("github-copilot", "https://api.githubcopilot.com", Chat),
        ("xai", "https://api.x.ai/v1", Chat),
        ("mistral", "https://api.mistral.ai/v1", Chat),
        ("groq", "https://api.groq.com/openai/v1", Chat),
        ("deepseek", "https://api.deepseek.com/v1", Chat),
    ] {
        let npm = format!("@ai-sdk/{name}");
        assert_eq!(plugin_sdk_base(&npm), Some(url));
        assert_eq!(model_protocol("fixture", &npm, "model"), protocol);
    }
    assert_eq!(plugin_sdk_base("@ai-sdk/azure"), None);
    assert_eq!(
        model_protocol("fixture", "@ai-sdk/azure", "model"),
        Responses
    );
    assert_eq!(
        model_protocol("github-copilot", "@ai-sdk/google-vertex/anthropic", "gpt-5"),
        Messages
    );
    for (id, protocol) in [
        ("gpt-5-mini-more", Chat),
        ("gpt-5.1", Responses),
        ("gpt-4", Chat),
        ("gpt-12", Responses),
        ("prefix/gpt-5", Chat),
    ] {
        assert_eq!(model_protocol("github-copilot-work", "", id), protocol);
        assert_eq!(
            model_protocol("fixture", "@ai-sdk/github-copilot", id),
            protocol
        );
        assert_eq!(
            model_protocol("fixture", "@ai-sdk/openai-compatible", id),
            Chat
        );
    }
}
