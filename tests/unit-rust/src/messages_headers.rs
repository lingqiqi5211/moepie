//! Build the real HTTP request without resolving or contacting the service.
use super::headers;
use axum::http::HeaderMap;
use reqwest::{Client, Url};

#[test]
fn official_messages_host_gets_only_the_provider_api_key() {
    let client = Client::new();
    let mut incoming = HeaderMap::new();
    incoming.insert("authorization", "Bearer ignored".parse().unwrap());
    incoming.insert("x-api-key", "ignored".parse().unwrap());
    for path in ["messages", "messages/count_tokens"] {
        for (host, dual) in [
            ("API.ANTHROPIC.COM:443", false),
            ("api.anthropic.com.relay.invalid", true),
        ] {
            let url = Url::parse(&format!("https://{host}/v1/{path}")).unwrap();
            for key in [Some("provider-test"), None] {
                let rules = moepie_protocol::quirks::Rules::new(url.host_str().unwrap(), "", "m");
                let request = headers(client.post(url.clone()), rules, &incoming, key, b"{}")
                    .build()
                    .unwrap();
                let get = |name| request.headers().get(name).map(|v| v.to_str().unwrap());
                assert_eq!(get("x-api-key"), key);
                assert_eq!(
                    get("authorization"),
                    (dual && key.is_some()).then_some("Bearer provider-test")
                );
            }
        }
    }
}
