//! Capabilities of the native Responses endpoint, independent of routing.
pub fn stores_responses(host: &str, path: &str, chat: Option<&str>) -> bool {
    let azure = |name: &str| {
        [
            ".openai.azure.com",
            ".cognitiveservices.azure.com",
            ".services.ai.azure.com",
        ]
        .iter()
        .any(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
    };
    host == "api.openai.com"
        || azure(host)
        || chat.is_some_and(azure)
        || (host == "ark.cn-beijing.volces.com" && path.contains("/api/v3"))
}
