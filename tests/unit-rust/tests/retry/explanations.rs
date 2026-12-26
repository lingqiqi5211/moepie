use super::*;
use envelopes::ASK;

#[test]
fn scan_limit_keeps_plain_text() {
    for run in ["[0]".repeat(257), "{".repeat(257)] {
        for raw in [
            format!("max_tokens limit 8192 {run}"),
            format!("{run} max_tokens limit 8192"),
        ] {
            assert_eq!(err(&raw).parse().message(), raw);
            assert_eq!(ask(Chat, ASK, &raw).now, [Fact::Output(8192)]);
        }
    }
    let many = r#"{"message":"x"}"#.repeat(256) + " tail";
    assert!(err(&many).parse().message().ends_with(" tail"));
}

#[test]
fn unknown_wrappers_hide_only_echoes() {
    for raw in [
        r#"{"error":{"message":"bad request; debug={\"body\":{\"messages\":[{\"role\":\"user\",\"content\":\"max_tokens limit 8192\"}]}}"}}"#,
        r#"{"code":400,"context":[{"messages":[{"content":"max_tokens limit 8192"}]}]}"#,
        r#"{"wrap":{"role":"user","content":"hi","info":"max_tokens limit 8192"}}"#,
        r#"{"wrap":{"input":{"message":"max_tokens limit 8192"}}}"#,
    ] {
        assert!(!err(raw).parse().message().contains("8192"), "{raw}");
        assert!(ask(Chat, ASK, raw).now.is_empty());
    }
}

#[test]
fn sibling_explanations() {
    for raw in [
        r#"{"role":"ECHO","info":"max_tokens limit 8192"}"#,
        r#"{"content":"ECHO","info":"max_tokens limit 8192"}"#,
        r#"{"input":16384,"info":"max_tokens limit 8192"}"#,
        r#"{"error":true,"param":"max_tokens","info":"max_tokens limit 8192"}"#,
        r#"{"error":"bad","data":[{"nested":{"info":"max_tokens limit 8192"}}]}"#,
        r#"["max_tokens limit \u0038192"]"#,
    ] {
        assert!(
            err(raw).parse().message().contains("max_tokens limit 8192"),
            "{raw}"
        );
        assert!(!err(raw).parse().message().contains("ECHO"));
        assert_eq!(ask(Chat, ASK, raw).now, [Fact::Output(8192)]);
    }
    let raw = r#"{"error":true,"info":"\u601d\u8003\u4e0d\u53ef\u5173\u95ed"}"#;
    assert_eq!(ask(Messages, OFF, raw).now, [Fact::Off]);
}

#[test]
fn nested_field_scope() {
    let request = r#"{"store":true,"metadata":{}}"#;
    for outer in [
        json!({"code":"unsupported_parameter","param":"store"}),
        json!({"type":"extra_forbidden","loc":["body","store"]}),
    ] {
        for child in [
            json!({"detail":"not accepted"}),
            json!({"param":"metadata","detail":"not accepted"}),
            json!({"loc":["body","metadata"],"detail":"not accepted"}),
        ] {
            let mut error = outer.clone();
            error["message"] = child.to_string().into();
            let raw = json!({"error":error}).to_string();
            assert_eq!(
                body(&ask(Chat, request, &raw)),
                json!({"metadata":{}}),
                "{raw}"
            );
        }
    }
}

#[test]
fn single_quoted_levels() {
    for level in ["none", "minimal"] {
        let raw = json!({"message":format!(r"model does not support reasoning effort \'{level}\'; use low, medium, high")}).to_string();
        assert!(err(&raw).parse().message().contains(&format!("'{level}'")));
        let request = json!({"reasoning_effort":level}).to_string();
        assert_eq!(body(&ask(Chat, &request, &raw))["reasoning_effort"], "low");
    }
}

#[test]
fn escaped_inline_object() {
    let raw = r#"relay: {\"error\":{\"param\":\"text.verbosity\",\"input\":\"ECHO\",\"message\":\"Invalid value 'minimal', use low, medium, high\"}} tail"#;
    let parsed = err(raw).parse();
    assert!(!parsed.message().contains("ECHO"));
    assert!(parsed.message().contains("Invalid value"));
    assert_eq!(
        parsed.message(),
        "relay: \nInvalid value 'minimal', use low, medium, high\n tail"
    );
    assert!(ask(Responses, LEVEL, raw).body.is_none());
}

#[test]
fn generated_explanations_and_echoes() {
    let mut state = 53919_u64;
    let mut next = |n| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        (state >> 32) as usize % n
    };
    let echoes = [
        "messages", "input", "request", "tools", "content", "schema", "payload", "role", "prompt",
    ];
    for round in 0..512 {
        let mut raw = String::new();
        let mut markers = vec![];
        for piece in 0..=next(4) {
            let marker = format!("说明-{round}-{piece}!");
            let mut v = json!({"info":marker,"error":false});
            for depth in 0..=next(4) {
                let key = format!("unknown_{depth}");
                v = match next(4) {
                    0 => json!({key:[v]}),
                    1 => json!({"message":v.to_string()}),
                    2 => json!({key:v,"error":true,"detail":"other"}),
                    _ => json!({key:v}),
                };
                v[echoes[next(echoes.len())]] = json!([{"error":"ECHO"}]);
            }
            raw.push_str(&v.to_string().replace("说明", r"\u8bf4\u660e"));
            markers.push(marker);
        }
        raw.push_str(&["[0]", "{"][next(2)].repeat(257));
        raw.push_str("outside!");
        let parsed = err(&raw).parse();
        assert!(!parsed.message().contains("ECHO"), "{round}");
        for m in markers {
            assert!(parsed.message().contains(&m), "{round}: {m}");
        }
        assert!(parsed.message().ends_with("outside!"), "{round}");
    }
}
