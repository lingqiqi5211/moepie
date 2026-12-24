use moepie_core::providers::{Endpoints, ProviderSet, ProviderSettings};

fn saved(p: ProviderSettings) -> Endpoints {
    let set = ProviderSet {
        version: 1,
        providers: vec![p],
    };
    let bytes = serde_json::to_vec(&set).unwrap();
    let first = ProviderSet::parse(&bytes).unwrap();
    let second = ProviderSet::parse(&serde_json::to_vec(&first).unwrap()).unwrap();
    assert_eq!(
        first.providers[0].revision(),
        second.providers[0].revision()
    );
    first.providers.into_iter().next().unwrap().endpoints
}

fn chat(base: &str) -> ProviderSettings {
    let mut p = ProviderSettings::new("custom");
    p.endpoints.chat = Some(base.into());
    p
}

#[test]
fn resource_addresses_use_the_v1_base_only_on_their_own_hosts() {
    let p = ProviderSettings::from_preset("azure", None).unwrap();
    let expected = "https://east.openai.azure.com/openai/v1";
    for raw in [
        "east",
        "east.openai.azure.com",
        " https://EAST.openai.azure.com/openai/v1/ ",
        "https://east.openai.azure.com/openai/deployments/x/chat/completions?api-version=2024-10-21",
    ] {
        let mut p = p.clone();
        p.endpoints.responses = Some(raw.into());
        let urls = saved(p);
        assert_eq!(urls.chat.as_deref(), Some(expected));
        assert_eq!(urls.responses, urls.chat);
        assert!(urls.anthropic.is_none());
    }
    for host in [
        "east.cognitiveservices.azure.com",
        "east.services.ai.azure.com",
    ] {
        let urls = saved(chat(host));
        assert_eq!(urls.chat.unwrap(), format!("https://{host}/openai/v1"));
        assert!(urls.responses.is_some());
    }
    for host in [
        "east",
        "openai.azure.com",
        "east.openai.azure.com.invalid",
        "proxy.invalid/openai",
    ] {
        assert!(saved(chat(host)).responses.is_none());
    }
    let mut p = chat(expected);
    p.endpoints.responses = Some("https://proxy.invalid/v1".into());
    assert_eq!(
        saved(p).responses.as_deref(),
        Some("https://proxy.invalid/v1")
    );
}

#[test]
fn regional_runtime_and_mantle_addresses_have_distinct_defaults() {
    let runtime = saved(chat(
        "https://bedrock-runtime.eu-west-1.amazonaws.com/openai/v1",
    ));
    assert_eq!(runtime.responses, runtime.chat);
    assert!(runtime.anthropic.is_none());
    let root = "https://bedrock-mantle.eu-west-1.api.aws";
    let mut messages = ProviderSettings::new("messages");
    messages.endpoints.anthropic = Some(format!("{root}/anthropic"));
    for p in [
        chat(&format!("{root}/v1")),
        chat(&format!("{root}/openai/v1/")),
        messages,
    ] {
        let urls = saved(p);
        assert_eq!(urls.chat, urls.responses);
        assert_eq!(urls.chat.unwrap(), format!("{root}/v1"));
        assert_eq!(urls.anthropic.unwrap(), format!("{root}/anthropic"));
    }
    for host in [
        "bedrock-mantle.example.invalid/v1",
        "api.aws/v1",
        "relay.invalid/bedrock-mantle.us-east-1.api.aws/v1",
        "bedrock-mantle.region.api.aws.invalid/v1",
    ] {
        let urls = saved(chat(host));
        assert!(urls.anthropic.is_none() && urls.responses.is_none());
    }
}

#[test]
fn gateway_bases_keep_explicit_urls_and_distinguish_split_paths() {
    for (base, messages, gemini) in [
        ("/zen/v1", "/zen", "/zen/v1"),
        ("/inference/v1", "/inference", "/inference/v1"),
        ("/zen/go/v1", "/zen/go", "/inference/go/google/v1beta"),
        (
            "/inference/go/v1",
            "/inference/go",
            "/inference/go/google/v1beta",
        ),
        (
            "/inference/go/openai/v1",
            "/inference/go/anthropic",
            "/inference/go/google/v1beta",
        ),
    ] {
        let root = "https://opencode.ai";
        let urls = saved(chat(&format!("{root}{base}")));
        assert_eq!(urls.chat.unwrap(), format!("{root}{base}"));
        assert_eq!(urls.responses.unwrap(), format!("{root}{base}"));
        assert_eq!(urls.anthropic.unwrap(), format!("{root}{messages}"));
        assert_eq!(urls.gemini.unwrap(), format!("{root}{gemini}"));
    }
    let mut p = ProviderSettings::new("custom");
    p.endpoints.gemini = Some("https://opencode.ai/inference/go/google/v1beta".into());
    assert_eq!(
        saved(p).chat.as_deref(),
        Some("https://opencode.ai/inference/go/openai/v1")
    );
    let mut p = chat("https://opencode.ai/zen/go/v1");
    p.endpoints.responses = Some("https://proxy.invalid/go/v1".into());
    p.endpoints.gemini = Some("https://proxy.invalid/gemini".into());
    let urls = saved(p);
    assert_eq!(
        urls.responses.as_deref(),
        Some("https://proxy.invalid/go/v1")
    );
    assert_eq!(urls.gemini.as_deref(), Some("https://proxy.invalid/gemini"));
    for base in [
        "https://other.invalid/zen/go/v1",
        "https://fakeopencode.ai/zen/v1",
        "https://opencode.ai/inference/custom/v1",
        "https://opencode.ai/other/v1",
    ] {
        let urls = saved(chat(base));
        assert!(urls.responses.is_none() && urls.anthropic.is_none() && urls.gemini.is_none());
    }
}
