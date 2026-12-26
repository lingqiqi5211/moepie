use super::envelopes::{ASK, nested};
use super::*;

#[test]
fn rollback_keeps_other_edits() {
    let plain = br#"{"input":[{"role":"user"}],"reasoning":{"effort":"low"},"store":true}"#;
    let current=br#"{"input":[{"type":"configuration_update","reasoning":{"effort":"low"}},{"role":"user"}],"reasoning":{"effort":"high"},"store":true}"#;
    let request = Sent {
        before_updates: Some(plain),
        ..sent(current)
    };
    let d = Budget::default().decide(route(Responses), request, err("Unknown field 'store'"));
    let rollback = d.next.decide(
        route(Responses),
        Sent {
            body: d.body.as_ref().unwrap(),
            ..request
        },
        err("Invalid value: 'configuration_update'."),
    );
    assert_eq!(rollback.on_success, [Fact::NoUpdates]);
    assert_eq!(
        body(&rollback),
        json!({"input":[{"role":"user"}],"reasoning":{"effort":"low"}})
    );
}

#[test]
fn held_stream() {
    let b = Budget::default();
    let s = sent(br#"{"reasoning_effort":"none"}"#);
    let failure = Refusal {
        status: 502,
        message: r#"{"response":{"error":{"message":"Unsupported value: 'none' is not supported. Use low, medium or high."}}}"#,
    };
    assert!(b.decide(route(Chat), s, failure).body.is_none());
    assert!(b.stream(route(Chat), s, failure, Some(429)).body.is_none());
    let d = b.stream(route(Chat), s, failure, None);
    assert_eq!(d.now, [Fact::Off]);
    assert_eq!(d.next.attempts(), 1);
    assert_eq!(body(&d)["reasoning_effort"], "low");
    assert!(
        b.stream(
            route(Chat),
            s,
            err("Unsupported shipping priority low, high"),
            None
        )
        .body
        .is_none()
    );
}

#[test]
fn array_origins() {
    let raw=br#"{"messages":[{"role":"system","content":"","output_config":{}},{"role":"user","content":[{"type":"tool_result","content":[{"type":"tool_reference","tool_name":"a","id":18446744073709551620,"\u00000":"keep"}]}],"output_config":{}}]}"#;
    let facts = [Fact::Shape(Shape::RefsOnly), Fact::Shape(Shape::TurnEffort)];
    let (b, _) = prepare(route(Messages), sent(raw), &facts);
    let s = String::from_utf8(b.into_owned()).unwrap();
    assert!(s.contains(r#"{"type":"tool_reference","tool_name":"a","id":18446744073709551620,"\u00000":"keep"}"#),"{s}");
    assert_eq!(s.matches(r"\u0000").count(), 1);
    assert!(!s.contains("output_config"));
    let raw=br#"{"messages":[{"role":"system","content":[{"type":"text","text":"keep","n":18446744073709551620}]},{"role":"user","content":"x"}]}"#;
    let (b, _) = prepare(route(Messages), sent(raw), &[Fact::Shape(Shape::System)]);
    let s = String::from_utf8(b.into_owned()).unwrap();
    assert!(
        s.contains(r#"{"type":"text","text":"keep","n":18446744073709551620}"#),
        "{s}"
    );
    assert!(!s.contains(r"\u0000"));
}

#[test]
fn error_envelopes() {
    let chat = r#"{"max_tokens":16384}"#;
    assert_eq!(
        ask(Chat, chat, "max_tokens must be less than 8192 (2013)").now,
        [Fact::Output(8192)]
    );
    let validation = r#"{"detail":[{"type":"less_than_equal","loc":["body","max_tokens"],"msg":"Input should be less than or equal to 8192","input":16384}]}"#;
    assert_eq!(ask(Chat, chat, validation).now, [Fact::Output(8192)]);
    let seal = r#"{"error":{"code":"invalid_encrypted_content","message":"bad item"}}"#;
    assert_eq!(
        body(&ask(Responses, r#"{"input":[{"type":"reasoning"}]}"#, seal)),
        json!({"input":[]})
    );
    let relay = json!({"error":{"metadata":{"raw":json!({"error":{"message":"gpt-6.1-sol does not support reasoning effort \"none\"; use low, medium, high"}}).to_string()}}});
    assert_eq!(body(&ask(Messages, OFF, &relay.to_string())), json!({}));
    let array = r#"[{"error":{"message":"\u601d\u8003\u4e0d\u53ef\u5173\u95ed"}}]"#;
    assert_eq!(ask(Messages, OFF, array).now, [Fact::Off]);
}

#[test]
fn parenthesized_limits() {
    let request = r#"{"max_tokens":200000}"#;
    for msg in [
        "max_tokens exceeds the model limit (8192)",
        "max_tokens (200000) exceeds the maximum (8192)",
        "max_tokens (8192)",
        "max_tokens: 200000 (8192)",
        "max_tokens: 16384 exceeds maximum (8192)",
        "max_tokens: 16384 (8192 allowed)",
        "max_tokens exceeds the model limit (8192) (2013)",
        "max_tokens must be less than 8192 ( 2013 )",
        "max_tokens limit (8192) (code 1210)",
    ] {
        let d = ask(Chat, request, msg);
        assert_eq!(d.now, [Fact::Output(8192)], "{msg}");
        assert_eq!(body(&d), json!({"max_tokens":8192}));
    }
    for msg in ["max_tokens error (1210)", "max_tokens status (1500)"] {
        let d = ask(Chat, request, msg);
        assert!(d.body.is_none() && d.now.is_empty(), "{msg}");
    }
}

const MANDATORY: &str = "Reasoning is mandatory for this endpoint and cannot be disabled.";

#[test]
fn reasoning_parameter() {
    let chat = r#"{"reasoning":{"enabled":false,"summary":"auto"},"reasoning_effort":"none"}"#;
    for param in ["reasoning", "reasoning.effort", "reasoning_effort"] {
        let msg = json!({"error":{"param":param,"message":MANDATORY}}).to_string();
        let d = ask(Chat, chat, &msg);
        assert_eq!(body(&d), json!({"reasoning":{"summary":"auto"}}));
        assert!(d.now.is_empty());
        let d = ask(Responses, LEVEL, &msg);
        assert_eq!(d.now, [Fact::Off]);
        assert_eq!(body(&d), json!({"reasoning":{"effort":"low"}}));
    }
    for param in ["messages[1].reasoning_content", "reasoning.summary"] {
        let msg = json!({"error":{"param":param,"message":MANDATORY}}).to_string();
        for d in [ask(Chat, chat, &msg), ask(Responses, LEVEL, &msg)] {
            assert!(d.body.is_none() && d.now.is_empty(), "{param}");
        }
    }
}

#[test]
fn stream_reasoning_parameter() {
    let s = sent(br#"{"reasoning":{"effort":"none"}}"#);
    for param in [
        "reasoning",
        "messages[1].reasoning_content",
        "reasoning.summary",
    ] {
        let error = json!({"error":{"param":param,"message":NONE}});
        for event in [error.clone(), json!({"response":error})] {
            let msg = event.to_string();
            let d = Budget::default().stream(route(Responses), s, err(&msg), None);
            if param == "reasoning" {
                assert_eq!(d.now, [Fact::Off]);
                assert_eq!(body(&d), json!({"reasoning":{"effort":"low"}}));
            } else {
                assert!(d.body.is_none() && d.now.is_empty(), "{msg}");
            }
        }
    }
    for text in [MANDATORY, "Invalid value. Use low, medium or high."] {
        let msg = json!({"error":{"param":"reasoning","message":text}}).to_string();
        assert!(!effort::stream(err(&msg), "none", None));
    }
}

#[test]
fn level_parameter_and_unrelated_errors() {
    let m = r#"{"error":{"param":"reasoning.effort","message":"Invalid value. Use low, medium or high."}}"#;
    assert!(effort::stream(err(m), "none", None));
    assert_eq!(ask(Responses, LEVEL, m).now, [Fact::Off]);
    let history = r#"{"error":{"param":"reasoning.effort","message":"The reasoning is missing"}}"#;
    assert!(ask(Responses, LEVEL, history).body.is_none());
    let other = r#"{"error":{"param":"text.verbosity","message":"Unsupported value: 'minimal' is not supported. Use low, medium, high."}}"#;
    assert!(ask(Responses, LEVEL, other).body.is_none());
    assert!(!effort::stream(err(other), "minimal", None));
}

#[test]
fn moved_definition_keeps_raw_numbers() {
    let raw=br#"{"messages":[{"role":"assistant","content":[{"type":"tool_addition","tool":{"type":"tool_definition","definition":{"name":"f","schema":{"const":18446744073709551620}}}}]}]}"#;
    let (out, _) = prepare(route(Messages), sent(raw), &[Fact::Shape(Shape::Deferred)]);
    let s = String::from_utf8(out.into_owned()).unwrap();
    assert!(
        s.contains(r#"{"name":"f","schema":{"const":18446744073709551620}}"#),
        "{s}"
    );
    assert!(!s.contains(r"\u0000"));
}

#[test]
fn marker_collisions_and_reverse_spelling() {
    let raw =
        br#"{"messages":[{"role":"user","\u00000":"mine","content":"x","output_config":{}}]}"#;
    let (bytes, _) = prepare(
        route(Messages),
        sent(raw),
        &[Fact::Shape(Shape::TurnEffort)],
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"messages":[{"role":"user","\0\u{30}":"mine","content":"x"}]})
    );
    let d = ask(
        Chat,
        r#"{ "max_completion_tokens" : 8 }"#,
        "Use max_tokens instead",
    );
    assert_eq!(d.body.unwrap(), br#"{ "max_tokens" : 8 }"#);
}

#[test]
fn reference_distance_and_direction() {
    for m in [
        "unsupported tool_reference".to_owned(),
        format!("got{}tool_reference", " ".repeat(40)),
    ] {
        assert_eq!(ask(Messages, REF, &m).now, [Fact::Shape(Shape::Refs)]);
    }
    for m in [
        "gotten tool_reference".to_owned(),
        "got other_tool_reference".to_owned(),
        format!("got{}tool_reference", " ".repeat(41)),
    ] {
        assert!(ask(Messages, REF, &m).body.is_none());
    }
}

#[test]
fn seal_distance() {
    let raw = r#"{"input":[{"type":"reasoning"}]}"#;
    for n in [40, 41] {
        let m = format!("could not decrypt{}encrypted content", " ".repeat(n));
        assert_eq!(ask(Responses, raw, &m).body.is_some(), n == 40);
        let m = format!(
            "encrypted content{}could not be verified",
            " ".repeat(n + 40)
        );
        assert_eq!(ask(Responses, raw, &m).body.is_some(), n == 40);
    }
}

#[test]
fn rollback_ultra() {
    let baseline = br#"{ "input":[{}],"reasoning":{"effort":"ultra"} }"#;
    let current=br#"{"input":[{}, {"type":"configuration_update","reasoning":{"effort":"max"}}],"reasoning":{"effort":"high"}}"#;
    let d = Budget::default().decide(
        route(Responses),
        Sent {
            before_updates: Some(baseline),
            ..sent(current)
        },
        err("invalid configuration_update"),
    );
    assert_eq!(d.body.unwrap(), baseline);
}

#[test]
fn speculative_none_keeps_unrelated_retries() {
    let first = Budget::default().decide(
        route(Chat),
        Sent {
            chat_only: true,
            ..sent(br#"{"tools":[{}],"store":true,"reasoning_effort":"high"}"#)
        },
        err("tools with reasoning_effort are not supported here, set reasoning_effort to 'none'"),
    );
    let second = first.next.decide(
        route(Chat),
        sent(first.body.as_ref().unwrap()),
        err("Unknown field 'store'"),
    );
    assert_eq!(
        body(&second),
        json!({"tools":[{}],"reasoning_effort":"none"})
    );
    assert_eq!(second.next.attempts(), 2);
    let last = second
        .next
        .decide(route(Chat), sent(second.body.as_ref().unwrap()), err(NONE));
    assert!(last.restore_tools_error && last.body.is_none());
}

#[test]
fn held_status_and_tools() {
    let b = Budget::default();
    let s = sent(br#"{"input":[{"type":"reasoning"}]}"#);
    let seal = "invalid encrypted content";
    for (status, named) in [(502, Some(502)), (429, None), (200, None)] {
        let d = b.stream(
            route(Responses),
            s,
            Refusal {
                status,
                message: seal,
            },
            named,
        );
        assert!(d.body.is_none() && d.seal.is_none());
    }
    assert!(
        b.decide(
            route(Responses),
            s,
            Refusal {
                status: 200,
                message: seal
            }
        )
        .body
        .is_none()
    );
    let msg = err("thinking.type must be enabled");
    let d = b.stream(
        route(Chat),
        Sent {
            translated_turn: true,
            ..sent(b"{}")
        },
        msg,
        None,
    );
    assert_eq!(body(&d)["reasoning_effort"], "low");
    assert_eq!(d.now, [Fact::Enabled]);
    assert!(b.stream(route(Chat), sent(b"{}"), msg, None).body.is_none());
    let trial = b.decide(
        route(Chat),
        Sent {
            chat_only: true,
            ..sent(br#"{"tools":[{}],"reasoning_effort":"high"}"#)
        },
        err("tools with reasoning_effort are not supported, set reasoning_effort to 'none'"),
    );
    let d = trial.next.stream(
        route(Chat),
        sent(trial.body.as_ref().unwrap()),
        Refusal {
            status: 502,
            message: "Reasoning cannot be disabled",
        },
        None,
    );
    assert!(d.restore_tools_error && d.body.is_none());
}

#[test]
fn explicit_targets() {
    for raw in nested("reasoning.effort", "Invalid value. Use low or medium.") {
        assert!(
            matches!(effort::account(route(Responses),err(&raw),"high",&[]),Some(Fact::Account{refused,..}) if refused==["high"])
        );
    }
    for raw in nested("reasoning", "Unsupported value: 'high' is not supported.") {
        assert!(effort::account(route(Responses), err(&raw), "high", &[]).is_none());
    }
    let echoed = r#"{"role":"user","content":"hi","message":"max_tokens limit 8192"}"#;
    assert!(ask(Chat, ASK, echoed).body.is_none());
    let nested_loc = r#"{"detail":[{"loc":["body","text","verbosity"],"msg":"Unsupported value: 'minimal' is not supported. Use low, medium, high."}]}"#;
    assert!(ask(Responses, LEVEL, nested_loc).now.is_empty());
    let p = r#"{"error":{"code":"unsupported_value","param":"store","message":"Unknown field 'store'"}}"#;
    assert!(ask(Responses, r#"{"store":true}"#, p).body.is_none());
}

#[test]
fn raw_carrier_and_model_code() {
    let msg =
        r#"{"error":{"metadata":{"raw":{"message":"max_tokens limit 8192"},"provider":"relay"}}}"#;
    assert_eq!(err(msg).parse().message(), "max_tokens limit 8192");
    assert_eq!(ask(Chat, ASK, msg).now, [Fact::Output(8192)]);
    let channel = |message| {
        endpoint(
            Refusal {
                status: 404,
                message,
            },
            true,
        )
    };
    assert_eq!(
        channel(r#"{"error":{"code":"model_not_found","message":"missing under group"}}"#),
        Some(Fact::NoChannel)
    );
    assert_eq!(
        channel(r#"{"error":{"code":"not_found","message":"missing under group"}}"#),
        None
    );
}

#[test]
fn history_outside_dom_range() {
    let raw = br#"{"messages":[{"role":"user","data":1e400}],"store":true}"#;
    let expected = br#"{"messages":[{"role":"user","data":1e400}]}"#;
    let r = route(Chat);
    let (prepared, _) = prepare(r, sent(raw), &[Fact::Optional("store")]);
    assert_eq!(&*prepared, expected);
    let d = Budget::default().decide(r, sent(raw), err("Unknown field 'store'"));
    assert_eq!(d.body.as_deref(), Some(expected.as_slice()));
}

#[test]
fn thread_level_after_downgrade() {
    let mut t = Threads::default();
    let ctx = || Update {
        route: route(Responses),
        conversation: "c",
        vendor: Vendor::Codex,
        enabled: true,
    };
    let turn = |e: &str, n: usize| {
        serde_json::to_vec(
            &json!({"reasoning":{"effort":e},"input":vec![json!({"role":"user"});n]}),
        )
        .unwrap()
    };
    assert!(t.prepare(ctx(), &turn("ultra", 1), 0).is_none());
    let lower = t.prepare(ctx(), &turn("low", 2), 1).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&lower).unwrap()["input"][1]["reasoning"]["effort"],
        "low"
    );
    let raised = t.prepare(ctx(), &turn("ultra", 3), 2).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&raised).unwrap()["input"][3]["reasoning"]["effort"],
        "max"
    );
    let mut client: Value = serde_json::from_slice(&turn("low", 4)).unwrap();
    client["input"][3] = json!({"type":"configuration_update","reasoning":{"effort":"low"}});
    assert!(
        t.prepare(ctx(), &serde_json::to_vec(&client).unwrap(), 3)
            .is_none()
    );
    assert!(t.prepare(ctx(), &turn("low", 5), 4).is_none());
}

#[test]
fn nested_and_escaped_rename() {
    let raw = r#"{"max_\u0074okens":10,"max_tokens":20,"messages":[{"max_tokens":4}]}"#;
    assert_eq!(
        body(&ask(Chat, raw, "use max_completion_tokens")),
        json!({"max_completion_tokens":20,"messages":[{"max_tokens":4}]})
    );
}
