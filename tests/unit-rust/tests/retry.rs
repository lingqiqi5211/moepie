use moepie_gateway::{affinity::SealKind, retry::*};
use moepie_protocol::{
    Protocol::{self, *},
    ir::*,
};
use serde_json::{Value, json};

fn route(wire: Protocol) -> Route<'static> {
    Route {
        provider: "relay",
        model: "m",
        wire,
        key_id: None,
        account: None,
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
fn decide(wire: Protocol, v: &Value, msg: &str) -> Decision {
    Budget::default().decide(route(wire), sent(&serde_json::to_vec(v).unwrap()), err(msg))
}
fn got(d: &Decision) -> Value {
    serde_json::from_slice(d.body.as_ref().expect("retry")).unwrap()
}
fn unchanged(d: Decision) {
    assert_eq!(d.body, None);
    assert!(d.now.is_empty() && d.on_success.is_empty());
}

#[test]
fn optional() {
    let v = json!({"store":true,"metadata":{"store":false},"service_tier":"priority","prompt_cache_options":{},"prompt_cache_retention":"24h","temperature":0.3,"top_p":1,"messages":[]});
    for msg in [
        "Unknown name \"store\" at '': bad",
        "The property 'store' is not supported",
        "Unsupported parameter: store",
        "Unrecognized request argument supplied: `store`",
        "'store' is unsupported",
        r#"[HTTP 400] {"detail":[{"type":"extra_forbidden","loc":["body","store"],"input":{"metadata":"Unknown name 'metadata'"}},{"type":"dict_type","loc":["body","metadata"]}]}"#,
        r#"{"error":{"metadata":{"raw":"[400] {\"code\":\"unsupported_parameter\",\"param\":\"store\"}"}}}"#,
        r#"[{"type":"extra_forbidden","loc":["store"]}]"#,
    ] {
        let d = decide(Chat, &v, msg);
        assert_eq!(d.on_success, [Fact::Optional("store")], "{msg}");
        assert!(d.now.is_empty());
        let mut target = v.clone();
        target.as_object_mut().unwrap().remove("store");
        assert_eq!(got(&d), target);
    }
    for msg in [
        "Unknown name 'store' at 'metadata'",
        "The model 'store' is not supported",
        "unsupported value: 'store' is not supported",
        "Invalid value for metadata",
        "The input said metadata is not supported",
        "Unsupported parameter: 'messages'",
        "Unknown field 'top'",
        r#"{"param":"model","message":"Unknown name 'store'"}"#,
        r#"{"code":"unsupported_value","param":"service_tier","message":"'priority' is not supported for 'service_tier'"}"#,
        r#"{"type":"extra_forbidden","loc":["body","metadata","store"]}"#,
        r#"{"type":"missing","loc":["body","store"],"message":"Unsupported parameter: store"}"#,
    ] {
        unchanged(decide(Responses, &v, msg));
    }
    for (msg, k) in [
        (
            "prompt_cache_options is not supported on this model",
            "prompt_cache_options",
        ),
        (
            "Codex: Unsupported parameter: prompt_cache_retention",
            "prompt_cache_retention",
        ),
        (
            "relay: 'priority' is not supported for 'service_tier'",
            "service_tier",
        ),
    ] {
        assert_eq!(decide(Responses, &v, msg).on_success, [Fact::Optional(k)]);
    }
    let mixed = decide(
        Chat,
        &v,
        "Unsupported parameter: 'temperature', unsupported field: `top_p`",
    );
    assert_eq!(
        mixed.on_success,
        [Fact::Sampling("temperature"), Fact::Sampling("top_p")]
    );
    unchanged(decide(
        Chat,
        &v,
        r#"{"param":"temperature","code":"unsupported_value","message":"Unsupported parameter: temperature"}"#,
    ));
}

#[test]
fn field_ownership() {
    let s = sent(br#"{"temperature":0.2,"store":true}"#);
    let d = Budget::default().decide(
        route(Chat),
        Sent {
            translated_turn: true,
            ..s
        },
        err("Unsupported parameter: temperature"),
    );
    assert_eq!(d.now, [Fact::Sampling("temperature")]);
    assert!(d.on_success.is_empty());
    assert_eq!(got(&d), json!({"store":true}));
    unchanged(Budget::default().decide(route(Messages), s, err("Unknown field 'store'")));
    unchanged(Budget::default().decide(route(Chat), s, err("Unknown field 'store' at 'tools'")));
}

#[test]
fn strict_and_message() {
    let chat = json!({"tools":[{"function":{"strict":false,"parameters":{"strict":true}}}],"messages":[{"reasoning_details":[{"text":"x"},{"summary":"y"}]},{"reasoning_content":"own","reasoning_details":[{}]}]});
    for msg in [
        "Unsupported Chat Completions API field: tools[0].***.strict",
        "Unknown parameter: 'tools[3].function.strict'.",
        "tools.0.function.strict: Extra inputs are not permitted",
        r#"{"detail":[{"type":"extra_forbidden","loc":["body","tools",0,"function","strict"]}]}"#,
    ] {
        let d = decide(Chat, &chat, msg);
        assert_eq!(d.on_success, [Fact::Strict], "{msg}");
        assert_eq!(
            got(&d)["tools"][0]["function"],
            json!({"parameters":{"strict":true}})
        );
    }
    for msg in [
        "Invalid type for 'tools[0].function.strict': expected boolean",
        "Unsupported parameter: 'strict'",
        "Unknown field 'tools[0].function.parameters'",
    ] {
        unchanged(decide(Chat, &chat, msg));
    }
    let d = decide(Chat, &chat, "the reasoning_details at position 3");
    assert_eq!(
        got(&d)["messages"],
        json!([{"reasoning_content":"xy"},{"reasoning_content":"own"}])
    );
    let msg = r#"{"detail":[{"type":"extra_forbidden","loc":["body","messages",0,"reasoning_content"]},{"type":"extra_forbidden","loc":["messages",0,"reasoning_details"]}]}"#;
    assert_eq!(got(&decide(Chat, &chat, msg))["messages"], json!([{}, {}]));
    unchanged(decide(Responses, &chat, msg));
    let ns = json!({"tools":[{"type":"namespace","tools":[{"strict":true,"name":"f"}]}]});
    assert_eq!(
        got(&decide(
            Responses,
            &ns,
            "Unrecognized request argument supplied: tools[0].strict"
        ))["tools"][0]["tools"][0],
        json!({"name":"f"})
    );
}

#[test]
fn passthrough() {
    let k = "internal_chat_message_metadata_passthrough";
    let v = json!({"input":[{(k):{"x":1,"y":2}},{(k):{"x":3},"id":"same"}],"x":1});
    for msg in [
        format!("Unknown parameter: 'input[3].{k}.x'."),
        format!("[input[0].{k}.x] [unknown_parameter]"),
    ] {
        assert_eq!(
            got(&decide(Responses, &v, &msg)),
            json!({"input":[{(k):{"y":2}},{(k):{},"id":"same"}],"x":1})
        );
        unchanged(decide(Chat, &v, &msg));
    }
    assert_eq!(
        got(&decide(
            Responses,
            &v,
            &format!("Unknown parameter: 'input[1].{k}'")
        ))["input"],
        json!([{}, {"id":"same"}])
    );
    for msg in [
        format!("Invalid type for 'input[0].{k}.x'"),
        format!("Unknown parameter: 'input[0].{k}.z'"),
    ] {
        unchanged(decide(Responses, &v, &msg));
    }
}

#[path = "retry/tools.rs"]
mod tools;

#[test]
fn tokens() {
    let request = sent(br#"{"max_tokens":200000,"other":9}"#);
    let ask = |b: Budget, msg: &str| b.decide(route(Chat), request, err(msg));
    let d = ask(Budget::default(), "please use `max_completion_tokens`");
    assert_eq!(d.now, [Fact::Token("max_completion_tokens")]);
    assert_eq!(got(&d), json!({"max_completion_tokens":200000,"other":9}));
    unchanged(ask(d.next, "use max_completion_tokens"));
    assert_eq!(
        got(&decide(
            Chat,
            &json!({"max_completion_tokens":4,"max_tokens":7}),
            "Use max_tokens"
        )),
        json!({"max_tokens":7})
    );
    let d = ask(
        Budget::default(),
        "max_tokens: 200000 > 64000, context 128000",
    );
    assert_eq!(d.now, [Fact::Output(64000)]);
    let d = ask(d.next, "allowed 512 max_tokens");
    assert_eq!(got(&d)["max_tokens"], 512);
    unchanged(ask(d.next, "max_tokens limit 2048"));
    for s in [
        "max_tokens limit 511",
        "max_tokens invalid",
        "max_tokens limit 200000",
        "input length and max_tokens exceed context limit: 1809 + 30000 > 10000",
    ] {
        unchanged(ask(Budget::default(), s));
    }
    let f = Budget::default().decide(
        route(Chat),
        Sent {
            filled: Some("max_tokens"),
            ..request
        },
        err("max_tokens invalid"),
    );
    assert_eq!(f.now, [Fact::Filled]);
    assert_eq!(got(&f), json!({"other":9}));
    let floor = err("max_tokens must be greater than 14");
    let tiny = sent(br#"{"max_tokens":1}"#);
    let d = Budget::default().decide(route(Chat), tiny, floor);
    assert_eq!(got(&d)["max_tokens"], 15);
    assert!(d.now.is_empty());
    unchanged(d.next.decide(route(Chat), tiny, floor));
    let d = ask(
        Budget::default(),
        "maximum context length is 10000 tokens (1808 in the messages, 200000 in the completion)",
    );
    assert_eq!(got(&d)["max_tokens"], 8192);
    assert!(d.now.is_empty());
    unchanged(ask(
        d.next,
        "input length and `max_tokens` exceed context limit: 1000 + 200000 > 10000",
    ));
    let room =
        "maximum context length is 32768 tokens and your prompt contains at least 769 input tokens";
    assert_eq!(
        got(&decide(Responses, &json!({}), room))["max_output_tokens"],
        31999
    );
    unchanged(decide(Messages, &json!({}), room));
    assert_eq!(
        got(&decide(
            Gemini,
            &json!({"generationConfig":{"other":42}}),
            room
        ))["generationConfig"],
        json!({"maxOutputTokens":31999,"other":42})
    );
    for (n, want) in [
        (1024, json!({"type":"disabled"})),
        (1025, json!({"type":"enabled","budget_tokens":1024})),
    ] {
        let d = decide(
            Messages,
            &json!({"max_tokens":2000,"thinking":{"type":"enabled","budget_tokens":1900}}),
            &format!("max_tokens limit {n}"),
        );
        assert_eq!(got(&d)["thinking"], want);
    }
    unchanged(Budget::default().decide(
        route(Chat),
        Sent {
            count_tokens: true,
            ..request
        },
        err("max_tokens limit 1000"),
    ));
}

#[test]
fn limits_and_status() {
    let mut b = Budget::default();
    for i in 0..MAX_RETRIES {
        let d = b.decide(
            route(Chat),
            sent(br#"{"store":false}"#),
            err("Unknown field 'store'"),
        );
        assert_eq!(got(&d), json!({}));
        b = d.next;
        assert_eq!(b.attempts(), i + 1);
    }
    unchanged(b.decide(
        route(Chat),
        sent(br#"{"store":false}"#),
        err("Unknown field 'store'"),
    ));
    for (wire, body, msg) in [
        (Chat, r#"{"store":true}"#, "Unknown parameter: store"),
        (
            Messages,
            r#"{"thinking":{"type":"disabled"}}"#,
            "Invalid input at thinking",
        ),
        (Chat, r#"{"max_tokens":20000}"#, "max_tokens: limit 9000"),
        (
            Responses,
            r#"{"input":[{"role":"assistant"}]}"#,
            "does not support prefill",
        ),
        (
            Chat,
            r#"{"reasoning_effort":"none"}"#,
            "reasoning effort 'none' invalid, use low, medium",
        ),
    ] {
        for status in [200, 401, 429, 500] {
            unchanged(Budget::default().decide(
                route(wire),
                sent(body.as_bytes()),
                Refusal {
                    status,
                    message: msg,
                },
            ));
        }
    }
    for body in ["[]", "null", "{", "1"] {
        unchanged(Budget::default().decide(
            route(Chat),
            sent(body.as_bytes()),
            err("reasoning effort is required"),
        ));
    }
}

#[test]
fn rename_preserves_wire() {
    let s=sent(br#"{"model":"m", "max_tokens" : 16,"messages":[{"role":"user","content":"<b> max_tokens"}]}"#);
    let d = Budget::default().decide(route(Chat), s, err("Please use max_completion_tokens"));
    assert_eq!(d.body.unwrap(),br#"{"model":"m", "max_completion_tokens" : 16,"messages":[{"role":"user","content":"<b> max_tokens"}]}"#);
    unchanged(decide(
        Chat,
        &json!({"messages":[{"max_tokens":1}]}),
        "use max_completion_tokens",
    ));
}

#[test]
fn opaque_fields() {
    let raw = br#"{"store":true,"messages":[{"content":"A","id":18446744073709551619}],"tools":[{"function":{"strict":true,"parameters":{"example":1234567890123456789012}}}]}"#;
    let s = sent(raw);
    let b = Budget::default();
    let d = b.decide(route(Chat), s, err("Unknown field 'store'"));
    let x = String::from_utf8(d.body.unwrap()).unwrap();
    assert!(
        x.contains("18446744073709551619") && x.contains("1234567890123456789012"),
        "{x}"
    );
    let d = b.decide(
        route(Chat),
        s,
        err("Unknown parameter: 'tools[0].function.strict'"),
    );
    assert!(
        String::from_utf8(d.body.unwrap())
            .unwrap()
            .contains("1234567890123456789012")
    );
}

#[test]
fn location_and_value_guards() {
    let v = json!({"store":true,"tools":[{"type":"function","strict":true}],"max_tokens":2000});
    for msg in [
        "Unsupported field 'store' at 'input': bad",
        r#"{"type":"invalid_type","message":"tools.0.strict not supported"}"#,
        r#"{"error":{"message":"Unknown parameter: 'tools[0].strict'."}}"#,
    ] {
        if msg.contains("Unknown parameter") {
            assert_eq!(decide(Responses, &v, msg).on_success, [Fact::Strict]);
        } else {
            unchanged(decide(Responses, &v, msg));
        }
    }
    unchanged(decide(Chat, &v, "max_tokens must be at least 1024"));
    let v = json!({"messages":[{"reasoning":"why","reasoning_details":[{}]}]});
    assert_eq!(
        got(&decide(Chat, &v, "the reasoning_details at position 0"))["messages"][0],
        json!({"reasoning_content":"why"})
    );
}

#[test]
fn seals_and_vertex() {
    let msg = err("The encrypted content for item rs_1 could not be verified.");
    let r = route(Responses);
    let raw =
        br#"{"input":[{"type":"reasoning"},{ "type":"message", "id":18446744073709551619 }]}"#;
    let kept = Budget::default().decide(r, sent(raw), msg);
    assert_eq!(
        kept.body.unwrap(),
        br#"{"input":[{ "type":"message", "id":18446744073709551619 }]}"#
    );
    let s=sent(br#"{"input":[{"type":"reasoning"},{"type":"compaction_summary","encrypted_content":"token"},{"type":"message"}]}"#);
    let d = Budget::default().decide(r, s, msg);
    assert!(d.seal == Some(SealKind::Reasoning));
    assert_eq!(got(&d)["input"].as_array().unwrap().len(), 2);
    let next = sent(d.body.as_ref().unwrap());
    for s in [
        Sent {
            checkpoint: true,
            ..next
        },
        Sent {
            native_compaction: true,
            ..next
        },
    ] {
        unchanged(d.next.decide(r, s, msg));
    }
    let second = d.next.decide(r, next, err("invalid encrypted summary"));
    assert!(second.seal == Some(SealKind::Compaction));
    assert_eq!(got(&second), json!({"input":[{"type":"message"}]}));
    unchanged(second.next.decide(r, s, msg));
    unchanged(Budget::default().decide(route(Chat), s, msg));
    let mut b = Budget::default();
    let candidate = || {
        let mut req = Request::default();
        let mut call = Part::from(Content::Call {
            id: "id".into(),
            name: "f".into(),
            arguments: "{}".into(),
        });
        call.signature = Some(Opaque {
            issuer: "gemini".into(),
            data: "abc".into(),
        });
        req.turns.push(Turn {
            role: Role::Assistant,
            parts: vec![call],
        });
        RouteRequest(req)
    };
    let mut req = candidate();
    assert!(!b.vertex(&mut req, err("invalid request")));
    let invalid = err("Invalid thought signature");
    assert!(b.vertex(&mut req, invalid));
    assert!(req.0.turns[0].parts[0].signature.is_none());
    assert!(!b.vertex(&mut req, invalid));
    // A rebuilt request may carry the original signature again. Its budget
    // still belongs to the same attempt, even with a fresh request body.
    assert!(!b.vertex(&mut candidate(), invalid));
    assert_eq!(b.attempts(), 1);
    let mut next = candidate();
    let mut next_budget = Budget::default();
    assert_eq!(
        next.0.turns[0].parts[0].signature.as_ref().unwrap().data,
        "abc"
    );
    assert!(next_budget.vertex(&mut next, invalid));
    assert!(next.0.turns[0].parts[0].signature.is_none());
}
