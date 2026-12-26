use super::*;
use envelopes::ASK;

const ORIGINAL: &[u8] = br#"{"thinking":{"type":"enabled","budget_tokens":16000,"display":"highlights"},"max_tokens":32000}"#;
const ADAPTIVE: &[u8] = br#"{"thinking":{"type":"adaptive","display":"highlights"},"output_config":{"effort":"high"},"max_tokens":32000}"#;
const ENABLE: &str = "thinking.type must be enabled";
fn adaptive(bytes: &[u8]) -> Sent<'_> {
    Sent {
        before_adaptive: Some(ORIGINAL),
        ..sent(bytes)
    }
}
fn prepared(bytes: &[u8], facts: &[Fact]) -> Value {
    serde_json::from_slice(&prepare(route(Messages), adaptive(bytes), facts).0).unwrap()
}

#[test]
fn learned_enabled_respects_limits() {
    for limit in [1024, 1025, 8192, 16000, 18000] {
        let mut facts = [Fact::Enabled, Fact::Output(limit)];
        for _ in 0..2 {
            facts.reverse();
            let v = prepared(ADAPTIVE, &facts);
            assert_eq!(v["max_tokens"], limit);
            if limit <= 1024 {
                assert_eq!(v["thinking"], json!({"type":"disabled"}));
            } else {
                assert_eq!(
                    v["thinking"],
                    json!({"type":"enabled","budget_tokens":16000.min(limit-1),"display":"highlights"})
                );
            }
            assert!(v.get("output_config").is_none());
        }
    }
    let bytes = Rules::new("", "", "claude-opus-4-6").body(
        Messages,
        ORIGINAL.to_vec(),
        moepie_protocol::quirks::Options {
            output: Some(8192),
            ..Default::default()
        },
    );
    assert_eq!(
        prepared(&bytes, &[Fact::Enabled])["thinking"]["budget_tokens"],
        8191
    );
}

#[test]
fn learned_enabled_respects_shapes() {
    for shape in [Shape::Display, Shape::NewDisplay, Shape::Thinking] {
        let mut facts = [Fact::Enabled, Fact::Shape(shape)];
        for _ in 0..2 {
            facts.reverse();
            let v = prepared(ADAPTIVE, &facts);
            if shape == Shape::Thinking {
                assert!(v.get("thinking").is_none());
            } else {
                assert_eq!(v["thinking"]["budget_tokens"], 16000);
                assert_eq!(
                    v["thinking"].get("display"),
                    (shape == Shape::NewDisplay).then_some(&json!("summarized"))
                );
            }
        }
    }
}

#[test]
fn enabled_and_limit_in_both_orders() {
    for limit in [1024, 8192] {
        let cap = format!("max_tokens limit {limit}");
        for msgs in [[ENABLE, &cap], [&cap, ENABLE]] {
            let a = Budget::default().decide(route(Messages), adaptive(ADAPTIVE), err(msgs[0]));
            let b = a.next.decide(
                route(Messages),
                adaptive(a.body.as_ref().unwrap()),
                err(msgs[1]),
            );
            let v = body(&b);
            assert_eq!(v["max_tokens"], limit);
            if limit == 1024 {
                assert_eq!(v["thinking"], json!({"type":"disabled"}));
            } else {
                assert_eq!(v["thinking"]["budget_tokens"], 8191);
            }
        }
    }
}

#[test]
fn enabled_after_display_or_thinking_rejection() {
    let r = route(Messages);
    for (kind, expected) in [
        ("Extra inputs are not permitted", Value::Null),
        ("Input should be omitted", json!("summarized")),
    ] {
        for first in [true, false] {
            let (a, b) = if first {
                (
                    ENABLE.to_owned(),
                    format!("thinking.enabled.display: {kind}"),
                )
            } else {
                (
                    format!("thinking.adaptive.display: {kind}"),
                    ENABLE.to_owned(),
                )
            };
            let d = Budget::default().decide(r, adaptive(ADAPTIVE), err(&a));
            let second = d
                .next
                .decide(r, adaptive(d.body.as_ref().unwrap()), err(&b));
            let v = body(&second);
            assert_eq!(v["thinking"]["display"], expected);
            assert_eq!(v["thinking"]["budget_tokens"], 16000);
            let removed = second.next.decide(
                r,
                adaptive(second.body.as_ref().unwrap()),
                err("Invalid input at thinking"),
            );
            assert!(body(&removed).get("thinking").is_none());
            let retry =
                removed
                    .next
                    .decide(r, adaptive(removed.body.as_ref().unwrap()), err(ENABLE));
            assert!(retry.body.is_none());
        }
    }
}

