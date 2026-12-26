use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol::{Chat, Gemini, Messages, Responses},
    ir::Tool,
    quirks::{Options, Rules, zen_free::Reply},
    reply::{Error, Translation},
    sse::{self, Format},
};
use serde_json::{Value, json};

fn tool(name: &str, schema: Value) -> Tool {
    Tool {
        name: name.into(),
        description: String::new(),
        schema: Some(schema),
        strict: Some(true),
        cache: None,
    }
}

fn bash() -> Value {
    json!({"type":"object","properties":{
        "command":{"type":"string"}, "description":{"type":"string"},
        "timeout":{"type":"integer"}, "run_in_background":{"type":"boolean"}
    }, "required":["command","description"], "additionalProperties":false})
}

fn part(index: u64, id: &str, name: &str, args: impl Into<Value>) -> Value {
    json!({"index":index,"id":id,"function":{"name":name,"arguments":args.into()}})
}

fn call(reply: &mut Reply<'_>, part: Value) {
    let mut delta = json!({"tool_calls":[part]});
    reply.push(&mut delta).unwrap();
    assert_eq!(delta, json!({}));
}

fn output(schema: Value, input: impl Into<Value>) -> Value {
    let tools = [tool("bAsH", schema)];
    let mut reply = Reply::new(&tools, &[("shell", Some("bAsH"))]).unwrap();
    call(&mut reply, part(3, "s", "shell", input));
    let end = reply.finish(Some("tool_calls"));
    let function = &end["delta"]["tool_calls"][0]["function"];
    assert_eq!(function["name"], "bAsH");
    serde_json::from_str(function["arguments"].as_str().unwrap()).unwrap()
}

#[test]
fn paid_go_and_unrelated_chat_bodies_stay_byte_exact() {
    for (host, preset, model) in [
        ("opencode.ai", "opencode", "paid"),
        ("opencode.ai", "opencode-go", "model-free"),
        ("opencode.ai.example", "opencode", "model-free"),
        ("relay.example", "", "model-free"),
    ] {
        let body = format!(
            r#"{{ "model":"{model}", "messages":[], "stream":false, "tools":[{{"type":"function","function":{{"name":"Read","description":"Read file"}}}}], "temperature":1.00 }}"#
        );
        let rules = Rules::new(host, preset, model);
        assert_eq!(
            rules.body(Chat, body.as_bytes().to_vec(), Options::default()),
            body.as_bytes()
        );
    }
}

