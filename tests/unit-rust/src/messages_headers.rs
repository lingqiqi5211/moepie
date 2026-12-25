//! Build the real HTTP request without resolving or contacting the service.
use super::headers;
use axum::http::HeaderMap;
use reqwest::{Client, Url};

#[test]
fn claude_cli_projects_beta_and_its_own_client_headers() {
    let client = Client::builder().no_proxy().build().unwrap();
    let r = moepie_protocol::quirks::Rules::new("relay.example", "", "m");
    for (ua, allowed) in [("claude-cli/2.1", true), ("other/1", false)] {
        let mut incoming = HeaderMap::new();
        for (k, v) in [
            ("user-agent", ua),
            ("x-stainless-lang", "js"),
            ("x-claude-code-session-id", "s"),
            ("cookie", "private"),
            ("anthropic-api-key", "caller"),
        ] {
            incoming.insert(k, v.parse().unwrap());
        }
        let req = headers(
            client.post("https://relay.example/v1/messages"),
            r,
            &incoming,
            None,
            b"{}",
        )
        .build()
        .unwrap();
        let h = req.headers();
        assert_eq!(
            h["user-agent"],
            if allowed {
                ua
            } else {
                concat!("magpie/", env!("CARGO_PKG_VERSION"))
            }
        );
        for k in ["x-stainless-lang", "x-claude-code-session-id"] {
            assert_eq!(h.contains_key(k), allowed);
        }
        assert!(!h.contains_key("cookie") && !h.contains_key("anthropic-api-key"));
        for (query, yes) in [
            ("key=private&beta=true", true),
            ("beta=false", false),
            ("otherbeta=true", false),
        ] {
            let uri = format!("/v1/messages?{query}").parse().unwrap();
            assert_eq!(super::beta_query(&incoming, &uri), allowed && yes);
        }
    }
}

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
