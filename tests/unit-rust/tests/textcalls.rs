use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol,
    ir::Content,
    reply::Translation,
    request,
    textcalls::{Names, Stream, drop_pseudo_calls},
};
use serde_json::{Value, json};

fn check(s: &str, names: &[&str], want: &str, calls: &[(&str, &str)]) {
    let offered = Names::new(names.iter().copied());
    let run = |chunks: Vec<&str>| {
        let mut lane = Stream::new(offered.clone());
        let mut out = String::new();
        for c in chunks {
            out.push_str(&lane.push(c.into()).unwrap());
        }
        let last = lane.finish();
        out.push_str(&last.text);
        assert_eq!(out, want, "{s}");
        assert_eq!(
            last.calls
                .iter()
                .map(|c| (c.name.as_str(), c.arguments.as_str()))
                .collect::<Vec<_>>(),
            calls,
            "{s}"
        );
    };
    for (i, _) in s.char_indices() {
        run(vec![&s[..i], &s[i..]]);
    }
    run(s
        .char_indices()
        .map(|(i, c)| &s[i..i + c.len_utf8()])
        .collect());
}

#[test]
fn hermes_objects_numbers_controls_and_glm_tails() {
    for tail in [
        "]",
        "}",
        "]}]}}\"}}}}",
        "}}",
        "\">",
        "\n}}",
        "</tool_call>\n}}",
    ] {
        let s = format!(
            "先看。\n<tool_call>{{\"name\":\"edit\",\"arguments\":{{\"z\": 1.50, \"a\":987654321098765432101}}}}{tail}</tool_call>"
        );
        check(
            &s,
            &["edit"],
            "先看。\n",
            &[("edit", r#"{"z": 1.50, "a":987654321098765432101}"#)],
        );
    }
    for key in ["parameters", "input", "arguments"] {
        let s = format!("<tool_call>{{\"name\":\"edit\",\"{key}\":\"{{\\\"q\\\":1.50}}\"}}\nDone.");
        check(&s, &["edit"], "", &[("edit", r#"{"q":1.50}"#)]);
    }
    let s = "<tool_call>{\"name\":\"edit\",\"arguments\":{\"x\":\"a\n\tb\r\"}}</｜DSML｜parameter>\n</｜DSML｜invoke";
    check(s, &["edit"], "", &[("edit", r#"{"x":"a\n\tb\r"}"#)]);
    check(
        &s.repeat(2),
        &["edit"],
        "",
        &[
            ("edit", r#"{"x":"a\n\tb\r"}"#),
            ("edit", r#"{"x":"a\n\tb\r"}"#),
        ],
    );
}

#[test]
fn parameter_and_glm_pairs_keep_order_and_multiline_values() {
    check(
        "Running.\n<tool_call>{\"name\":\"edit\">\n<parameter name=\"p\">x\ny\n",
        &["edit"],
        "Running.\n",
        &[("edit", r#"{"p":"x\ny"}"#)],
    );
    check(
        r#"<tool_call>{"name":"edit"}<parameter=z>x</parameter><parameter=a>[{"p":1.50,"a":987654321098765432101}]</parameter></tool_call><tool_call>run<arg_key>cmd</arg_key><arg_value>["ls","-a"]</arg_value><arg_key>n</arg_key><arg_value>12</arg_value></tool_call>"#,
        &["edit", "run"],
        "",
        &[
            (
                "edit",
                r#"{"z":"x","a":[{"p":1.50,"a":987654321098765432101}]}"#,
            ),
            ("run", r#"{"cmd":["ls","-a"],"n":12}"#),
        ],
    );
    check(
        "<tool_call>{\"name\":\"edit\">\n<parameter name=\"p\">a < ",
        &["edit"],
        "",
        &[("edit", r#"{"p":"a < "}"#)],
    );
}

#[test]
fn dsml_every_cut_width_spacing_wrappers_and_closers() {
    for pipe in [
        "｜",
        "|",
        "｜｜",
        "||",
        "｜|",
        "|｜",
        "｜｜｜",
        "|||",
        "｜ ｜",
    ] {
        for prefix in [
            "",
            "<｜DSML｜ calls>",
            "<｜DSML｜tool_calls>",
            "<tool_call>",
        ] {
            let s=format!("前。\n{prefix}< ｜DSML｜ invoke name=\"run\"><｜DSML｜ parameter name=\"cmd\" string=\"true\">123< / ｜DSML｜parameter></｜DSML｜ invoke>\n</｜DSML｜ calls>").replace('｜',pipe);
            check(&s, &["run"], "前。\n", &[("run", r#"{"cmd":"123"}"#)]);
        }
    }
    for s in [
        "<｜DSMLinvoke name=\"run\"></｜DSMLinvoke>",
        "<｜|DSML|｜invoke name=\"run\"><||DSML｜｜parameter name=\"p\">cut",
    ] {
        check(s, &["run"], "", &[("run", "{}")]);
    }
    for s in [
        "<tool_call>\n</｜DSML｜parameter>\n</｜DSML｜invoke>\n</",
        "<｜DSML｜function_calls>\n</｜DSML｜function_calls>\n</｜DS",
        "</｜｜DSML｜｜ calls>",
    ] {
        check(&format!("Done.\n{s}"), &["run"], "Done.\n", &[]);
    }
}

#[test]
fn invoked_calls_stop_at_invented_results() {
    let a = r#"<invoke name="run"><parameter name="cmd">ls</parameter></invoke>"#;
    for wrapper in ["function_calls", "minimax:tool_call"] {
        check(
            &format!("<{wrapper}>\n{a}{a}\n</{wrapper}>"),
            &["run"],
            "",
            &[("run", r#"{"cmd":"ls"}"#), ("run", r#"{"cmd":"ls"}"#)],
        );
    }
    check(
        &format!("{a}\n*Result: OK*\n{a}"),
        &["run"],
        "",
        &[("run", r#"{"cmd":"ls"}"#)],
    );
}

#[test]
fn prose_examples_unknown_and_broken_calls_are_literal() {
    for s in [
        "a <tooltip> b",
        "a <｜DS",
        "x < y and a <",
        "a <｜ b ｜> c",
        "x </tool_call> y",
        "The close is </｜DSML｜invoke> and it ends a call.",
        "<tool_call>unknown</tool_call>",
        "<invoke name=\"other\"></invoke>",
        "<tool_call>{\"name\":\"run\"> and then",
        r#"<tool_call>{"name":"run","arguments":{"x":"bad"}}))\nmore"}}</tool_call>"#,
        r#"<tool_call>{"name":"run","arguments":{"x":"bad"#,
        "`<tool_call>run</tool_call>`",
        "```xml\n<invoke name=\"run\"></invoke>\n```",
        "~~~\n<tool_call>run</tool_call>\n~~~",
        "This shows “<tool_call>run</tool_call>” as text.",
        r#"For example: <tool_call>{"name":"run","arguments":{}}</tool_call> is a tag."#,
        r#"<｜DSML｜example>text</｜DSML｜example>"#,
        r#"<｜DSML｜invoke name="other"><｜DSML｜parameter name="k">x</｜DSML｜parameter></｜DSML｜invoke>"#,
    ] {
        check(s, &["run"], s, &[]);
    }
    let s = "<tool_call>run</tool_call>";
    check(s, &[], s, &[]);
    let mut lane = Stream::new(Names::new(["run"]));
    for (chunk, expected) in [
        ("now", "now"),
        ("x<to", "x"),
        ("oltip>", "<tooltip>"),
        ("<tool_call>bad", "<tool_call>bad"),
        ("ok", "ok"),
        ("<tool_call>run", ""),
    ] {
        assert_eq!(lane.push(chunk.into()).unwrap(), expected);
    }
    assert_eq!(lane.release(), "<tool_call>run");
}

#[test]
fn only_an_adjacent_opening_quote_marks_an_example() {
    for prefix in [
        r#"I will search for "foo" "#,
        "'a.txt' ",
        r#"{"a": "b""#,
        "‘ ",
        "结束”",
        "说明」",
    ] {
        check(
            &format!("{prefix}<tool_call>run</tool_call>"),
            &["run"],
            prefix,
            &[("run", "{}")],
        );
    }
    for prefix in [
        "'",
        "example \"",
        "(\"",
        "['",
        "示例“",
        "「",
        "‘",
        "『",
        "«",
    ] {
        let s = format!("{prefix}<tool_call>run</tool_call>");
        check(&s, &["run"], &s, &[]);
    }
}

#[test]
fn inline_code_ends_at_its_own_width_or_newline() {
    for width in 1..=5 {
        let ticks = "`".repeat(width);
        let prefix = format!("Press {ticks} then ");
        let example = format!("{prefix}<tool_call>run</tool_call>");
        check(&example, &["run"], &example, &[]);
        for p in [
            format!("{example}{ticks} "),
            format!("{prefix}\n"),
            format!("{prefix}\r\n"),
        ] {
            check(
                &format!("{p}<tool_call>run</tool_call>"),
                &["run"],
                &p,
                &[("run", "{}")],
            );
        }
    }
}

#[test]
fn fences_require_a_line_or_container_margin() {
    for marker in ["```", "~~~~"] {
        for margin in ["", "   ", "  > - ", "12. ", "1) > ", "+ ", "* "] {
            let p = format!(
                "{margin}{marker}xml\nmentions {marker} here\n<tool_call>run</tool_call>\n"
            );
            check(&p, &["run"], &p, &[]);
            let closed = format!("{p}{margin}{marker}{marker}\n");
            check(
                &format!("{closed}<tool_call>run</tool_call>"),
                &["run"],
                &closed,
                &[("run", "{}")],
            );
        }
    }
    for prefix in ["rated ~~~ fine\n", "~~~~~ phrase\n~~~~~\nx ~~~ ", "12~~~ "] {
        check(
            &format!("{prefix}<tool_call>run</tool_call>"),
            &["run"],
            prefix,
            &[("run", "{}")],
        );
    }
}

#[test]
fn a_hermes_command_must_not_end_inside_unescaped_quotes() {
    let partial = r#"<tool_call>{"name":"run","arguments":{"item":"echo {\"x\": \"y"}}}"#;
    for tail in [
        r#"<script>foo</script>"}}"#,
        "<<EOF\ncat\nEOF\"}}",
        r#""< in.txt"}}"#,
        " && more",
    ] {
        let s = format!("{partial}{tail}</tool_call>");
        check(&s, &["run"], &s, &[]);
    }
}

#[test]
fn backslash_in_a_code_span_does_not_escape_the_end() {
    for prefix in [r#"path `C:\` "#, r#"escape `\` "#, r#"``path\`` "#] {
        check(
            &format!("{prefix}<tool_call>run</tool_call>"),
            &["run"],
            prefix,
            &[("run", "{}")],
        );
    }
}

#[test]
fn dsml_string_after_other_attributes_respects_true_and_false() {
    for (attrs, args) in [
        (r#"foo="1" string = "true""#, r#"{"q":"123"}"#),
        (r#"string="false""#, r#"{"q":123}"#),
        (r#"substring="true""#, r#"{"q":123}"#),
    ] {
        let s = format!(
            r#"<｜DSML｜invoke name="run"><｜DSML｜parameter name="q" {attrs}>123</｜DSML｜parameter></｜DSML｜invoke>"#
        );
        check(&s, &["run"], "", &[("run", args)]);
    }
}

#[test]
fn escaped_backticks_in_plain_prose_do_not_open_code() {
    let prefix = r"a literal \` here ";
    check(
        &format!("{prefix}<tool_call>run</tool_call>"),
        &["run"],
        prefix,
        &[("run", "{}")],
    );
}

#[test]
fn pending_marker_and_spaces_count_toward_the_byte_limit() {
    use moepie_protocol::reply::{Error, LIMIT};
    let mut lane = Stream::new(Names::new(["run"]));
    lane.native();
    let prefix = " \n<invoke name=\"run\">";
    assert!(lane.push(prefix.into()).unwrap().is_empty());
    assert!(
        lane.push("x".repeat(LIMIT - prefix.len()))
            .unwrap()
            .is_empty()
    );
    assert!(matches!(lane.push("!".into()), Err(Error::Limit)));
    assert_eq!(lane.release().len(), LIMIT);
}

#[test]
fn duplicate_parameter_replaces_the_value_in_its_first_position() {
    check(
        r#"<invoke name="run"><parameter name="a">1</parameter><parameter name="b">2</parameter><parameter name="a">final</parameter></invoke>"#,
        &["run"],
        "",
        &[("run", r#"{"a":"final","b":2}"#)],
    );
}

#[test]
fn an_unpaired_tag_in_prose_does_not_disappear() {
    for opener in ["<tool_call>", "<function_calls>", "<minimax:tool_call>"] {
        let text = format!("The opening tag is {opener}\n");
        check(&text, &["run"], &text, &[]);
    }
}

#[test]
fn pseudo_history_requires_a_repeated_result_in_an_assistant_text_turn() {
    let call = r#"<tool_call>{"name":"run","arguments":{"result":"Done!"}}</tool_call>"#;
    for (role, block, after, native, drop) in [
        ("assistant", call, "Do-ne.", false, true),
        (
            "assistant",
            "<invoke name=\"run\"><parameter name=\"result\">完成</parameter></invoke>",
            "完 成",
            false,
            true,
        ),
        ("user", call, "Done", false, false),
        ("assistant", call, "something else", false, false),
        ("assistant", call, "Done", true, false),
        (
            "assistant",
            "<tool_call>run</tool_call>",
            "Done",
            false,
            false,
        ),
        (
            "assistant",
            r#"<tool_call>{"name":"other","arguments":{"result":"Done!"}}</tool_call>"#,
            "Done",
            false,
            false,
        ),
    ] {
        let mut parts = vec![
            json!({"type":"text","text":format!("before\n{}",&block[..8])}),
            json!({"type":"text","text":format!("{}\n{after}",&block[8..])}),
        ];
        if native {
            parts.insert(
                0,
                json!({"type":"tool_use","name":"run","id":"x","input":{}}),
            );
        }
        let v = json!({"model":"m","tools":[{"name":"run","input_schema":{"type":"object"}}],"messages":[{"role":role,"content":parts}]});
        let mut ir = request::parse(Protocol::Messages, v.to_string().as_bytes()).unwrap();
        let texts = |turns: &[moepie_protocol::ir::Turn]| {
            turns
                .iter()
                .flat_map(|t| t.parts.iter())
                .map(|p| match &p.content {
                    Content::Text(s) => Some(s.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let before = texts(&ir.turns);
        drop_pseudo_calls(&mut ir.turns, &ir.tools);
        if drop {
            assert_eq!(ir.turns[0].parts.len(), 1);
            assert!(
                matches!(&ir.turns[0].parts[0].content,Content::Text(s) if s==&format!("before\n\n{after}"))
            );
        } else {
            assert_eq!(before, texts(&ir.turns));
        }
    }
}

#[test]
fn translated_marker_is_released_on_reset_before_the_failure() {
    let mut t = Translation::new(
        Protocol::Messages,
        Protocol::Chat,
        ReplyMeta::new("m", "abc", 0),
        true,
    )
    .with_tools(Names::new(["run"]), "abc");
    let data = json!({"choices":[{"delta":{"content":"prefix<tool_call>run"}}]});
    let mut out = t.push(format!("data: {data}\n\n").as_bytes()).unwrap();
    let first = String::from_utf8(out.clone()).unwrap();
    assert!(first.contains("prefix") && !first.contains("<tool_call>"));
    t.interrupted(&mut out);
    t.failure(&mut out, &json!({"message":"failed"}));
    let bytes = String::from_utf8(out).unwrap();
    assert!(bytes.find("<tool_call>run").unwrap() < bytes.find("event: error").unwrap());
    let _: Value = serde_json::from_str(
        bytes
            .lines()
            .filter_map(|s| s.strip_prefix("data: "))
            .next_back()
            .unwrap(),
    )
    .unwrap();
}
