use super::*;

pub(super) const ASK: &str = r#"{"max_tokens":16384}"#;
#[test]
fn inline_and_unknown() {
    for m in [
        r#"{"error":{"message":"max_tokens: 16384 > 8192 (details: {\"code\": 400})"}}"#,
        r#"max_tokens must be <= 8192; payload=[{"role":"user","content":"hi"}]"#,
        r#"{"code":400,"error_msg":"max_tokens must be <= 8192"}"#,
        r#"{"code":400,"reason":"max_tokens limit 8192"}"#,
        r#"{"code":400,"novel":"max_tokens limit 8192"}"#,
        r#"{"error":{"message":"max_tokens"}} limit {"message":"8192"}"#,
    ] {
        assert_eq!(ask(Chat, ASK, m).now, [Fact::Output(8192)], "{m}");
    }
    let mixed = r#"ctx={"model":"glm-5.3"} body={"error":{"message":"\u601d\u8003\u4e0d\u53ef\u5173\u95ed"}}"#;
    assert_eq!(ask(Messages, OFF, mixed).now, [Fact::Off]);
    assert_eq!(
        endpoint(
            Refusal {
                status: 503,
                message: r#"{"code":503,"err":"无可用渠道"}"#
            },
            true
        ),
        Some(Fact::NoChannel)
    );
}
#[test]
fn decoded_text_is_bounded_and_not_empty() {
    for raw in [
        r#"{"code":400,"novel":"limit 8192"}"#,
        r#"{"err":"limit 8192"}"#,
        r#"{"reason":"limit 8192"}"#,
    ] {
        assert_eq!(err(raw).parse().message(), "limit 8192");
    }
    let raw = r#"before {"message":"middle"} after {"code":400}"#;
    let parsed = err(raw).parse();
    for part in ["before", "middle", "after", r#"{"code":400}"#] {
        assert!(parsed.message().contains(part));
    }
    let long = "字".repeat(23000) + "max_tokens limit 8192";
    assert!(err(&long).parse().message().len() <= 65536);
    let mut nested = json!("max_tokens limit 8192");
    for _ in 0..16 {
        nested = json!({"error":nested});
    }
    assert!(ask(Chat, ASK, &nested.to_string()).body.is_none());
    for raw in [
        r#"{"input":"max_tokens limit 8192","error":{"message":"bad request"}}"#,
        r#"[{"role":"user","content":"max_tokens limit 8192"}]"#,
    ] {
        assert!(ask(Chat, ASK, raw).body.is_none());
    }
}
#[test]
fn limit_targets() {
    for m in [
        r#"{"error":{"message":"Must be at most 8192","param":"max_tokens"}}"#,
        r#"{"detail":[{"type":"less_than","loc":["body","max_tokens"],"msg":"Input should be less than 8192","input":16384}]}"#,
        r#"{"response":{"error":{"param":"max_tokens","message":"limit 8192"}}}"#,
    ] {
        let d = Budget::default().decide(
            route(Chat),
            sent(ASK.as_bytes()),
            Refusal {
                status: 422,
                message: m,
            },
        );
        assert_eq!(d.now, [Fact::Output(8192)], "{m}");
    }
    let m = r#"{"error":{"param":"max_tokens","message":"Invalid value"}}"#;
    let d = Budget::default().decide(
        route(Chat),
        Sent {
            filled: Some("max_tokens"),
            ..sent(ASK.as_bytes())
        },
        err(m),
    );
    assert_eq!(d.now, [Fact::Filled]);
    assert_eq!(body(&d), json!({}));
    assert!(ask(Chat, ASK, m).body.is_none());
}
pub(super) fn nested(param: &str, message: &str) -> [String; 2] {
    let error = json!({"error":{"message":message,"param":param}});
    [
        json!({"type":"response.failed","response":error}).to_string(),
        json!({"error":{"metadata":{"raw":error.to_string()}}}).to_string(),
    ]
}
#[test]
fn nested_parameters() {
    for m in nested(
        "text.verbosity",
        "Unsupported value: 'minimal' is not supported. Use low, medium, high.",
    ) {
        assert!(ask(Responses, LEVEL, &m).body.is_none());
        assert!(!effort::stream(err(&m), "minimal", None));
        assert!(effort::account(route(Responses), err(&m), "minimal", &[]).is_none());
    }
    for m in nested(
        "reasoning.effort",
        "Invalid value. Use low, medium or high.",
    ) {
        assert!(effort::stream(err(&m), "minimal", None));
        assert_eq!(ask(Responses, LEVEL, &m).now, [Fact::Off]);
    }
    for m in nested(
        "enable_thinking",
        "The value of the enable_thinking parameter is restricted to True.",
    ) {
        assert_eq!(ask(Messages, OFF, &m).now, [Fact::Off]);
        assert_eq!(
            body(&ask(Chat, r#"{"reasoning_effort":"none"}"#, &m))["reasoning_effort"],
            "low"
        );
    }
}
#[test]
fn escaped_level() {
    let m = r#"{"error":{"message":"upstream 400: gpt-6.1-sol does not support reasoning effort \\\"none\\\"; use low, medium, high"}}"#;
    assert_eq!(ask(Messages, OFF, m).now, [Fact::Off]);
}
#[test]
fn speculative_required() {
    let d = Budget::default().decide(
        route(Chat),
        Sent {
            chat_only: true,
            ..sent(br#"{"reasoning_effort":"high","tools":[{}]}"#)
        },
        err("tools with reasoning_effort are not supported, set reasoning_effort to 'none'"),
    );
    assert_eq!(body(&d)["reasoning_effort"], "none");
    for m in [
        "Reasoning cannot be disabled",
        "K3.1 Pro does not support disabled thinking mode",
        "Reasoning is mandatory for this endpoint and cannot be disabled.",
    ] {
        let next = d
            .next
            .decide(route(Chat), sent(d.body.as_ref().unwrap()), err(m));
        assert!(next.restore_tools_error && next.body.is_none(), "{m}");
    }
}
#[test]
fn cap_boundaries() {
    for name in ["max tokens", "max completion tokens", "max output tokens"] {
        let m = format!("max_tokens {} {name} is at most 8192", "x".repeat(150));
        assert_eq!(ask(Chat, ASK, &m).now, [Fact::Output(8192)]);
    }
    for m in [
        "max_tokens failed to decode: 8192 is the maximum",
        "max_tokens unicode 8192",
    ] {
        assert_eq!(ask(Chat, ASK, m).now, [Fact::Output(8192)]);
    }
    for m in [
        "max_tokens invalid (request_id: 12345)",
        "not_max_tokens limit 8192",
        "max_tokens_other 8192",
    ] {
        assert!(ask(Chat, ASK, m).body.is_none(), "{m}");
    }
}
#[test]
fn unexpected_ref() {
    assert_eq!(
        ask(Messages, REF, "Unexpected 'tool_reference' block").now,
        [Fact::Shape(Shape::Refs)]
    );
    assert!(
        ask(Messages, REF, "invalid: expected 'tool_reference'")
            .body
            .is_none()
    );
}
#[test]
fn unicode_choice() {
    use moepie_protocol::ir::{Choice, Request};
    let req = Request {
        choice: Some(Choice::Required),
        ..Request::default()
    };
    let m = r#"{"error":{"message":"tool_choice: type \u0022tool\u0022 and \u0022any\u0022 are not supported for this model."}}"#;
    assert_eq!(
        Budget::default().unforce(&mut RouteRequest(req), err(m)),
        Some(Fact::Forced)
    );
}
#[test]
fn continued_start() {
    let mut p = plan(
        Rules::new("localhost", "", "kimi"),
        Chat,
        br#"{"messages":[]}"#,
        Cut {
            text: "a",
            ..Cut::default()
        },
    )
    .unwrap();
    assert!(p.echo.filter(Event::Start("new".into())).next().is_none());
}
#[test]
fn opaque_history() {
    let raw = br#"{"input":[ { "text" : "keep", "n":18446744073709551622 } ],"store":true}"#;
    let s = sent(raw);
    let r = route(Responses);
    for facts in [
        vec![],
        vec![Fact::NoChannel],
        vec![Fact::Optional("metadata")],
        vec![Fact::Output(8192)],
    ] {
        let (b, _) = prepare(r, s, &facts);
        assert_eq!(b.as_ptr(), raw.as_ptr());
    }
    let d = Budget::default().decide(r, s, err("Unknown field 'store'"));
    assert_eq!(
        d.body.unwrap(),
        br#"{"input":[ { "text" : "keep", "n":18446744073709551622 } ]}"#
    );
}
#[test]
fn shallow_edits() {
    let raw =
        br#"{"messages":[ { "role" : "user","n":18446744073709551621 } ],"max_tokens":16000}"#;
    let (b, _) = prepare(route(Chat), sent(raw), &[Fact::Output(8192)]);
    assert_eq!(
        &*b,
        br#"{"max_tokens":8192,"messages":[ { "role" : "user","n":18446744073709551621 } ]}"#
    );
    let input=br#"{"input":[{"type":"configuration_update","reasoning":{"effort":"none"}},{ "role" : "assistant", "text":"configuration_update" }],"reasoning":{"effort":"high"}}"#;
    let (b, _) = prepare(route(Responses), sent(input), &[Fact::Off]);
    assert_eq!(&*b,br#"{"input":[{"reasoning":{"effort":"low"},"type":"configuration_update"},{ "role" : "assistant", "text":"configuration_update" }],"reasoning":{"effort":"high"}}"#);
    let (b, _) = prepare(route(Responses), sent(input), &[Fact::Off, Fact::Prefill]);
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["input"][0]["reasoning"]["effort"], "low");
    assert_eq!(v["input"][2]["role"], "user");
    assert_eq!(v["reasoning"]["effort"], "high");
}
#[test]
fn nested_array_echo() {
    let raw = r#"[[{"type":"dict_type","loc":["body","metadata"],"msg":"Input should be a valid dictionary","input":"Unknown name 'metadata': Cannot find field."}]]"#;
    let refusal = Refusal {
        status: 422,
        message: raw,
    };
    let d = Budget::default().decide(route(Responses), sent(br#"{"metadata":true}"#), refusal);
    assert!(d.body.is_none() && d.on_success.is_empty());
    assert_eq!(
        refusal.parse().message(),
        "Input should be a valid dictionary"
    );
    let raw = r#"[[{"message":"max_tokens limit 8192"}]]"#;
    assert_eq!(ask(Chat, ASK, raw).now, [Fact::Output(8192)]);
    assert_eq!(
        err("tools[0] missing").parse().message(),
        "tools[0] missing"
    );
}

#[test]
fn nested_locations() {
    let raw =
        json!({"detail":[{"loc":["body","tools",0,"function","strict"],"type":"extra_forbidden"}]})
            .to_string();
    let m = json!({"error":{"metadata":{"raw":raw}}}).to_string();
    assert_eq!(
        ask(Chat, r#"{"tools":[{"function":{"strict":true}}]}"#, &m).on_success,
        [Fact::Strict]
    );
}
#[test]
fn preserve_budget() {
    let raw = br#"{"max_tokens":32000,"thinking":{"type":"enabled","budget_tokens":16000}}"#;
    let adaptive =
        br#"{"max_tokens":32000,"thinking":{"type":"adaptive"},"output_config":{"effort":"high"}}"#;
    let r = route(Messages);
    let out = prepare(
        r,
        Sent {
            before_adaptive: Some(raw),
            ..sent(adaptive)
        },
        &[Fact::Enabled],
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.0).unwrap(),
        serde_json::from_slice::<Value>(raw).unwrap()
    );
    for original in [raw.as_slice(), adaptive.as_slice()] {
        let out = prepare(r, sent(original), &[Fact::Enabled]);
        assert_eq!(&out.0[..], original);
    }
    let original=br#"{"thinking":{"type":"enabled","budget_tokens":16000},"output_config":{"effort":"high"}}"#;
    let out = prepare(
        r,
        Sent {
            before_adaptive: Some(original),
            ..sent(adaptive)
        },
        &[Fact::Enabled],
    );
    let v: Value = serde_json::from_slice(&out.0).unwrap();
    assert_eq!(v["output_config"]["effort"], "high");
    assert_eq!(v["thinking"]["budget_tokens"], 16000);
}

#[test]
fn usage_snapshots() {
    use moepie_protocol::ir::Usage;
    let prior = Usage {
        input: Some(10),
        output: Some(3),
        cache_read: Some(4),
        cache_write: Some(1),
        cache_write_1h: Some(5),
        reasoning: None,
        ..Usage::default()
    };
    let mut p = plan(
        Rules::new("localhost", "", "kimi"),
        Chat,
        br#"{"messages":[]}"#,
        Cut {
            text: "hello",
            usage: prior,
            ..Cut::default()
        },
    )
    .unwrap();
    let e = &mut p.echo;
    assert!(e.filter(Event::Text("he".into())).next().is_none());
    let first = Usage {
        input: Some(2),
        output: Some(4),
        cache_read: Some(3),
        cache_write: Some(2),
        cache_write_1h: Some(7),
        reasoning: Some(1),
        ..Usage::default()
    };
    let Some(Event::Usage(total)) = e.filter(Event::Usage(first)).next() else {
        panic!()
    };
    assert_eq!(
        (
            total.input,
            total.output,
            total.cache_read,
            total.cache_write,
            total.cache_write_1h,
            total.reasoning
        ),
        (Some(12), Some(7), Some(7), Some(3), Some(12), Some(1))
    );
    let second = Usage {
        output: Some(6),
        ..Usage::default()
    };
    assert!(
        matches!(e.filter(Event::Usage(second)).next(),Some(Event::Usage(u)) if u.output==Some(9) && u.input==Some(12))
    );
    assert_eq!(e.usage().output, Some(9));
    assert_eq!(e.text("llo!"), "!");
}

#[test]
fn resumed_deferred_snapshots_rebase_once_and_keep_cache_evidence() {
    use moepie_protocol::ir::{Deferred, Usage};
    let prior = Usage {
        input: Some(5),
        cache_unknown: true,
        deferred: Some(Deferred {
            input: 7,
            output: 3,
            cache_read: 4,
            cache_write: 1,
        }),
        ..Usage::default()
    };
    let mut echo = plan(
        Rules::new("localhost", "", "kimi"),
        Chat,
        br#"{"messages":[]}"#,
        Cut {
            text: "hello",
            usage: prior,
            ..Cut::default()
        },
    )
    .unwrap()
    .echo;
    let mut observe = |snapshot| {
        let Some(Event::Usage(total)) = echo.filter(Event::Usage(snapshot)).next() else {
            panic!()
        };
        total
    };
    assert!(observe(Usage::default()).cache_not_counted());
    for n in [8, 9, 9] {
        let u = observe(Usage {
            input: Some(4),
            cache_read: Some(2),
            deferred: Some(Deferred {
                input: n,
                output: 1,
                cache_read: 2,
                cache_write: 3,
            }),
            ..Usage::default()
        });
        assert_eq!(u.input, Some(9));
        assert!(!u.cache_not_counted());
        assert_eq!(
            u.deferred,
            Some(Deferred {
                input: 7 + n,
                output: 4,
                cache_read: 6,
                cache_write: 4
            })
        );
    }
    let last = observe(Usage {
        output: Some(9),
        ..Usage::default()
    });
    assert_eq!(last.deferred.unwrap().input, 16);
    assert_eq!(last.output, Some(9));
    assert!(!last.cache_not_counted());
}

#[test]
fn reencode() {
    for (wire, raw, msg) in [
        (
            Chat,
            ASK,
            "maximum context length is 10000 tokens (1808 in the messages, 200000 in the completion)",
        ),
        (
            Chat,
            r#"{"max_tokens":1}"#,
            "max_tokens must be greater than 14",
        ),
        (
            Chat,
            r#"{"reasoning_effort":"none"}"#,
            "Reasoning is mandatory for this endpoint and cannot be disabled.",
        ),
        (Chat, "{}", "Reasoning effort is required"),
        (
            Chat,
            r#"{"tools":[{}],"reasoning_effort":"high"}"#,
            "tools with reasoning_effort are not supported, set reasoning_effort to 'none'",
        ),
        (Messages, OFF, "use thinking.type.between_tools"),
        (
            Responses,
            r#"{"input":[{"type":"reasoning"}]}"#,
            "invalid encrypted content",
        ),
        (
            Responses,
            r#"{"input":[{"type":"compaction","encrypted_content":"e"}]}"#,
            "invalid encrypted content",
        ),
        (
            Chat,
            ASK,
            r#"{"error":{"param":"max_tokens","message":"Invalid value"}}"#,
        ),
        (
            Responses,
            r#"{"store":true,"input":[]}"#,
            "Unknown field 'store'",
        ),
        (
            Responses,
            r#"{"input":[{"type":"configuration_update","reasoning":{"effort":"high"}}]}"#,
            "invalid configuration_update",
        ),
    ] {
        let r = route(wire);
        let s = Sent {
            chat_only: true,
            filled: Some("max_tokens"),
            before_updates: Some(br#"{"input":[],"reasoning":{"effort":"high"}}"#),
            ..sent(raw.as_bytes())
        };
        let d = Budget::default().decide(r, s, err(msg));
        let mut expected = body(&d);
        expected["new"] = true.into();
        let mut encoded: Value = serde_json::from_str(raw).unwrap();
        encoded["new"] = true.into();
        let bytes = serde_json::to_vec(&encoded).unwrap();
        let out = d.replay.apply(r, Sent { body: &bytes, ..s }).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&out.0).unwrap(),
            expected,
            "{msg}"
        );
    }
}

#[test]
fn held_cases() {
    let run = |wire, raw: &str, msg: &str| {
        Budget::default().stream(
            route(wire),
            sent(raw.as_bytes()),
            Refusal {
                status: 502,
                message: msg,
            },
            None,
        )
    };
    assert_eq!(
        body(&run(
            Responses,
            r#"{"input":[{"type":"reasoning"}]}"#,
            r#"{"response":{"error":{"code":"invalid_encrypted_content"}}}"#
        )),
        json!({"input":[]})
    );
    assert_eq!(
        run(Messages, "{}", "thinking.type must be enabled").now,
        [Fact::Enabled]
    );
    assert!(
        matches!(&run(Responses,r#"{"reasoning":{"effort":"high"}}"#,"Unsupported value: 'high' is not supported").now[..],[Fact::Account{refused,..}] if refused==&["high"])
    );
}
