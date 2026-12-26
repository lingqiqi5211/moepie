#[path = "retry/conditions.rs"]
mod conditions;
#[path = "retry/continuation.rs"]
mod continuation;
#[path = "retry/envelopes.rs"]
mod envelopes;
#[path = "retry/explanations.rs"]
mod explanations;
#[path = "retry/order.rs"]
mod order;
#[path = "retry/review_paths.rs"]
mod review_paths;
use moepie_gateway::retry::{
    effort::{Threads, Update},
    prefill::Shape,
    resume::{Cut, End, plan},
    *,
};
use moepie_protocol::{
    Protocol::{self, *},
    ir::Event,
    quirks::Rules,
    vendor::Vendor,
};
use serde_json::{Value, json};

fn route(wire: Protocol) -> Route<'static> {
    Route {
        provider: "relay",
        model: "gpt-6-test",
        wire,
        key_id: None,
        account: Some("one"),
    }
}
fn err(message: &str) -> Refusal<'_> {
    Refusal {
        status: 400,
        message,
    }
}
fn sent(body: &[u8]) -> Sent<'_> {
    Sent {
        body,
        ..Sent::default()
    }
}
fn ask(wire: Protocol, body: &str, msg: &str) -> Decision {
    Budget::default().decide(route(wire), sent(body.as_bytes()), err(msg))
}
fn body(d: &Decision) -> Value {
    serde_json::from_slice(d.body.as_ref().expect("expected retry")).unwrap()
}
const NONE: &str =
    "Unsupported value: 'none' is not supported. Supported values are: 'low', 'medium', 'high'.";
const OFF: &str = r#"{"thinking":{"type":"disabled"}}"#;
const LEVEL: &str = r#"{"reasoning":{"effort":"minimal"}}"#;
const REF: &str = r#"{"messages":[{"content":[{"type":"tool_result","content":[{"type":"tool_reference","tool_name":"a","id":18446744073709551620}]}]}]}"#;

