use axum::http::{HeaderMap, Method};
use jiff::Timestamp;
use moepie_core::{
    outage::RestTable,
    providers::ProviderSettings,
    routes::{
        self, Mode, Planning, Pool, Scheduler,
        groups::{Defaults, Member, Policy},
    },
};
use moepie_gateway::{
    codex::{seals::*, upstream::*},
    plan::{Candidate, Credential},
};
use moepie_protocol::quirks::codex::Reader;
use serde_json::{Value, json};
use std::sync::Arc;

#[path = "codex_backend/compact.rs"]
mod compact;
#[path = "codex_backend/google.rs"]
mod google;
#[path = "codex_backend/models.rs"]
mod models;
#[path = "codex_backend/routes.rs"]
mod routing;
#[path = "codex_backend/seals.rs"]
mod seals;
fn candidate(agent: &str) -> Candidate {
    let id = if agent.is_empty() { "relay" } else { agent };
    let mut p = ProviderSettings::new(id);
    p.id = id.into();
    p.endpoints.responses = Some("https://relay.invalid/v1".into());
    p.add_key("example", None).unwrap();
    let member = Member {
        provider: id.into(),
        model: "m".into(),
        ..Default::default()
    };
    let input = Planning {
        now: Timestamp::UNIX_EPOCH,
        rests: &RestTable::default(),
        prices: None,
        defaults: &Defaults::default(),
        mode: Mode::Advance,
    };
    let key = format!("{id}@one");
    let pool = Pool {
        candidates: vec![routes::Candidate {
            key: &key,
            ..Default::default()
        }],
        ..Default::default()
    };
    Candidate {
        row: Scheduler::default()
            .provider(&member, pool, &input)
            .rows
            .remove(0),
        credential: if agent.is_empty() {
            Credential::Key(p.keys[0].clone())
        } else {
            Credential::Account {
                id: "one".into(),
                agent: agent.into(),
                user: String::new(),
            }
        },
        provider: Arc::new(p),
        policy: Policy {
            first_token: 0,
            patience: 0,
            sink: false,
        },
        fallback: false,
        place: 1,
    }
}
fn login() -> Login<'static> {
    Login {
        id: "one",
        token: "example",
        account: "a1",
        version: "0.9.2",
        platform: "(Linux; x86_64) xterm",
    }
}
fn headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in [
        ("authorization", "Bearer own"),
        ("chatgpt-account-id", "old"),
        ("cookie", "old"),
        ("x-api-key", "old"),
        ("connection", "close"),
        ("host", "fake"),
        ("sec-websocket-key", "old"),
        ("accept-encoding", "br"),
        ("content-length", "0"),
        ("accept", "json"),
        ("x-codex-turn-state", "private"),
        ("x-openai-authorization", "hidden"),
        ("x-codex-token", "hidden"),
        ("session_id", "old"),
        ("conversation_id", "old"),
        ("session-id", "old"),
        (PIN, "one"),
        ("version", "cli/0.10.1-x"),
        ("x-codex-foo", "first"),
        ("x-codex-foo", "second"),
    ] {
        h.append(k, v.parse().unwrap());
    }
    h
}
fn relay_input<'a>(h: &'a HeaderMap, rest: &'a str) -> Relay<'a> {
    Relay {
        method: Method::POST,
        rest,
        query: "key=a%2Fb&x=1",
        headers: h,
    }
}
fn bytes(req: &reqwest::Request) -> &[u8] {
    req.body().unwrap().as_bytes().unwrap()
}
fn inflated(p: &Prepared) -> Value {
    let data = zstd::decode_all(bytes(&p.request)).unwrap();
    assert_eq!(p.plain(), Some(data.as_slice()));
    serde_json::from_slice(&data).unwrap()
}
#[test]
fn account_headers_and_body() {
    let c = candidate("codex");
    let mut h = headers();
    let p = account(
        &c,
        &login(),
        &h,
        br#"{"model":"m","prompt_cache_key":"k","input":"hi","temperature":1}"#.to_vec(),
        "rules",
    )
    .unwrap();
    let r = &p.request;
    assert_eq!(r.url().as_str(), format!("{BASE}/responses"));
    assert_eq!(r.method(), Method::POST);
    let a = r.headers();
    assert_eq!(a["user-agent"], "codex_cli_rs/0.10.1 (Linux; x86_64) xterm");
    for (k, v) in [
        ("content-type", "application/json"),
        ("authorization", "Bearer example"),
        ("chatgpt-account-id", "a1"),
        ("accept", "text/event-stream"),
        ("session-id", "k"),
        ("thread-id", "k"),
        ("originator", "codex_cli_rs"),
        ("openai-beta", "responses=experimental"),
        ("version", "0.10.1"),
        ("content-encoding", "zstd"),
    ] {
        assert_eq!(a[k], v);
    }
    assert!(a["authorization"].is_sensitive());
    assert_eq!(a.get_all("x-codex-foo").iter().count(), 2);
    assert_eq!(a.len(), 13);
    let v = inflated(&p);
    assert_eq!(v["input"][0]["content"][0]["text"], "hi");
    assert_eq!(v["stream"], true);
    assert!(v.get("temperature").is_none());
    assert_eq!(v["instructions"], "rules");
    for (version, want) in [
        ("0.8.5", "0.9.2"),
        ("foo", "0.9.2"),
        ("2x.0.3 / 1.2.3", "1.2.3"),
    ] {
        h.insert("version", version.parse().unwrap());
        let p = account(&c, &login(), &h, b"{}".to_vec(), "").unwrap();
        assert_eq!(p.request.headers()["version"], want);
        assert_eq!(p.request.headers()["session-id"], "old");
    }
    for mut l in [
        Login {
            id: "wrong",
            ..login()
        },
        Login {
            token: " ",
            ..login()
        },
        Login {
            account: "a\nb",
            ..login()
        },
    ] {
        assert!(account(&c, &l, &h, vec![], "").is_err());
        l.id = "one";
        assert!(account(&candidate("gemini"), &l, &h, vec![], "").is_err());
    }
    assert!(account(&candidate(""), &login(), &h, vec![], "").is_err());
}
#[test]
fn native_and_api() {
    let mut h = headers();
    let body = br#"{ "stream":true,"input":[] }"#.to_vec();
    let p = relay(relay_input(&h, "/responses"), body.clone(), None).unwrap();
    assert_eq!(p.plain(), Some(body.as_slice()));
    assert_eq!(
        p.request.url().as_str(),
        format!("{BASE}/responses?key=a%2Fb&x=1")
    );
    for k in [
        "x-api-key",
        "host",
        "accept-encoding",
        "content-length",
        "connection",
        "sec-websocket-key",
        PIN,
    ] {
        assert!(!p.request.headers().contains_key(k));
    }
    assert_eq!(p.request.headers()["authorization"], "Bearer own");
    let c = candidate("codex");
    let l = Login {
        account: "",
        ..login()
    };
    let p = relay(
        relay_input(&h, "/responses/compact"),
        body.clone(),
        Some((&c, &l)),
    )
    .unwrap();
    assert_eq!(p.request.headers()["accept"], "json");
    for k in ["cookie", "chatgpt-account-id", "content-encoding"] {
        assert!(!p.request.headers().contains_key(k));
    }
    assert_eq!(bytes(&p.request), body);
    for enc in ["identity", "Identity", "", "gzip", "zstd"] {
        h.insert("content-encoding", enc.parse().unwrap());
        let p = relay(relay_input(&h, "/responses"), body.clone(), None).unwrap();
        assert_eq!(p.plain().is_some(), !matches!(enc, "gzip" | "zstd"));
    }
    h.remove("content-encoding");
    for (auth, api) in [
        ("sk-fake", true),
        ("Bearer sk-fake", true),
        ("bearer sk-fake", false),
        ("Bearer token", false),
    ] {
        h.insert("authorization", auth.parse().unwrap());
        let p = relay(relay_input(&h, "/responses"), body.clone(), None).unwrap();
        assert_eq!(
            p.request.url().host_str(),
            Some(if api { "api.openai.com" } else { "chatgpt.com" })
        );
        assert_eq!(p.plain().is_none(), api);
        assert_eq!(
            relay(relay_input(&h, "/responses"), body.clone(), Some((&c, &l))).is_err(),
            api
        );
        let p = relay(relay_input(&h, "/models"), vec![], None).unwrap();
        assert_eq!(p.request.url().host_str(), Some("chatgpt.com"));
    }
    for rest in ["a", "/../bad", "/%2e%2e/out", "/bad?x", "/abc#x", "/a\\b"] {
        assert!(relay(relay_input(&h, rest), vec![], None).is_err());
    }
    let r = Relay {
        method: Method::GET,
        query: "",
        ..relay_input(&h, "/responses")
    };
    let p = relay(r, body, None).unwrap();
    assert!(p.request.url().query().is_none() && p.plain().is_none());
}

