use super::*;
use moepie_protocol::ir::{Choice, Request, Tool};

fn request(choice: Choice) -> Request {
    Request {
        choice: Some(choice),
        tools: ["read", "todo"]
            .map(|name| Tool {
                name: name.into(),
                description: String::new(),
                schema: None,
                strict: None,
                cache: None,
            })
            .into(),
        ..Request::default()
    }
}

#[test]
fn forced_choice() {
    for msg in [
        r#"{"error":{"message":"tool_choice: type \"tool\" and \"any\" are not supported for this model."}}"#,
        "tools.1.custom: For 'object' type, 'additionalProperties' must be explicitly set to false",
    ] {
        let mut b = Budget::default();
        let raw=br#"{"messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"read"}},{"type":"function","function":{"name":"todo"}}],"tool_choice":{"type":"function","function":{"name":"todo"}}}"#;
        let candidate =
            || RouteRequest(moepie_protocol::request::for_upstream(Chat, Messages, raw).unwrap());
        let mut req = candidate();
        assert!(
            b.unforce(
                &mut req,
                Refusal {
                    status: 422,
                    message: msg
                }
            )
            .is_none()
        );
        assert!(
            b.unforce(&mut req, err("tool_choice: invalid value"))
                .is_none()
        );
        assert_eq!(b.unforce(&mut req, err(msg)), Some(Fact::Forced));
        let next = candidate();
        assert_eq!(next.0.tools.len(), 2);
        assert!(matches!(next.0.choice, Some(Choice::Named(ref name)) if name=="todo"));
        assert_eq!(b.attempts(), 1);
        assert!(matches!(req.0.choice, Some(Choice::Auto)));
        assert_eq!(req.0.tools.len(), 1);
        assert_eq!(req.0.tools[0].name, "todo");
        assert!(b.unforce(&mut req, err(msg)).is_none());
        let mut required = RouteRequest(request(Choice::Required));
        assert!(unforce(&mut required));
        assert!(matches!(required.0.choice, Some(Choice::Auto)));
        assert_eq!(required.0.tools.len(), 2);
    }
}

#[test]
fn tools_without_effort() {
    let msg = err(
        "Function tools with reasoning_effort are not supported here. Use /v1/responses or set reasoning_effort to 'none'.",
    );
    let body = br#"{"tools":[{}],"reasoning_effort":"high"}"#;
    let s = Sent {
        chat_only: true,
        ..sent(body)
    };
    let b = Budget::default();
    for other in [
        sent(body),
        Sent {
            none_refused: true,
            ..s
        },
        Sent {
            body: br#"{"reasoning_effort":"high"}"#,
            ..s
        },
    ] {
        unchanged(b.decide(route(Chat), other, msg));
    }
    unchanged(b.decide(route(Responses), s, msg));
    unchanged(b.decide(route(Chat), s, Refusal { status: 422, ..msg }));
    let d = b.decide(route(Chat), s, msg);
    assert_eq!(got(&d), json!({"tools":[{}],"reasoning_effort":"none"}));
    assert!(d.now.is_empty() && d.on_success.is_empty());
    unchanged(d.next.decide(route(Chat), s, msg));
    let rejected=d.next.decide(route(Chat),sent(d.body.as_ref().unwrap()),err("Unsupported value: 'none' is not supported. Supported values are: 'low', 'medium', 'high'."));
    assert!(rejected.body.is_none() && rejected.restore_tools_error);
    assert_eq!(rejected.now, [Fact::Off]);
}

#[test]
fn no_level_cycle() {
    let mut b = Budget::default();
    let mut body =
        br#"{"generationConfig":{"thinkingConfig":{"thinkingLevel":"minimal"}}}"#.to_vec();
    let mut seen = std::collections::HashSet::new();
    for _ in 0..=4 {
        let v: Value = serde_json::from_slice(&body).unwrap();
        let level = effort::sent(Gemini, &v);
        assert!(seen.insert(level.to_owned()), "{level} already refused");
        let msg = format!("Thinking level {level} is not supported");
        let d = b.decide(route(Gemini), sent(&body), err(&msg));
        b = d.next;
        let Some(next) = d.body else { break };
        body = next;
    }
    assert_eq!(seen.len(), 4);
    assert_eq!(b.attempts(), 3);
}
