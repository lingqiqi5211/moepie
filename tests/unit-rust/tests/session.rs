#[path = "session/leads.rs"]
mod leads;
#[path = "session/oracle.rs"]
mod oracle;
#[path = "session/ownership.rs"]
mod ownership;
#[path = "session/policy.rs"]
mod policy;
#[path = "session/seals.rs"]
mod seals;
#[path = "session/store.rs"]
mod store;

use axum::http::HeaderMap;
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
    plan::{Candidate, Credential},
    session::{Session, Turn},
};
use moepie_protocol::{Protocol, ir::Request, request::parse};
use serde_json::json;
use std::sync::Arc;

fn completion(
    turn: usize,
    usage: &moepie_protocol::ir::Usage,
    stood_in: bool,
    now: i64,
) -> moepie_gateway::affinity::Completion<'_> {
    moepie_gateway::affinity::Completion {
        turn,
        usage,
        stood_in,
        now,
    }
}
fn route(id: &str) -> Candidate {
    let mut p = ProviderSettings::new(id);
    p.endpoints.chat = Some("https://relay.invalid/v1".into());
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
    let pool = Pool {
        candidates: vec![routes::Candidate {
            key: id,
            ..Default::default()
        }],
        ..Default::default()
    };
    Candidate {
        row: Scheduler::default()
            .provider(&member, pool, &input)
            .rows
            .remove(0),
        credential: Credential::Key(p.keys[0].clone()),
        provider: Arc::new(p),
        policy: Policy {
            first_token: 0,
            patience: 0,
            sink: false,
        },
        fallback: false,
        place: 0,
    }
}
fn headers(values: &[(&'static str, &str)]) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (name, value) in values {
        h.insert(*name, value.parse().unwrap());
    }
    h
}
fn session(id: &str) -> Session {
    Session::identify(&headers(&[("session_id", id)]), b"{}", &Request::default())
}
fn account(agent: &str) -> Credential {
    Credential::Account {
        id: "identity".into(),
        agent: agent.into(),
        user: String::new(),
    }
}
fn identify(proto: Protocol, body: &str) -> Session {
    let req = parse(proto, body.as_bytes()).unwrap();
    Session::identify(&HeaderMap::new(), body.as_bytes(), &req)
}

#[test]
fn ruled_openings_and_paths_are_distinct() {
    let image = |id: &str| {
        let body = format!(
            r#"{{"messages":[{{"role":"user","content":[{{"type":"image_url","image_url":{{"url":"{id}"}}}}]}}]}}"#
        );
        Session::identify(&HeaderMap::new(), body.as_bytes(), &Request::default())
    };
    let route = |s: Session| s.routing_key("caller", "group/team", true);
    assert_ne!(route(image("one")), route(image("two")));
    let (a, b) = (image("one"), image("two"));
    assert_ne!(a.rule_key("caller", "team"), b.rule_key("caller", "team"));
    let nested = |s: &Session| s.rule_path_key("caller", "team", &["child".into()]);
    assert_ne!(nested(&a), nested(&b));
    assert_eq!(nested(&a), nested(&image("one")));
}

#[test]
fn whitespace_image_openings_use_the_original_item() {
    let key = |url| {
        let body = json!({"messages":[{"role":"user","content":[{"type":"text","text":"  "},{"type":"image_url","image_url":{"url":url}}]}]});
        identify(Protocol::Chat, &body.to_string()).rule_key("", "team")
    };
    assert_ne!(
        key("https://image.invalid/a"),
        key("https://image.invalid/b")
    );
}

#[test]
fn a_text_followup_keeps_the_image_opening_history() {
    let image = json!({"role":"user","content":[{"type":"image_url","image_url":{"url":"https://image.invalid/one"}}]});
    let key = |messages| {
        identify(
            Protocol::Chat,
            &serde_json::json!({"messages":messages}).to_string(),
        )
        .rule_key("", "team")
    };
    assert_eq!(
        key(json!([image])),
        key(
            json!([image,{"role":"assistant","content":"ok"},{"role":"user","content":"describe"}])
        )
    );
}

#[test]
fn nested_history_is_local_to_its_parent() {
    let s = session("main");
    let nested = |parent: &str| s.rule_path_key("caller", parent, &["inner".into()]);
    assert_ne!(nested("root-a"), nested("root-b"));
    assert_ne!(nested("root-a"), s.rule_key("caller", "inner"));
    assert_ne!(nested("root-a"), s.rule_key("caller", "root-a"));
    assert_ne!(
        nested("root-a"),
        s.rule_path_key("caller", "root-a", &["other".into()])
    );
    assert_ne!(
        nested("root-a"),
        s.rule_path_key("other", "root-a", &["inner".into()])
    );
}

#[test]
fn native_scope_and_agents() {
    let lead = session("main");
    let key = lead.key("one", "scope");
    for name in [
        "x-opencode-session",
        "x-session-affinity",
        "x-session-id",
        "session_id",
        "session-id",
        "x-claude-code-session-id",
        "x-conversation-id",
        "x-deepseek-harness-session-id",
    ] {
        let h = headers(&[(name, " main "), ("x-magpie-session", "label")]);
        assert_eq!(
            Session::identify(&h, b"", &Request::default()).key("one", "scope"),
            key
        );
    }
    assert_ne!(key, lead.key("two", "scope"));
    assert_ne!(key, lead.key("one", "other"));
    let h = headers(&[
        ("session_id", "main"),
        ("x-claude-code-agent-id", "child"),
        ("x-claude-code-parent-agent-id", "first"),
    ]);
    let child = Session::identify(&h, b"{}", &Request::default());
    assert_eq!(child.parent_agent.as_deref(), Some("first"));
    assert_ne!(key, child.key("one", "scope"));
    assert_ne!(lead.rule_key("one", "g"), child.rule_key("one", "g"));
}

#[test]
fn header_order_and_length_limits() {
    let id = "n".repeat(128);
    let longer = format!("{id}x");
    let read = |h: &HeaderMap| Session::identify(h, b"{}", &Request::default());
    let h = headers(&[
        ("x-session-id", &longer),
        ("x-conversation-id", "other"),
        ("x-claude-code-parent-agent-id", "no-child"),
    ]);
    let s = read(&h);
    assert!(s.parent_agent.is_none());
    assert_eq!(s.key("", "m"), session(&longer).key("", "m"));
    assert_ne!(s.key("", "m"), session(&id).key("", "m"));
    let prompt = |s: &Session| {
        s.prompt_cache_key(&route("a"), &Request::default())
            .unwrap()
    };
    assert_eq!(prompt(&s), prompt(&session(&id)));
    let noise = headers(&[
        ("x-conversation-request-id", "r"),
        ("x-conversation-message-id", "mid"),
        ("x-parent-conversation-id", "parent"),
    ]);
    assert_eq!(
        read(&noise).key("", "m"),
        read(&HeaderMap::new()).key("", "m")
    );
}

#[test]
fn trailing_system_preserves_tool_turn() {
    let tool = r#"{"messages":[{"role":"user","content":"read"},{"role":"assistant","content":[{"type":"tool_use","id":"t","name":"read","input":{}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"t","content":"result"}]},{"role":"system","content":"note"}]}"#;
    let s = identify(Protocol::Messages, tool);
    assert_eq!(
        s.turn,
        Turn {
            number: 1,
            within: true
        }
    );
    let next = tool.replace(
        r#"{"role":"system""#,
        r#"{"role":"assistant","content":"ok"},{"role":"user","content":"again"},{"role":"system""#,
    );
    let n = identify(Protocol::Messages, &next);
    assert_eq!(
        n.turn,
        Turn {
            number: 2,
            within: false
        }
    );
    assert_eq!(s.rule_key("k", "g"), n.rule_key("k", "g"));
}

#[test]
fn first_user_across_protocols() {
    for (proto, a, b) in [
        (
            Protocol::Chat,
            r#"{"messages":[{"role":"user","content":"hello"}]}"#,
            r#"{"messages":[{"role":"system","content":"other"},{"role":"user","content":"hello"},{"role":"assistant","content":"hi"}]}"#,
        ),
        (
            Protocol::Messages,
            r#"{"messages":[{"role":"user","content":"hello"}]}"#,
            r#"{"system":"other","messages":[{"role":"user","content":"hello"}]}"#,
        ),
        (
            Protocol::Responses,
            r#"{"input":[{"role":"user","content":"hello"}]}"#,
            r#"{"input":[{"role":"developer","content":"other"},{"role":"user","content":"hello"}]}"#,
        ),
        (
            Protocol::Gemini,
            r#"{"contents":[{"parts":[{"text":"hello"}]}]}"#,
            r#"{"contents":[{"parts":[{"text":"hello"}]},{"role":"model","parts":[{"text":"hi"}]}]}"#,
        ),
    ] {
        let first = identify(proto, a);
        assert_eq!(first.key("", "m"), identify(proto, b).key("", "m"));
        assert_ne!(
            first.key("", "m"),
            identify(proto, &a.replace("hello", "goodbye")).key("", "m")
        );
        assert_eq!(
            first.turn,
            Turn {
                number: 1,
                within: false
            }
        );
    }
}

#[test]
fn metadata_and_parent_precedence() {
    let mut h = headers(&[
        ("session_id", "aux"),
        (
            "x-codex-turn-metadata",
            r#"{"thread_source":"thread_title","forked_from_thread_id":"main","turn_id":"t"}"#,
        ),
    ]);
    let read =
        |h: &HeaderMap, body: &str| Session::identify(h, body.as_bytes(), &Request::default());
    for body in [
        r#"{"client_metadata":"wrong"}"#,
        r#"{"client_metadata":{"parent_thread_id":"cut"}"#,
        r#"[{"client_metadata":{}}]"#,
        r#"{"input":[{"client_metadata":{}}]}"#,
    ] {
        let s = read(&h, body);
        assert_eq!(s.title_parent.as_deref(), Some("main"));
        assert_eq!(s.turn_id, "t");
    }
    assert_eq!(
        read(&h, r#"{"client_metadata":{"turn_id":"projected"}}"#).turn_id,
        "projected"
    );
    for body in [
        r#"{"client_metadata":{"x-codex-turn-metadata":"{\"thread_source\":\"thread_title\",\"parent_thread_id\":\"body\"}"}}"#,
        r#"{"client_metadata":{"x-codex-turn-metadata":{"thread_source":"thread_title","parent_thread_id":"body"}}}"#,
        r#"{"client_metadata":{},"client_metadata":{"thread_source":"thread_title","x-codex-parent-thread-id":"body"}}"#,
    ] {
        let s = read(&h, body);
        assert_eq!(s.title_parent.as_deref(), Some("body"));
        assert_eq!(s.kind, "thread_title");
        assert_eq!(s.key("", "m"), session("aux").key("", "m"));
    }
    h.remove("x-codex-turn-metadata");
    for parent in ["aux", &"x".repeat(129), "a\tb"] {
        h.insert("x-codex-parent-thread-id", parent.parse().unwrap());
        assert!(
            read(
                &h,
                r#"{"client_metadata":{"thread_source":"title_generation"}}"#
            )
            .title_parent
            .is_none()
        );
    }
    assert_eq!(
        read(
            &h,
            r#"{"client_metadata":{"thread_source":"subagent","parent_thread_id":"p"}}"#
        )
        .subagent_parent
        .as_deref(),
        Some("p")
    );
    let fork = read(&h, r#"{"client_metadata":{"forked_from_thread_id":"p"}}"#);
    assert!(fork.title_parent.is_none() && fork.subagent_parent.is_none());
    for (key, value, kind) in [
        ("x-openai-memgen-request", "1", "memgen"),
        ("x-openai-subagent", "review", "review"),
        ("user-agent", "magpie-search/1", "web_search"),
        ("x-openai-codex-luna-reserve", "1", "luna_reserve"),
        ("x-deepseek-harness-compact", "on", "compact"),
    ] {
        assert_eq!(
            read(
                &headers(&[(key, value)]),
                r#"{"client_metadata":{"thread_source":"user"}}"#
            )
            .kind,
            kind
        );
    }
}

#[test]
fn words_and_tool_images() {
    let plain = identify(Protocol::Responses, r#"{"input":"hello"}"#);
    let with_context = identify(
        Protocol::Responses,
        r##"{"input":"# Context\n## My request for Codex:\nhe<system-reminder source='x'>ignore</system-reminder>llo"}"##,
    );
    assert_eq!(plain.rule_key("", "g"), with_context.rule_key("", "g"));
    let mut req=parse(Protocol::Chat,br#"{"messages":[{"role":"user","content":"hello"},{"role":"assistant","content":"ok"},{"role":"user","content":"<task-notification>"}]}"#).unwrap();
    use moepie_protocol::ir::{self, Content, Role};
    let turn = |r: &Request| Session::identify(&HeaderMap::new(), b"", r).turn;
    assert_eq!(
        turn(&req),
        Turn {
            number: 1,
            within: true
        }
    );
    let image = || ir::Turn {
        role: Role::User,
        parts: vec![
            Content::Image {
                url: "image".into(),
                detail: String::new(),
            }
            .into(),
        ],
    };
    req.turns.push(ir::Turn {
        role: Role::User,
        parts: vec![
            Content::Result {
                call_id: "x".into(),
                parts: vec![],
                failed: false,
            }
            .into(),
        ],
    });
    req.turns.push(image());
    assert_eq!(
        turn(&req),
        Turn {
            number: 1,
            within: true
        }
    );
    req.turns.push(ir::Turn {
        role: Role::Assistant,
        parts: vec![],
    });
    req.turns.push(image());
    assert_eq!(
        turn(&req),
        Turn {
            number: 2,
            within: false
        }
    );
}

#[test]
fn prompt_bytes_and_destinations() {
    let mut c = route("a");
    let mut req = Request::default();
    let s = Session::identify(
        &headers(&[("x-magpie-session", "alpha"), ("session_id", "other")]),
        b"",
        &req,
    );
    let expected = "c12cce5f-4b72-b3a3-0b97-5d48a792b9ca";
    assert_eq!(s.prompt_cache_key(&c, &req).as_deref(), Some(expected));
    for (body, want) in [
        (
            r#"{"input":"hello"}"#,
            "0cfac662-a8a3-ee8e-9a54-552e65390c46",
        ),
        (
            r#"{"input":[{"role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,YWJj"}]}]}"#,
            "7b068f6f-202a-8e5f-d314-d7bf0eb22884",
        ),
    ] {
        assert_eq!(
            identify(Protocol::Responses, body)
                .prompt_cache_key(&c, &req)
                .as_deref(),
            Some(want)
        );
    }
    req.cache_key = Some("explicit".into());
    assert!(s.prompt_cache_key(&c, &req).is_none());
    req.cache_key = None;
    for field in ["prompt_cache_key", "!prompt_cache_key"] {
        Arc::make_mut(&mut c.provider).extra_body.insert(
            field.into(),
            serde_json::value::to_raw_value(&false).unwrap(),
        );
        assert!(s.prompt_cache_key(&c, &req).is_none());
        Arc::make_mut(&mut c.provider).extra_body.clear();
    }
    for (preset, host, yes) in [
        ("other", "notapi.openai.com", false),
        ("openai", "api.openai.com", true),
        ("openai", "api.openai.com.invalid", false),
        ("google-vertex", "api.openai.com", false),
        ("bedrock", "api.openai.com", false),
        ("", "bedrock-runtime.us-east-1.amazonaws.com", false),
        ("", "bedrock-mantle.eu.api.aws", false),
        ("", "relay.invalid", true),
    ] {
        let p = Arc::make_mut(&mut c.provider);
        p.preset = Some(preset.into());
        p.endpoints.chat = Some(format!("https://{host}/v1"));
        assert_eq!(
            s.prompt_cache_key(&c, &req).is_some(),
            yes,
            "{preset} {host}"
        );
    }
    c.credential = account("codex");
    assert!(s.prompt_cache_key(&c, &req).is_none());
}
