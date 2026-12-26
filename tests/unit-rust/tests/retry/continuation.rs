use super::*;

#[test]
fn interrupted_prefix() {
    for wire in [Chat, Messages] {
        let base = br#"{"messages":[]}"#;
        let rules = Rules::new("localhost", "", "kimi");
        let mut p = plan(
            rules,
            wire,
            base,
            Cut {
                text: "Hello world",
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(p.echo.text("Hello"), "");
        let mut next = plan(
            rules,
            wire,
            base,
            Cut {
                text: "Hello world",
                retries: 1,
                usage: p.echo.usage(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(p.echo.end(End::Retry).is_none());
        assert_eq!(next.echo.text("Hello world!"), "!");
    }
}

/// The same request would be refused again, or the client holds something that
/// cannot be taken back.
#[test]
fn what_cannot_continue() {
    let base = br#"{"messages":[{"role":"user","content":"hi"}]}"#;
    let goes_on = |change: fn(&mut Cut)| {
        let mut cut = Cut {
            text: "hello",
            ..Default::default()
        };
        change(&mut cut);
        plan(Rules::new("localhost", "", "kimi"), Messages, base, cut).is_some()
    };
    assert!(goes_on(|_| ()));
    assert!(goes_on(|c| c.status = 503));
    assert!(goes_on(|c| c.retries = 1));
    for (why, change) in [
        ("400", (|c| c.status = 400) as fn(&mut Cut)),
        ("404", |c| c.status = 404),
        ("422", |c| c.status = 422),
        ("code", |c| c.code = "rejected"),
        ("tool", |c| c.tool_started = true),
        ("cancelled", |c| c.cancelled = true),
        ("refused", |c| c.refused = true),
        ("retries", |c| c.retries = 2),
        ("nothing said", |c| c.text = ""),
    ] {
        assert!(!goes_on(change), "{why}");
    }
}

#[test]
fn assistant_continuation() {
    for content in [
        r#""""#,
        r#""   ""#,
        r#""old""#,
        r#"[{"type":"text","text":"old"}]"#,
        r#"[{"type":"thinking","thinking":"a","signature":"sig"},{"type":"tool_use","name":"f","id":"id","input":{ "n":1e400 }}]"#,
    ] {
        let raw = format!(
            r#"{{"messages":[ {{"role":"user","content":"q"}},{{"role":"assistant","content":{content},"extra":1}}]}}"#
        );
        let p = plan(
            Rules::new("", "", ""),
            Messages,
            raw.as_bytes(),
            Cut {
                text: "next  ",
                thinking: "unsigned",
                ..Default::default()
            },
        )
        .unwrap();
        let out = String::from_utf8(p.body).unwrap();
        if content.contains("1e400") {
            assert!(out.contains(r#"{ "n":1e400 }"#));
        }
        let v: Value = serde_json::from_str(&out.replace("1e400", "1")).unwrap();
        let messages = v["messages"].as_array().unwrap();
        assert_eq!(messages.len(), if content.contains("sig") { 3 } else { 2 });
        assert_eq!(messages[1]["extra"], 1);
        let blocks = messages[1]["content"].as_array().unwrap();
        if content.trim_matches('"').trim().is_empty() {
            assert_eq!(blocks, &[json!({"type":"text","text":"next"})]);
            continue;
        }
        if content.contains("sig") {
            assert_eq!(blocks.len(), 3);
            assert_eq!(blocks[0]["signature"], "sig");
            assert_eq!(blocks[2]["id"], "id");
            assert_eq!(messages[2]["role"], "user");
            assert_eq!(messages[2]["content"][0]["tool_use_id"], "id");
            assert_eq!(messages[2]["content"][0]["is_error"], true);
        } else {
            assert_eq!(blocks.len(), 2);
            assert_eq!(blocks[0], json!({"type":"text","text":"old"}));
        }
        assert_eq!(blocks[1], json!({"type":"text","text":"next"}));
    }
}
