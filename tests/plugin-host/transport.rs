use moepie_core::plugins::rpc::model_protocol;
use moepie_protocol::{Protocol::*, vendor::plugin_sdk_base};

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