#[test]
fn replacing_login_drops_only_account_state() {
    let mut h = headers();
    let private = [
        "x-oai-attestation",
        "x-codex-turn-state",
        "x-openai-codex-luna-reserve",
        "x-openai-actor-authorization",
        "x-openai-authorization",
        "x-codex-token",
        "relay-cookie-id",
        "my-secret-suffix",
        "custom-api-key-v2",
    ];
    for k in private {
        h.insert(k, "private".parse().unwrap());
    }
    h.insert("custom-public", "ok".parse().unwrap());
    let c = candidate("codex");
    let l = login();
    for on in [None, Some((&c, &l))] {
        let p = relay(relay_input(&h, "/misc"), vec![], on).unwrap();
        let a = p.request.headers();
        for name in private {
            assert_eq!(a.get(name), on.is_none().then(|| &h[name]), "{name}");
            assert!(!moepie_protocol::quirks::codex_header(name));
        }
        assert_eq!(a["custom-public"], "ok");
        assert_eq!(
            a["authorization"],
            if on.is_some() {
                "Bearer example"
            } else {
                "Bearer own"
            }
        );
        assert_eq!(a.get_all("x-codex-foo").iter().count(), 2);
    }
}
#[test]
fn relay_preserves_wire_paths() {
    let mut h = headers();
    for (auth, base) in [
        ("Bearer own", BASE),
        ("Bearer sk-test", "https://api.openai.com/v1"),
    ] {
        h.insert("authorization", auth.parse().unwrap());
        for path in [
            "/",
            "/a%20b",
            "/x/.../.token",
            "/a%2eb/",
            "/v1/foo@x:bar",
            "/a//b",
            "/%E4%B8%AD",
        ] {
            let p = relay(relay_input(&h, path), vec![], None).unwrap();
            assert_eq!(
                p.request.url().as_str(),
                format!("{base}{path}?key=a%2Fb&x=1")
            );
        }
    }
}
#[test]
fn relay_rejects_rewritten_paths() {
    let mut h = headers();
    for auth in ["Bearer own", "Bearer sk-test"] {
        h.insert("authorization", auth.parse().unwrap());
        for path in [
            "/models ",
            "/responses ",
            "/./models",
            "/./responses",
            "/a/../responses",
            "/%2e/models",
            "/a/.%2E/responses",
        ] {
            assert!(
                matches!(
                    relay(relay_input(&h, path), vec![], None),
                    Err(Error::Address)
                ),
                "{path:?}"
            );
        }
    }
}
#[test]
fn relay_rejects_ambiguous_paths() {
    let h = headers();
    for path in [
        "/foo/..%2f..%2Fusage",
        "/x%2fy",
        "/x%2Fy",
        "/x%5cy",
        "/x%5Cy",
        "/x%252f",
        "/models\t",
        "/responses\n",
        "/a\rb",
        "/a\0b",
        "/a\x7fb",
    ] {
        assert!(
            matches!(
                relay(relay_input(&h, path), vec![], None),
                Err(Error::Address)
            ),
            "{path:?}"
        );
    }
    for query in ["key=ab\ncd", "key=ab#cd"] {
        let bad_query = Relay {
            query,
            ..relay_input(&h, "/misc")
        };
        assert!(matches!(
            relay(bad_query, vec![], None),
            Err(Error::Address)
        ));
    }
}
#[test]
fn backend_list_always_requests_full_metadata() {
    let mut h = headers();
    h.insert("if-none-match", "old+magpie-tag".parse().unwrap());
    h.insert("if-modified-since", "yesterday".parse().unwrap());
    for path in ["/models", "/misc"] {
        let r = relay(
            Relay {
                method: Method::GET,
                ..relay_input(&h, path)
            },
            vec![],
            None,
        )
        .unwrap();
        for name in ["if-none-match", "if-modified-since"] {
            assert_eq!(r.request.headers().contains_key(name), path != "/models");
        }
    }
}
#[test]
fn declare_only_native_post() {
    let mut h = headers();
    let body = br#"{"input":[{"type":"web_search_call"}]}"#;
    h.insert(moepie_protocol::quirks::LITE, "True".parse().unwrap());
    let p = relay(relay_input(&h, "/responses"), body.to_vec(), None).unwrap();
    assert_eq!(inflated(&p)["input"][0]["type"], "additional_tools");
    let c = candidate("gemini");
    assert!(matches!(
        relay(
            relay_input(&h, "/responses"),
            body.to_vec(),
            Some((&c, &login()))
        ),
        Err(Error::Credential)
    ));
    for (method, rest, auth) in [
        (Method::GET, "/responses", "own"),
        (Method::POST, "/other", "own"),
        (Method::POST, "/responses", "sk-test"),
    ] {
        h.insert("authorization", auth.parse().unwrap());
        let p = relay(
            Relay {
                method,
                ..relay_input(&h, rest)
            },
            body.to_vec(),
            None,
        )
        .unwrap();
        assert_eq!(bytes(&p.request), body);
    }
}