#[test]
fn deleted_or_capped_thinking_without_snapshot() {
    let r = route(Messages);
    let initial = br#"{"max_tokens":32000,"thinking":{"type":"enabled","budget_tokens":16000}}"#;
    for refusal in ["Invalid input at thinking", "max_tokens limit 1024"] {
        let a = Budget::default().decide(r, sent(initial), err(refusal));
        let after = a.body.as_ref().unwrap();
        assert!(a.next.decide(r, sent(after), err(ENABLE)).body.is_none());
        let learned = prepare(r, sent(initial), &[a.now[0].clone(), Fact::Enabled]).0;
        assert_eq!(learned.as_ref(), after);
    }
}

#[test]
fn renamed_fill_replay() {
    let r = route(Chat);
    let s = Sent {
        filled: Some("max_tokens"),
        ..sent(ASK.as_bytes())
    };
    let a = Budget::default().decide(r, s, err("Use max_completion_tokens"));
    assert_eq!(body(&a), json!({"max_completion_tokens":16384}));
    let b = a.next.decide(
        r,
        Sent {
            filled: Some("max_completion_tokens"),
            ..sent(a.body.as_ref().unwrap())
        },
        err(r#"{"error":{"param":"max_completion_tokens","message":"Invalid value"}}"#),
    );
    assert_eq!(body(&b), json!({}));
    let encoded = br#"{"max_tokens":16384,"tool_choice":"auto"}"#;
    let renamed = a.replay.apply(r, sent(encoded)).unwrap().0;
    for filled in [None, s.filled] {
        let out = b
            .replay
            .apply(
                r,
                Sent {
                    filled,
                    ..sent(&renamed)
                },
            )
            .unwrap()
            .0;
        assert_eq!(out, br#"{"tool_choice":"auto"}"#);
    }
}

#[test]
fn enabled_after_earlier_wire_edits() {
    for raw in [
        br#"{"max_tokens":8192}"#.as_slice(),
        br#"{"max_tokens":1024,"thinking":{"type":"disabled"}}"#,
    ] {
        assert_eq!(
            &*prepare(route(Messages), adaptive(raw), &[Fact::Enabled]).0,
            raw
        );
    }
    let equal = br#"{"max_tokens":16000,"thinking":{"type":"adaptive"}}"#;
    assert_eq!(
        prepared(equal, &[Fact::Enabled])["thinking"]["budget_tokens"],
        15999
    );
}

#[test]
fn opaque_target_is_not_a_missing_field() {
    let raw = br#"{"max_tokens":4096,"thinking":{"extra":1e400}}"#;
    assert_eq!(
        &*prepare(route(Messages), sent(raw), &[Fact::Enabled]).0,
        raw
    );
    assert!(
        Budget::default()
            .decide(route(Messages), sent(raw), err(ENABLE))
            .body
            .is_none()
    );
}

#[test]
fn opaque_non_history_numbers() {
    for key in ["metadata", "tools", "custom"] {
        let field = format!(r#""{key}":[ {{ "n" : 1e400 }} ]"#);
        let raw = format!(r#"{{{field},"store":true}}"#);
        let expected = format!("{{{field}}}");
        let d = ask(Chat, &raw, "Unknown field 'store'");
        assert_eq!(d.body.as_deref(), Some(expected.as_bytes()));
        assert_eq!(
            &*prepare(
                route(Chat),
                sent(raw.as_bytes()),
                &[Fact::Optional("store")]
            )
            .0,
            expected.as_bytes()
        );
    }
}
