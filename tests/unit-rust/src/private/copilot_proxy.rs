use super::request_proxy;
use crate::{
    codex::dispatch::Attempt,
    copilot::{Session, Turn},
    send::Backend,
};
use moepie_core::{
    accounts::copilot::{Auth, Host},
    clock::Timestamp,
};
use moepie_protocol::Protocol;
use std::sync::Arc;

#[test]
fn regional_refusal_retires_the_account_route_including_global_inheritance() {
    let auth = Auth::new(Host::default(), "synthetic-cli".into()).unwrap();
    let session = Arc::new(Session::cli(&auth, b"{}", Timestamp::MAX).unwrap());
    for proxy in [Some("http://127.0.0.1:1"), Some("direct"), None] {
        let turn = Turn {
            session: session.clone(),
            proxy: proxy.map(str::to_owned),
            fixture: None,
            model: "fixture".into(),
            apis: vec![Protocol::Chat],
            pick: None,
        };
        let request = turn.request(Protocol::Chat, b"{}".to_vec()).unwrap();
        let backend = Backend::Account(Attempt::Copilot(request, Box::new(turn), Protocol::Chat));
        assert_eq!(request_proxy(&backend, Some("http://127.0.0.1:2")), proxy);
    }
}

#[test]
fn regional_refusal_retires_the_actual_google_route() {
    for proxy in [Some("http://127.0.0.1:1"), Some("direct"), None] {
        let backend = Backend::Account(Attempt::Google {
            request: reqwest::Request::new(
                reqwest::Method::POST,
                "http://127.0.0.1/v1internal:streamGenerateContent"
                    .parse()
                    .unwrap(),
            ),
            proxy: proxy.map(str::to_owned),
            loopback: None,
            project: "fixture".into(),
            unified: false,
            wire: "gemini-3-flash".into(),
        });
        assert_eq!(request_proxy(&backend, Some("http://127.0.0.1:2")), proxy);
    }
}