#[tokio::test]
async fn http_only_uses_same_request() {
    use moepie_core::catalog::{FetchError, Outbound};
    use moepie_gateway::codex::{Failure, Sent, Transport};
    struct Deny;
    impl Outbound for Deny {
        fn client(
            &self,
            _: &reqwest::Url,
            _: Option<&str>,
        ) -> Result<reqwest::ClientBuilder, FetchError> {
            Err(FetchError::Denied)
        }
    }
    let transport = Transport::new(Arc::new(Deny));
    let p = relay(relay_input(&headers(), "/responses"), b"{}".to_vec(), None).unwrap();
    let r = p
        .send(&transport, "scope", None, |r| async move {
            assert_eq!(zstd::decode_all(bytes(&r)).unwrap(), b"{}");
            Ok(axum::http::Response::builder()
                .status(429)
                .body(reqwest::Body::from(r#"{"error":{"message":"quota"}}"#))
                .unwrap()
                .into())
        })
        .await
        .unwrap();
    assert_eq!(r.sent, Sent::Http(Failure::Ineligible));
    assert_eq!(r.response.status(), 429);
    let p = account(
        &candidate("codex"),
        &login(),
        &headers(),
        b"{}".to_vec(),
        "",
    )
    .unwrap();
    assert!(matches!(
        p.send(&transport, "scope", None, |_| async { panic!() })
            .await,
        Err(Failure::Policy)
    ));
}
