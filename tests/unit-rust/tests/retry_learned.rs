use moepie_gateway::retry::{prefill::Shape::*, *};
use moepie_protocol::Protocol::{self, *};
use serde_json::{Value, json};
fn route(wire: Protocol) -> Route<'static> {
    Route {
        provider: "p",
        model: "m",
        wire,
        key_id: None,
        account: Some("a"),
    }
}
fn sent(body: &[u8]) -> Sent<'_> {
    Sent {
        body,
        ..Sent::default()
    }
}
fn err(message: &str) -> Refusal<'_> {
    Refusal {
        status: 422,
        message,
    }
}
fn ask(v: &Value, msg: &str) -> Decision {
    Budget::default().decide(
        route(Messages),
        sent(&serde_json::to_vec(v).unwrap()),
        err(msg),
    )
}
fn got(d: &Decision) -> Value {
    serde_json::from_slice(d.body.as_ref().unwrap()).unwrap()
}
#[test]
fn prefill() {
    let request = sent(br#"{"messages":[{"role":"assistant","content":"begin"}]}"#);
    let msg = err("This model does not support assistant message prefill");
    let b = Budget::default();
    assert!(b.decide(route(Messages), request, msg).body.is_none());
    let x = Sent {
        translated_turn: true,
        compact: true,
        ..request
    };
    let d = b.decide(route(Messages), x, msg);
    assert_eq!(d.now, [Fact::Prefill]);
    assert_eq!(got(&d)["messages"][1]["content"], prefill::SUMMARY);
    assert!(
        b.decide(
            route(Messages),
            Sent {
                resuming: true,
                ..x
            },
            msg
        )
        .body
        .is_none()
    );
    assert_eq!(serde_json::from_slice::<Value>(&prepare(route(Messages),request,&d.now).0).unwrap()["messages"].as_array().unwrap().len(),1);
    let d = b.decide(route(Chat), request, msg);
    assert_eq!(d.on_success, [Fact::Prefill]);
    assert_eq!(
        got(&d)["messages"][1],
        json!({"role":"user","content":"Continue."})
    );
    let d = b.decide(
        route(Responses),
        sent(br#"{"input":[{"role":"assistant","type":"message"}]}"#),
        err("does not support prefill"),
    );
    assert_eq!(
        got(&d)["input"][1],
        json!({"type":"message","role":"user","content":[{"type":"input_text","text":"Continue."}]})
    );
    for body in [
        r#"{"messages":[{"role":"assistant","tool_calls":[{}]}]}"#,
        r#"{"messages":[{"role":"user"}]}"#,
        r#"{"messages":[{"role":"assistant","type":"function_call"}]}"#,
        r#"{"messages":[{"role":"assistant","content":[{"type":"tool_use"}]}]}"#,
    ] {
        assert!(
            b.decide(route(Chat), sent(body.as_bytes()), msg)
                .body
                .is_none()
        );
    }
    let gem = err("Requests ending with a model turn are not supported");
    let d=b.decide(route(Gemini),sent(br#"{"contents":[{"role":"model","parts":[{"text":"before"},{"functionResponse":{}},{"text":"after"}]}]}"#),gem);
    assert_eq!(
        got(&d)["contents"],
        json!([{"role":"model","parts":[{"text":"before"}]},{"role":"user","parts":[{"functionResponse":{}}]},{"role":"user","parts":[{"text":"after"}]}])
    );
    for body in [
        r#"{"contents":[{"role":"model","parts":[{"functionCall":{}}]}]}"#,
        r#"{"contents":[{"role":"user"}]}"#,
    ] {
        assert!(
            b.decide(route(Gemini), sent(body.as_bytes()), gem)
                .body
                .is_none()
        );
    }
    let d = b.decide(
        route(Gemini),
        sent(br#"{"contents":[{"role":"model"}]}"#),
        gem,
    );
    assert_eq!(got(&d)["contents"][1]["parts"][0]["text"], "Continue.");
}
#[test]
fn gemini_wire() {
    let msg = err("Requests ending with a model turn are not supported");
    let b = Budget::default();
    let plain = sent(br#"{"contents":[{"parts":[{"text":"x"}],"role":"model"}]}"#);
    let d = b.decide(route(Gemini), plain, msg);
    assert_eq!(d.body.unwrap(),br#"{"contents":[{"parts":[{"text":"x"}],"role":"model"},{"role":"user","parts":[{"text":"Continue."}]}]}"#);
    let tools=sent(br#"{"contents":[{"role":"model","parts":[{"text":"x"},{"functionResponse":{"id":18446744073709551619}}]}]}"#);
    let out = prepare(route(Gemini), tools, &d.on_success).0;
    assert_eq!(&*out,br#"{"contents":[{"role":"model","parts":[{"text":"x"}]},{"role":"user","parts":[{"functionResponse":{"id":18446744073709551619}}]}]}"#);
}
#[test]
fn cut_refusal() {
    let s = Sent {
        resuming: true,
        ..sent(br#"{"messages":[{"role":"assistant","content":"a"}]}"#)
    };
    let d = Budget::default().decide(route(Messages), s, err("does not support prefill"));
    assert!(d.body.is_none());
    assert_eq!(d.now, [Fact::Prefill]);
    let d = Budget::default().decide(
        route(Messages),
        Sent {
            body: br#"{"messages":[{"role":"user"}]}"#,
            ..s
        },
        err("does not support prefill"),
    );
    assert!(d.now.is_empty());
}

#[test]
fn display_and_turns() {
    let v = json!({"thinking":{"type":"adaptive","display":"highlights"},"safeguards":{},"system":"top","output_config":{"effort":"high"},"messages":[{"role":"system","content":[],"output_config":{}},{"role":"system","content":"keep","output_config":{}},{"role":"user","content":"x"}]});
    let d = ask(
        &v,
        "thinking.adaptive.display: Input should be 'summarized'; messages.0.output_config: Extra inputs are not permitted; safeguards: Extra inputs are not permitted",
    );
    assert_eq!(
        d.now,
        [
            Fact::Shape(NewDisplay),
            Fact::Shape(Safeguards),
            Fact::Shape(TurnEffort)
        ]
    );
    let next = got(&d);
    assert_eq!(next["thinking"]["display"], "summarized");
    assert!(next.get("safeguards").is_none());
    assert_eq!(next["output_config"], v["output_config"]);
    assert_eq!(
        next["messages"],
        json!([{"role":"system","content":"keep"},{"role":"user","content":"x"}])
    );
    let d = ask(&next, "Invalid input at messages.0.role");
    assert_eq!(
        got(&d)["system"],
        json!([{"type":"text","text":"top"},{"type":"text","text":"keep"}])
    );
    assert_eq!(got(&d)["messages"], json!([{"role":"user","content":"x"}]));
    assert!(
        ask(&next, "Invalid input at messages.1.role")
            .body
            .is_none()
    );
    assert_eq!(
        ask(&v, "Invalid input at thinking").now,
        [Fact::Shape(NewDisplay)]
    );
    assert_eq!(
        ask(&next, "Invalid input at thinking").now,
        [Fact::Shape(Thinking)]
    );
    assert_eq!(
        got(&ask(
            &v,
            "thinking.adaptive.display: Extra inputs are not permitted"
        ))["thinking"],
        json!({"type":"adaptive"})
    );
    for input in [
        "thinking.display",
        "thinking[0]",
        "thinking_extra",
        "thinking.budget_tokens",
    ] {
        assert!(ask(&v, &format!("Invalid input at {input}")).body.is_none());
    }
    let mut budget = Budget::default();
    let raw = serde_json::to_vec(&v).unwrap();
    for i in 0..4 {
        let d = budget.decide(
            route(Messages),
            sent(&raw),
            err("Invalid input at thinking"),
        );
        assert_eq!(d.body.is_some(), i < 3);
        budget = d.next;
    }
}
#[test]
fn betas() {
    let lines = ["new".to_string(), "safe".into()];
    let s = Sent {
        betas: &lines,
        ..sent(br#"{"anthropic_beta":["old","ok"]}"#)
    };
    let msg = err("Unexpected value(s) `new`, `old` and `absent` for the `anthropic-beta` header");
    let d = Budget::default().decide(route(Messages), s, msg);
    assert_eq!(d.now, [Fact::Beta("new".into()), Fact::Beta("old".into())]);
    assert_eq!(d.betas, ["safe"]);
    assert_eq!(got(&d)["anthropic_beta"], json!(["ok"]));
    assert_eq!(
        prepare(route(Messages), s, &d.now),
        (std::borrow::Cow::Owned(d.body.unwrap()), d.betas)
    );
    let s = Sent {
        betas: &lines,
        ..sent(b"{ }")
    };
    let d = Budget::default().decide(route(Messages), s, msg);
    assert_eq!(d.body.unwrap(), s.body);
    assert_eq!(d.betas, ["safe"]);
    assert!(Budget::default().decide(route(Chat), s, msg).body.is_none());
    for msg in [
        "Unexpected value `absent` for the `anthropic_beta`",
        "Unexpected value `new` for the `other`",
    ] {
        assert!(
            Budget::default()
                .decide(route(Messages), s, err(msg))
                .body
                .is_none()
        );
    }
}
#[test]
fn reference_tools() {
    let v = json!({"tools":[{"name":"f","defer_loading":true},{"name":"g","defer_loading":true}],"messages":[{"content":[{"type":"tool_addition","tool":{"type":"tool_definition","definition":{"name":"h"}}},{"type":"tool_removal"}]},{"content":[{"type":"tool_result","content":[{"type":"tool_reference","tool_name":"f"}]}]}]});
    let d = ask(&v, "messages[0].content: unknown variant `tool_addition`");
    assert_eq!(d.now, [Fact::Shape(Deferred)]);
    assert_eq!(got(&d)["tools"][2], json!({"name":"h"}));
    assert_eq!(got(&d)["messages"][0], v["messages"][1]);
    let d = ask(&v, "missing field `content`");
    assert_eq!(d.now, [Fact::Shape(RefsOnly)]);
    assert_eq!(
        got(&d)["messages"][1]["content"][0]["content"][1]["type"],
        "tool_reference"
    );
    for msg in [
        "got 'tool_reference'",
        "unknown variant `tool_reference`, expected `text`",
        "content type tool_reference is not supported",
    ] {
        let d = ask(&v, msg);
        assert_eq!(d.now, [Fact::Shape(Refs)]);
        assert_eq!(
            got(&d)["tools"],
            json!([{"name":"f"},{"name":"g","defer_loading":true}])
        );
        assert_eq!(
            got(&d)["messages"][1]["content"][0]["content"],
            json!([{"type":"text","text":"Tool f is loaded and can be called now."}])
        );
    }
    for msg in [
        "unknown variant `tool_definition`, expected `tool_reference`",
        "missing field `id`",
        "tool_reference",
    ] {
        assert!(ask(&v, msg).body.is_none());
    }
}
#[test]
fn bound_thinking() {
    let v = json!({"messages":[{"content":[{"type":"thinking","signature":"first"},{"type":"thinking","signature":"bad"},{"type":"text","text":"ok"}]},{"content":[{"type":"redacted_thinking","data":"late"}]},{"content":[{"type":"tool_use"}]}]});
    let d = ask(
        &v,
        "messages.0.content.1: Invalid `signature` in `thinking` block",
    );
    assert_eq!(d.now.len(), 2);
    assert_eq!(
        got(&d)["messages"],
        json!([{"content":[{"type":"thinking","signature":"first"},{"type":"text","text":"ok"}]},{"content":[{"type":"tool_use"}]}])
    );
    let r = route(Messages);
    let mut t = Table::default();
    t.remember(r, &d.now, 0);
    assert_eq!(
        t.known(
            Route {
                model: "other",
                ..r
            },
            1
        ),
        d.now
    );
    assert!(
        t.known(
            Route {
                account: Some("b"),
                ..r
            },
            1
        )
        .is_empty()
    );
    assert_eq!(
        prepare(r, sent(&serde_json::to_vec(&v).unwrap()), &t.known(r, 1))
            .0
            .into_owned(),
        d.body.unwrap()
    );
    for msg in [
        "messages.8.content.2: bound to a different conversation",
        "Invalid data in redacted_thinking block",
        "not created in this conversation",
    ] {
        assert_eq!(ask(&v, msg).now.len(), 3);
    }
    assert!(ask(&v, "thinking must be passed back").body.is_none());
}
#[test]
fn scopes() {
    let r = route(Chat);
    let mut t = Table::default();
    t.remember(
        r,
        &[
            Fact::Prefill,
            Fact::Optional("store"),
            Fact::Sampling("top_p"),
            Fact::Output(4096),
            Fact::Token("max_tokens"),
            Fact::NoChannel,
        ],
        10,
    );
    let other = Route {
        model: "other",
        ..r
    };
    assert_eq!(
        t.known(other, 10),
        [Fact::Optional("store"), Fact::Token("max_tokens")]
    );
    assert!(t.known(Route { provider: "q", ..r }, 10).is_empty());
    assert_eq!(
        t.known(route(Responses), 10),
        [Fact::Sampling("top_p"), Fact::Output(4096)]
    );
    assert!(t.known(r, 300009).contains(&Fact::NoChannel));
    assert!(!t.known(r, 300010).contains(&Fact::NoChannel));
    t.remember(
        r,
        &[
            Fact::Endpoint,
            Fact::NoChannel,
            Fact::Output(8192),
            Fact::Token("max_completion_tokens"),
        ],
        20,
    );
    let known = t.known(r, 30);
    assert!(known.contains(&Fact::Endpoint));
    assert!(!known.contains(&Fact::NoChannel));
    assert!(known.contains(&Fact::Output(4096)));
    assert!(!known.contains(&Fact::Token("max_tokens")));
    let body = sent(br#"{"max_tokens":5000,"top_p":0.2,"store":true}"#);
    assert_eq!(
        prepare(r, body, &known).0.as_ref(),
        br#"{"max_completion_tokens":4096}"#
    );
    assert!(t.known(r, 86_400_020).is_empty());
    assert_eq!(prepare(r, body, &[]).0, body.body);
    for i in 0..=learned::LIMIT {
        t.remember(r, &[Fact::Beta(i.to_string())], 90_000_000);
    }
    let facts = t.known(r, 90_000_000);
    assert_eq!(facts.len(), learned::LIMIT);
    assert_eq!(facts.first(), Some(&Fact::Beta("1".into())));
}
#[test]
fn channels() {
    let missing = Refusal {
        status: 404,
        message: r#"{"error":{"type":"model_not_found","message":"under group a"}}"#,
    };
    assert_eq!(endpoint(missing, true), Some(Fact::NoChannel));
    assert_eq!(endpoint(missing, false), None);
    assert_eq!(
        endpoint(
            Refusal {
                status: 503,
                ..missing
            },
            true
        ),
        None
    );
    assert_eq!(
        endpoint(
            Refusal {
                status: 503,
                message: "无可用渠道"
            },
            true
        ),
        Some(Fact::NoChannel)
    );
    assert_eq!(
        endpoint(
            Refusal {
                message: "model not found",
                ..missing
            },
            true
        ),
        None
    );
    assert_eq!(endpoint(err("no available channel"), true), None);
}