#[test]
fn quoted_levels() {
    for m in [
        r#"{"error":{"message":"'minimal' is not supported with the 'gpt-5.1' model. Supported values are: 'none', 'low', 'medium', and 'high'."}}"#,
        r#"{"error":{"param":"reasoning.effort","message":"model's 'minimal' is invalid. Use \"none\", low, high"}}"#,
        "model doesn't support 'minimal', use `none`, low, medium",
        r#"{"message":"\u0027minimal\u0027 invalid, use 'none', low, high"}"#,
    ] {
        let d = ask(Responses, LEVEL, m);
        assert_eq!(d.now, [Fact::Level("minimal".into())], "{m}");
        assert_ne!(body(&d)["reasoning"]["effort"], "minimal");
    }
    for m in [
        "invalid 'minimal\", use low, high",
        "invalid `minimal', use low, high",
        r#"{"input":"'minimal' invalid low, high","error":{"message":"bad value"}}"#,
    ] {
        assert!(ask(Responses, LEVEL, m).body.is_none(), "{m}");
    }
    let d = ask(
        Chat,
        r#"{"reasoning_effort":"none"}"#,
        r#"{"error":{"message":"'none' not supported; use 'minimal', low, high"}}"#,
    );
    assert_eq!(d.now, [Fact::Level("none".into())]);
    assert_eq!(body(&d)["reasoning_effort"], "low");
}
#[test]
fn stream_and_account_quotes() {
    let m = json!({"error":{"message":NONE}}).to_string();
    assert!(effort::stream(err(&m), "none", None));
    assert!(!effort::stream(err(&m), "none", Some(403)));
    let m = r#"{"error":{"message":"Unsupported value: 'high' is not supported. Supported values are: \"none\", \"low\"."}}"#;
    assert_eq!(
        effort::account(route(Responses), err(m), "high", &[]),
        Some(Fact::Account {
            refused: vec!["high".into()],
            takes: vec!["none".into(), "low".into()]
        })
    );
    let m = "Unsupported value: 'high\" is not supported";
    assert!(effort::account(route(Chat), err(m), "high", &[]).is_none());
}
#[test]
fn rename_first() {
    let s = sent(br#"{"max_tokens":16384,"messages":[]}"#);
    for (filled, m) in [
        (
            Some("max_tokens"),
            "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
        ),
        (
            None,
            "Error 1210: 'max_tokens' is not supported. Use 'max_completion_tokens' instead.",
        ),
    ] {
        let d = Budget::default().decide(route(Chat), Sent { filled, ..s }, err(m));
        assert_eq!(d.now, [Fact::Token("max_completion_tokens")]);
        assert_eq!(
            body(&d),
            json!({"max_completion_tokens":16384,"messages":[]})
        );
    }
}
#[test]
fn error_codes_are_not_caps() {
    for m in [
        "Error 1210: 'max_tokens' is invalid",
        r#"{"error":{"code":1210,"message":"bad max_tokens"}}"#,
        "max_tokens unsupported (error code: 1210)",
        "[HTTP 503] invalid max_tokens",
        "max_tokens invalid (code 1500)",
    ] {
        let d = ask(Chat, r#"{"max_tokens":16384}"#, m);
        assert!(d.body.is_none() && d.now.is_empty(), "{m}");
    }
    let d = ask(
        Chat,
        r#"{"max_tokens":16384}"#,
        "Error 1210: max_tokens limit 8192 (code 1000)",
    );
    assert_eq!(d.now, [Fact::Output(8192)]);
}
#[test]
fn probe() {
    for msg in [
        r#"thinking.type must be "enabled""#,
        "thinking_type has to be enabled",
        "thinking type should be `enabled`",
    ] {
        let d = ask(
            Messages,
            r#"{"max_tokens":1,"messages":[{"role":"user","content":"."}]}"#,
            msg,
        );
        assert_eq!(d.now, [Fact::Enabled]);
        assert_eq!(body(&d)["max_tokens"], 1025);
        assert_eq!(
            body(&d)["thinking"],
            json!({"type":"enabled","budget_tokens":1024})
        );
    }
    assert!(
        ask(Messages, OFF, "thinking.type must be enabled_extra")
            .body
            .is_none()
    );
}
#[test]
fn between() {
    let msg = r#"To turn thinking off on this model, send "thinking": {"type": "between_tools"} instead of {"type": "disabled"}"#;
    assert_eq!(
        body(&ask(Messages, OFF, msg))["thinking"]["type"],
        "between_tools"
    );
    assert!(
        ask(
            Messages,
            OFF,
            "use nothing; unrelated thinking.type.between_tools"
        )
        .body
        .is_none()
    );
}
#[test]
fn always_thinking() {
    for msg in [
        "该模型始终支持思考，不可关闭",
        "始终启用思考",
        "thinking cannot be turned off",
        "thinking can't be turned off",
        r#"{"error":{"message":"gpt-6.1-sol does not support reasoning effort \"none\"; use low, medium, high, xhigh or max"}}"#,
    ] {
        assert_eq!(body(&ask(Messages, OFF, msg)), json!({}), "{msg}");
    }
    assert!(
        ask(Messages, OFF, &format!("思考{}不可关闭", "字".repeat(21)))
            .body
            .is_none()
    );
}
#[test]
fn replay_enabled() {
    let (b, _) = prepare(
        route(Messages),
        sent(br#"{"thinking":{"type":"adaptive"},"max_tokens":2000}"#),
        &[Fact::Enabled],
    );
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["thinking"]["type"], "adaptive");
}
#[test]
fn echo_boundary() {
    let mut p = plan(
        Rules::new("api.deepseek.com", "", "m"),
        Chat,
        br#"{"messages":[]}"#,
        Cut {
            text: "Hello world",
            ..Cut::default()
        },
    )
    .unwrap();
    assert!(p.beta);
    let echo = &mut p.echo;
    assert!(echo.filter(Event::Text("Hello".into())).next().is_none());
    let events: Vec<_> = echo
        .filter(Event::Call {
            index: 0,
            id: "id".into(),
            name: "f".into(),
        })
        .collect();
    assert!(matches!(&events[..],[Event::Text(s),Event::Call{name,..}] if s=="Hello" && name=="f"));
    assert_eq!(echo.text(" world"), " world");
    for eof in [true, false] {
        let mut p = plan(
            Rules::new("localhost", "", "kimi"),
            Messages,
            br#"{"messages":[]}"#,
            Cut {
                text: "你好世界",
                ..Cut::default()
            },
        )
        .unwrap();
        assert!(!p.beta);
        assert_eq!(p.echo.text("你好"), "");
        if eof {
            assert!(matches!(p.echo.end(End::Final),Some(Event::Text(s)) if s=="你好"));
        } else {
            let events: Vec<_> = p.echo.filter(Event::Complete).collect();
            assert!(matches!(&events[..],[Event::Text(s),Event::Complete] if s=="你好"));
        }
        assert!(p.echo.end(End::Final).is_none());
    }
}
#[test]
fn duplicate_token() {
    let raw = r#"{"max_tokens":100,"max_tokens":200}"#;
    let d = ask(Chat, raw, "Please use max_completion_tokens");
    let expected = br#"{"max_completion_tokens":200}"#;
    assert_eq!(d.body.unwrap(), expected);
    assert_eq!(
        prepare(
            route(Chat),
            sent(raw.as_bytes()),
            &[Fact::Token("max_completion_tokens")]
        )
        .0
        .as_ref(),
        expected
    );
}
#[test]
fn array_edits() {
    let raw = r#"{"messages":[{"role":"system","content":"","output_config":{}},{"role":"user","content":[{"type":"tool_result","id":18446744073709551620}],"output_config":{}}]}"#;
    let d = ask(
        Messages,
        raw,
        "messages.0.output_config: Extra inputs are not permitted",
    );
    let s = String::from_utf8(d.body.unwrap()).unwrap();
    assert!(
        s.contains(r#"[{"type":"tool_result","id":18446744073709551620}]"#),
        "{s}"
    );
}
#[test]
fn inserted_text() {
    let (b, _) = prepare(
        route(Messages),
        sent(REF.as_bytes()),
        &[Fact::Shape(Shape::RefsOnly)],
    );
    let s = String::from_utf8(b.into_owned()).unwrap();
    assert!(
        s.contains(r#"{"type":"tool_reference","tool_name":"a","id":18446744073709551620}"#),
        "{s}"
    );
}
fn final_attempt() -> Budget {
    let mut b = Budget::default();
    for _ in 1..MAX_RETRIES {
        b = b
            .decide(
                route(Chat),
                sent(br#"{"store":true}"#),
                err("Unknown field 'store'"),
            )
            .next;
    }
    let d = b.decide(
        route(Chat),
        Sent {
            chat_only: true,
            ..sent(br#"{"tools":[{}],"reasoning_effort":"high"}"#)
        },
        err("tools with reasoning_effort are not supported here, set reasoning_effort to 'none'"),
    );
    assert_eq!(d.next.attempts(), MAX_RETRIES);
    d.next
}
#[test]
fn exhausted_budget() {
    let b = final_attempt();
    let d = b.decide(
        route(Chat),
        sent(br#"{"reasoning_effort":"none"}"#),
        err(NONE),
    );
    assert!(d.body.is_none() && d.restore_tools_error);
    assert_eq!(d.now, [Fact::Off]);
    let d = b.decide(
        route(Chat),
        Sent {
            resuming: true,
            ..sent(br#"{"messages":[{"role":"assistant"}]}"#)
        },
        err("does not support prefill"),
    );
    assert_eq!(d.now, [Fact::Prefill]);
    let d = b.decide(
        route(Responses),
        sent(br#"{"reasoning":{"effort":"high"}}"#),
        err("Unsupported value: 'high' is not supported"),
    );
    assert!(matches!(&d.now[..],[Fact::Account{refused,..}] if refused==&["high"]));
}
#[test]
fn repeated_seals() {
    for msg in [
        r#"{"error":{"param":"input[0].encrypted_content","message":"Could not decrypt the provided encrypted_content"}}"#,
        "encrypted content: could not verify another encrypted content",
    ] {
        let d = ask(
            Responses,
            r#"{"input":[{"type":"reasoning","encrypted_content":"x"},{"type":"message"}]}"#,
            msg,
        );
        assert_eq!(body(&d), json!({"input":[{"type":"message"}]}));
    }
}
#[test]
fn mandatory_minimal() {
    let d = ask(
        Chat,
        r#"{"reasoning_effort":"minimal"}"#,
        "Reasoning is mandatory for this endpoint and cannot be disabled.",
    );
    assert_eq!(body(&d)["reasoning_effort"], "low");
    assert_eq!(d.now, [Fact::Off]);
}
#[test]
fn combined_levels() {
    for levels in [vec![], vec!["none".into(), "minimal".into(), "low".into()]] {
        let (b, _) = prepare(
            route(Chat),
            Sent {
                levels: &levels,
                ..sent(br#"{"reasoning_effort":"none"}"#)
            },
            &[Fact::Off, Fact::Level("none".into())],
        );
        assert_eq!(&*b, br#"{"reasoning_effort":"low"}"#);
    }
}
#[test]
fn missing_history() {
    let d = ask(
        Chat,
        r#"{"messages":[{"role":"assistant","tool_calls":[{}]}]}"#,
        "The reasoning is missing in messages[0]",
    );
    assert!(d.body.is_none() && d.now.is_empty());
}
#[test]
fn unicode_messages() {
    let m = r#"{"error":{"message":"\u65e0\u53ef\u7528\u6e20\u9053"}}"#;
    assert_eq!(
        endpoint(
            Refusal {
                status: 503,
                message: m
            },
            true
        ),
        Some(Fact::NoChannel)
    );
    let m = r#"{"error":{"message":"\u601d\u8003\u4e0d\u53ef\u5173\u95ed"}}"#;
    assert_eq!(body(&ask(Messages, OFF, m)), json!({}));
}
#[test]
fn escaped_keys() {
    let mut threads = Threads::default();
    let ctx = || Update {
        route: route(Responses),
        conversation: "test",
        vendor: Vendor::Codex,
        enabled: true,
    };
    assert!(
        threads
            .prepare(
                ctx(),
                br#"{"input":[{"role":"user"},{},{}],"reasoning":{"effort":"high"}}"#,
                0
            )
            .is_none()
    );
    let b=threads.prepare(ctx(),br#"{"a\"b":1,"input":[{"role":"user"},{},{},{"role":"user"}],"reasoning":{"effort":"medium"}}"#,1).unwrap();
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["input"][3]["type"], "configuration_update");
    assert_eq!(v["a\"b"], 1);
}
#[test]
fn reference_words() {
    for msg in [
        "This endpoint doesn't support tool_reference",
        "This endpoint does not support tool_reference",
        "tool_reference not allowed",
    ] {
        assert_eq!(
            ask(Messages, REF, msg).now,
            [Fact::Shape(Shape::Refs)],
            "{msg}"
        );
    }
}
#[test]
fn reference_boundaries() {
    for msg in [
        "tool_reference forgot required field",
        "tool_reference got something",
        "unsupported tool_references",
        "notinvalid tool_reference",
        "tool_reference_id invalid",
    ] {
        assert!(ask(Messages, REF, msg).body.is_none(), "{msg}");
    }
}
#[test]
fn null_parts() {
    let d = ask(
        Gemini,
        r#"{"contents":[{"role":"model","parts":null}]}"#,
        "Requests ending with a model turn are not supported",
    );
    assert_eq!(
        body(&d)["contents"][1],
        json!({"role":"user","parts":[{"text":"Continue."}]})
    );
}
#[test]
fn bound_capacity() {
    let mut t = Table::default();
    let r = route(Messages);
    t.remember(r, &[Fact::Output(8192)], 0);
    let facts: Vec<_> = (0..=learned::LIMIT)
        .map(|i| {
            let mut a = [0; 32];
            a[..8].copy_from_slice(&(i as u64).to_le_bytes());
            Fact::Bound(a)
        })
        .collect();
    t.remember(r, &facts, 1);
    assert!(t.known(r, 2).contains(&Fact::Output(8192)));
}