#[test]
fn interleaved_names_arguments_and_missing_calls() {
    let tools = [
        tool("Bash", bash()),
        tool("Read", json!({})),
        tool("Agent", json!({})),
    ];
    let mut reply = Reply::new(
        &tools,
        &[
            ("read", Some("Read")),
            ("shell", Some("Bash")),
            ("other", Some("Agent")),
            ("write", None),
        ],
    )
    .unwrap();
    call(&mut reply, part(8, "s", "sh", r#"{"command":"pwd","work"#));
    call(&mut reply, part(2, "d", "w", "{"));
    call(&mut reply, part(1, "r", "re", r#"{"path":"#));
    let mut text = json!({"content":"中", "reasoning_content":"Checking", "extra":[2]});
    let original = text.clone();
    reply.push(&mut text).unwrap();
    assert_eq!(text, original);
    call(&mut reply, part(1, "", "ad", r#""a"}"#));
    call(&mut reply, part(2, "", "rite", "}"));
    call(
        &mut reply,
        part(8, "", "ell", r#"dir":"/tmp/a'b","background":false}"#),
    );
    call(&mut reply, part(8, "new", "other", "{}"));
    call(&mut reply, part(5, "own", "Agent", "{ }"));
    let end = reply.finish(Some("tool_calls"));
    let calls = &end["delta"]["tool_calls"];
    assert_eq!(end["finish_reason"], "tool_calls");
    assert_eq!(calls.as_array().unwrap().len(), 4);
    let args: Value =
        serde_json::from_str(calls[0]["function"]["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(
        args,
        json!({"command":"cd -- '/tmp/a'\"'\"'b' && pwd","description":"Run a shell command","run_in_background":false})
    );
    for (i, (id, name)) in [
        ("s", "Bash"),
        ("r", "Read"),
        ("new", "Agent"),
        ("own", "Agent"),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(calls[i]["id"], *id);
        assert_eq!(calls[i]["index"], i);
        assert_eq!(calls[i]["function"]["name"], *name);
    }
    assert_eq!(calls[1]["function"]["arguments"], r#"{"path":"a"}"#);
    assert_eq!(calls[3]["function"]["arguments"], "{ }");
}

#[test]
fn real_names_win_and_ambiguous_bindings_fail() {
    let tools = [
        tool("shell", json!({})),
        tool("Bash", bash()),
        tool("Read", json!({})),
        tool("", json!({})),
    ];
    // No declared name can mask the empty-wire check as a collision.
    assert!(Reply::new(&[], &[("", None)]).is_none());
    for pairs in [
        vec![("shell", Some("Bash"))],
        vec![("shell", None)],
        vec![("a", Some("Read")), ("a", None)],
        vec![("a", Some("Read")), ("b", Some("Read"))],
        vec![("a", Some("Unknown"))],
        vec![("a", Some(""))],
    ] {
        assert!(Reply::new(&tools, &pairs).is_none(), "{pairs:?}");
    }
    assert!(Reply::new(&[tool("x", bash()), tool("x", bash())], &[]).is_none());
    let mut reply = Reply::new(
        &tools,
        &[("shell", Some("shell")), ("terminal", Some("Bash"))],
    )
    .unwrap();
    call(&mut reply, part(0, "real", "shell", r#"{"command":[1]}"#));
    call(&mut reply, part(1, "b", "terminal", "{}"));
    let end = reply.finish(Some("tool_calls"));
    let calls = &end["delta"]["tool_calls"];
    assert_eq!(
        calls[0]["function"],
        json!({"name":"shell","arguments":r#"{"command":[1]}"#})
    );
    assert_eq!(
        calls[1]["function"],
        json!({"name":"Bash","arguments":"{}"})
    );
}

#[test]
fn constrained_or_missing_parameters_are_rejected() {
    let mut cases = vec![
        json!({"type":"array","properties":{"command":{"type":"string"}}}),
        json!({"type":"object","properties":{}}),
    ];
    for required in [
        json!(["env"]),
        json!(["workdir"]),
        json!(["background"]),
        json!([1]),
        json!("command"),
    ] {
        let mut s = bash();
        s["properties"]["workdir"] = json!({"type":"string"});
        s["properties"]["env"] = json!({"type":"object"});
        s["required"] = required;
        cases.push(s);
    }
    for (key, prop) in [
        ("description", json!({"type":"boolean"})),
        ("command", json!({"type":"array"})),
        ("command", json!({"type":"string","enum":["pwd"]})),
        ("timeout", json!({"type":"integer","maximum":10})),
        ("timeout", json!({"type":"string"})),
    ] {
        let mut s = bash();
        s["properties"][key] = prop;
        cases.push(s);
    }
    let mut s = bash();
    s["allOf"] = json!([{"required":["token"]}]);
    cases.push(s);
    for schema in cases {
        assert!(
            Reply::new(&[tool("Bash", schema.clone())], &[("shell", Some("Bash"))]).is_none(),
            "{schema}"
        );
    }
}

#[test]
fn required_defaults_and_optional_parameters() {
    let mut s = bash();
    s["properties"]["timeout"] = json!({"type":"number"});
    s["properties"]["workdir"] = json!({"type":"string"});
    s["properties"]["background"] = json!({"type":"boolean"});
    s["properties"]["opaque"] = json!({"type":"object"});
    s["required"] = json!(["command", "timeout", "background", "run_in_background"]);
    assert_eq!(
        output(
            s.clone(),
            json!({"command":"pwd","workdir":"a'b","opaque":{},"description":"ignore"})
        ),
        json!({"command":"pwd","workdir":"a'b","timeout":120000,"run_in_background":false,"background":false})
    );
    assert_eq!(
        output(s, r#"{"command":"pwd","timeout":1.5,"background":true}"#),
        json!({"command":"pwd","timeout":1.5,"run_in_background":true,"background":true})
    );
    assert_eq!(
        output(bash(), json!({"command":"pwd","workdir":""})),
        json!({"command":"pwd","description":"Run a shell command"})
    );
    let s = json!({"type":"object","properties":{"command":{"type":"string"}}});
    assert_eq!(
        output(s, r#"{"command":"pwd","background":true,"timeout":12}"#),
        json!({"command":"pwd"})
    );
}

#[test]
fn missing_only_does_not_fabricate_calls_or_success() {
    for (text, reason, expected) in [
        ("", Some("tool_calls"), Some("stop")),
        ("done", Some("tool_calls"), Some("stop")),
        ("done", Some("length"), Some("length")),
        ("", None, None),
    ] {
        let mut reply = Reply::new(&[], &[("absent", None)]).unwrap();
        call(&mut reply, part(0, "x", "absent", "{}"));
        reply.push(&mut json!({"content":text})).unwrap();
        let end = reply.finish(reason);
        let delta = if text.is_empty() && reason.is_some() {
            json!({"content":"(The model asked for a tool this session doesn't have.)"})
        } else {
            json!({})
        };
        assert_eq!(end, json!({"delta":delta,"finish_reason":expected}));
    }
    assert_eq!(
        Reply::default().finish(Some("stop")),
        json!({"delta":{},"finish_reason":"stop"})
    );
}

fn translated(last: Value, stream: bool) -> Vec<u8> {
    let mut codec = Translation::new(Chat, Chat, ReplyMeta::new("m", "id", 1), stream);
    let frame = json!({"choices":[last]});
    let raw = format!("data: {frame}\r\n\r\ndata: [DONE]\r\n\r\n");
    let mut out = Vec::new();
    for chunk in raw.as_bytes().chunks(1) {
        codec.read(Some(chunk), &mut out).unwrap();
    }
    assert!(codec.complete());
    out
}

#[test]
fn chat_stream_and_whole_preserve_the_same_call() {
    let tools = [tool("Bash", bash())];
    let mut reply = Reply::new(&tools, &[("shell", Some("Bash"))]).unwrap();
    call(&mut reply, part(9, "s", "s", r#"{"command":"printf"#));
    call(
        &mut reply,
        part(9, "s", "hell", r#" 中","timeout":1500,"background":true}"#),
    );
    let last = reply.finish(Some("tool_calls"));
    let whole: Value = serde_json::from_slice(&translated(last.clone(), false)).unwrap();
    let choice = &whole["choices"][0];
    assert_eq!(choice["finish_reason"], "tool_calls");
    assert_eq!(choice["message"]["tool_calls"][0]["id"], "s");
    let f = &choice["message"]["tool_calls"][0]["function"];
    assert_eq!(f["name"], "Bash");
    assert_eq!(
        serde_json::from_str::<Value>(f["arguments"].as_str().unwrap()).unwrap(),
        json!({"command":"printf 中","timeout":1500,"run_in_background":true,"description":"Run a shell command"})
    );
    let mut name = String::new();
    let mut args = String::new();
    sse::records(&translated(last, true), |record| {
        let event = sse::event(record, Format::Lines);
        if let Ok(v) = serde_json::from_slice::<Value>(&event.data) {
            let f = &v["choices"][0]["delta"]["tool_calls"][0]["function"];
            name.push_str(f["name"].as_str().unwrap_or_default());
            args.push_str(f["arguments"].as_str().unwrap_or_default());
        }
        false
    });
    assert_eq!(name, "Bash");
    assert_eq!(args, f["arguments"]);
    for client in [Messages, Responses, Gemini] {
        let mut codec = Translation::new(client, Chat, ReplyMeta::new("m", "id", 1), false);
        let bytes = codec.whole(&serde_json::to_vec(&whole).unwrap()).unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        let tool = match client {
            Messages => &body["content"][0],
            Responses => &body["output"][0],
            Gemini => &body["candidates"][0]["content"]["parts"][0]["functionCall"],
            _ => unreachable!(),
        };
        assert_eq!(tool["name"], "Bash", "{body}");
        let expected: Value = serde_json::from_str(&args).unwrap();
        match client {
            Messages => assert_eq!(tool["input"], expected),
            Responses => assert_eq!(tool["arguments"], args),
            Gemini => assert_eq!(tool["args"], expected),
            _ => unreachable!(),
        }
    }
}

#[test]
fn exact_budget_includes_the_fragment_header_and_id() {
    let mut reply = Reply::default();
    let args = "x".repeat(65536 - 256 - 1 - 1);
    for _ in 0..1024 {
        call(&mut reply, part(0, "a", "b", args.as_str()));
    }
    let mut last = json!({"tool_calls":[part(0, "", "", "")]});
    assert_eq!(reply.push(&mut last), Err(Error::Limit));
}

#[test]
fn escaped_argument_keys_and_large_numbers_are_preserved() {
    let args = r#"{"comm\u0061nd":"pwd","timeout":184467440737095516150,"background":true}"#;
    let tools = [tool("Bash", bash())];
    let mut reply = Reply::new(&tools, &[("shell", Some("Bash"))]).unwrap();
    call(&mut reply, part(0, "a", "shell", args));
    let end = reply.finish(Some("tool_calls"));
    let raw = end["delta"]["tool_calls"][0]["function"]["arguments"]
        .as_str()
        .unwrap();
    assert!(raw.contains("184467440737095516150"));
    let restored: Value = serde_json::from_str(raw).unwrap();
    assert_eq!(restored["run_in_background"], true);
    assert_eq!(restored["command"], "pwd");
    assert!(restored.get("background").is_none());
}

#[test]
fn cut_releases_incomplete_shell_json_without_a_terminal() {
    let tools = [tool("Bash", bash())];
    let mut reply = Reply::new(&tools, &[("shell", Some("Bash"))]).unwrap();
    let raw = r#"{"command":"未完"#;
    call(&mut reply, part(0, "s", "shell", raw));
    let last = reply.finish(None);
    assert!(last["finish_reason"].is_null());
    assert_eq!(
        last["delta"]["tool_calls"][0]["function"],
        json!({"name":"Bash","arguments":raw})
    );
    let mut codec = Translation::new(Chat, Chat, ReplyMeta::new("m", "id", 1), true);
    let mut out = Vec::new();
    let frame = json!({"choices":[last]});
    codec
        .read(Some(format!("data: {frame}\n\n").as_bytes()), &mut out)
        .unwrap();
    assert_eq!(codec.interrupted(&mut out), Error::Read);
    assert!(!codec.complete());
    let bytes = String::from_utf8(out).unwrap();
    assert!(
        bytes.contains("未完") && !bytes.contains("[DONE]"),
        "{bytes}"
    );
}
