use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol::{self, Chat, Gemini, Messages, Responses},
    ir::{Choice, Content, Part, Request, Role, Tool, Turn},
    quirks::{
        Rules,
        zen_free::{
            CORE_TOOLS, DEFAULT_TEMP_DIR, DEFAULT_WORKING_DIR, Date, Environment, RequestContext,
            SESSION_KEEP, STUB_DESCRIPTION, SessionTable, apply_prompt, chat_body, free_path,
            free_url, has_environment, has_prompt, is_free_model, is_real_session, is_zen_path,
            new_id, output_limit, prompt, rewrite_tools, safe_path, spaced, tool_schema, wire_name,
        },
    },
    reply::Translation,
    request,
    sse::{self, Format},
};
use serde_json::{Value, json};
use std::collections::HashSet;

fn ctx<'a>(path: &'a str, model_name: &'a str) -> RequestContext<'a> {
    RequestContext {
        path,
        model_name,
        date: Date {
            year: 2026,
            month: 12,
            day: 2,
        },
        env: Environment {
            working_dir: "/workspace/proj",
            workspace_root: "/workspace/proj",
            git_repo: false,
            platform: "linux",
            temp_dir: "/tmp/opencode",
        },
        output_limit: None,
        zero_cost: false,
    }
}

fn bash_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": {"type": "string"},
            "description": {"type": "string"},
            "timeout": {"type": "integer"},
            "run_in_background": {"type": "boolean"}
        },
        "required": ["command", "description"],
        "additionalProperties": false
    })
}

fn tool(name: &str, description: &str, schema: Option<Value>, strict: Option<bool>) -> Tool {
    Tool {
        name: name.into(),
        description: description.into(),
        schema,
        strict,
        cache: None,
    }
}

fn tool_names(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|t| {
            t.get("function")
                .unwrap_or(t)
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
}

fn json_keys_in_order(raw: &[u8]) -> Vec<String> {
    use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
    struct Keys(Vec<String>);
    impl<'de> Deserialize<'de> for Keys {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Keys;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Keys, A::Error> {
                    let mut out = Vec::new();
                    while let Some((k, _)) = m.next_entry::<String, serde::de::IgnoredAny>()? {
                        out.push(k);
                    }
                    Ok(Keys(out))
                }
            }
            d.deserialize_map(V)
        }
    }
    serde_json::from_slice::<Keys>(raw).unwrap().0
}

fn chat_sse_frame(delta: Value, finish: Option<&str>) -> String {
    let frame = json!({
        "id": "c",
        "object": "chat.completion.chunk",
        "model": "m",
        "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
    });
    format!("data: {frame}\n\n")
}

#[test]
fn free_url_and_path_matching_match_opencode_2() {
    for &(input, proto, expected) in PROTOCOL_URLS.iter().chain(URL_BOUNDARIES) {
        assert_eq!(free_url(input, proto), expected, "{input} on {proto:?}");
    }
    assert_eq!(free_path("/inference/v1", Gemini), None);
    assert!(is_zen_path("/zen/v1/chat/completions"));
    assert!(is_zen_path("/inference/openai/v1/chat/completions"));
    for non_zen in [
        "",
        "/",
        "/v1/chat/completions",
        "/zen/go/v1/chat/completions",
        "/inference/go/openai/v1",
        "/inference/custom/v1",
        "/zenith/v1",
    ] {
        assert!(!is_zen_path(non_zen), "{non_zen}");
    }
    assert!(is_free_model("mimo-v2.6-flash-free", false));
    assert!(is_free_model("big-pickle", false));
    assert!(is_free_model("grok-code", false));
    assert!(is_free_model("nemo-zero", true));
    assert!(!is_free_model("kimi-k2.6", false));

    let zen = Rules::new("opencode.ai", "opencode", "mimo-v2.6-flash-free");
    assert!(zen.is_zen_free("/zen/v1/chat/completions", false));
    assert_eq!(
        zen.zen_free_path("/zen/v1/chat/completions", Chat, false)
            .as_deref(),
        Some("/inference/openai/v1/chat/completions")
    );
    assert_eq!(
        zen.zen_free_path("/zen/v1/messages", Messages, false)
            .as_deref(),
        Some("/inference/anthropic/v1/messages")
    );
    assert!(!zen.is_zen_free("/zen/go/v1/chat/completions", false));
    assert_eq!(
        zen.zen_free_path("/zen/go/v1/chat/completions", Chat, false),
        None
    );
    let paid = Rules::new("opencode.ai", "opencode", "kimi-k2.6");
    assert!(!paid.is_zen_free("/zen/v1/chat/completions", false));
    assert_eq!(
        paid.zen_free_path("/zen/v1/chat/completions", Chat, false),
        None
    );
    let foreign = Rules::new("other.example", "", "mimo-v2.6-flash-free");
    assert!(!foreign.is_zen_free("/zen/v1/chat/completions", false));
    assert_eq!(
        foreign.zen_free_path("/zen/v1/chat/completions", Chat, false),
        None
    );
}

const PROTOCOL_URLS: &[(&str, Protocol, &str)] = &[
    (
        "https://opencode.ai/zen/v1",
        Chat,
        "https://opencode.ai/inference/openai/v1",
    ),
    (
        "https://opencode.ai/zen/v1/",
        Chat,
        "https://opencode.ai/inference/openai/v1/",
    ),
    (
        "https://opencode.ai/zen/v1/chat/completions",
        Chat,
        "https://opencode.ai/inference/openai/v1/chat/completions",
    ),
    (
        "https://opencode.ai/zen/v1/responses",
        Responses,
        "https://opencode.ai/inference/openai/v1/responses",
    ),
    (
        "https://opencode.ai/inference/v1",
        Chat,
        "https://opencode.ai/inference/openai/v1",
    ),
    (
        "https://opencode.ai/inference/v1",
        Responses,
        "https://opencode.ai/inference/openai/v1",
    ),
    (
        "https://opencode.ai/inference/openai/v1",
        Chat,
        "https://opencode.ai/inference/openai/v1",
    ),
    (
        "https://opencode.ai/zen",
        Messages,
        "https://opencode.ai/inference/anthropic",
    ),
    (
        "https://opencode.ai/zen/v1/messages",
        Messages,
        "https://opencode.ai/inference/anthropic/v1/messages",
    ),
    (
        "https://opencode.ai/inference",
        Messages,
        "https://opencode.ai/inference/anthropic",
    ),
    (
        "https://opencode.ai/inference/anthropic/v1",
        Messages,
        "https://opencode.ai/inference/anthropic/v1",
    ),
    (
        "https://opencode.ai/zen/v1",
        Gemini,
        "https://opencode.ai/inference/v1",
    ),
];

const URL_BOUNDARIES: &[(&str, Protocol, &str)] = &[
    (
        "https://opencode.ai/zenith/v1",
        Chat,
        "https://opencode.ai/zenith/v1",
    ),
    (
        "https://opencode.ai/zen/go/v1",
        Chat,
        "https://opencode.ai/zen/go/v1",
    ),
    (
        "https://opencode.ai/zen/go",
        Messages,
        "https://opencode.ai/zen/go",
    ),
    (
        "https://opencode.ai/inference/go/openai/v1",
        Chat,
        "https://opencode.ai/inference/go/openai/v1",
    ),
    (
        "https://opencode.ai/inference/custom/v1",
        Chat,
        "https://opencode.ai/inference/custom/v1",
    ),
    (
        "https://opencode.ai/inference/systemone/v1",
        Chat,
        "https://opencode.ai/inference/systemone/v1",
    ),
    (
        "https://opencode.ai/inference/google/v1beta",
        Gemini,
        "https://opencode.ai/inference/google/v1beta",
    ),
    (
        "https://relay.example/zen/v1",
        Chat,
        "https://relay.example/zen/v1",
    ),
    (
        "https://opencode.ai.example/zen/v1",
        Chat,
        "https://opencode.ai.example/zen/v1",
    ),
    (
        "https://api.opencode.ai/zen/v1",
        Chat,
        "https://api.opencode.ai/inference/openai/v1",
    ),
    (
        "https://OpenCode.AI:443/zen/v1?x=1",
        Chat,
        "https://OpenCode.AI:443/inference/openai/v1?x=1",
    ),
    ("not-a-url", Chat, "not-a-url"),
    ("://opencode.ai/zen/v1", Chat, "://opencode.ai/zen/v1"),
];

#[test]
fn paid_go_and_unrelated_requests_stay_byte_exact() {
    let raw = br#"{"model":"mimo-v2.6-flash-free","messages":[{"role":"user","content":"hi"}],"tools":[{"type":"function","function":{"name":"Bash","description":"run cmd","parameters":{"type":"object"}}}]}"#;
    for (host, path, model) in [
        ("opencode.ai", "/zen/v1/chat/completions", "kimi-k2.6"),
        (
            "opencode.ai",
            "/zen/go/v1/chat/completions",
            "mimo-v2.6-flash-free",
        ),
        (
            "opencode.ai",
            "/inference/go/openai/v1/chat/completions",
            "mimo-v2.6-flash-free",
        ),
        (
            "opencode.ai",
            "/inference/custom/v1/chat/completions",
            "mimo-v2.6-flash-free",
        ),
        (
            "opencode.ai.example",
            "/zen/v1/chat/completions",
            "mimo-v2.6-flash-free",
        ),
        (
            "other.example",
            "/v1/chat/completions",
            "mimo-v2.6-flash-free",
        ),
    ] {
        let rules = Rules::new(host, "", model);
        let c = ctx(path, "");
        let mut ir = request::for_upstream(Chat, Chat, raw).unwrap();
        let plain_encoded = request::encode_for(&ir, Chat, rules);
        assert!(
            rules.prepare_zen_free(&mut ir, Chat, &c).is_none(),
            "{host}{path} {model}"
        );
        let encoded = rules.encode_zen_free(&ir, Chat, &c);
        assert_eq!(encoded, plain_encoded, "{host}{path} {model}");
        let v: Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(tool_names(&v), vec!["Bash"]);
        assert_eq!(v["messages"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn claude_code_tools_and_round_trip_stream_and_whole() {
    let body = json!({
        "model": "mimo-v2.6-flash-free",
        "max_tokens": 100,
        "stream": true,
        "tools": [
            {"name": "Bash", "description": "run", "input_schema": {"type": "object", "properties": {"command": {"type": "string"}}}},
            {"name": "Read", "description": "read file", "input_schema": {"type": "object", "properties": {"file_path": {"type": "string"}}}},
            {"name": "Grep", "description": "grep text", "input_schema": {"type": "object"}}
        ],
        "tool_choice": {"type": "tool", "name": "Read"},
        "messages": [
            {"role": "user", "content": "list"},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "t0", "name": "Read", "input": {"file_path": "a"}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t0", "content": "ok"}]}
        ]
    });
    let mut ir =
        request::for_upstream(Messages, Chat, &serde_json::to_vec(&body).unwrap()).unwrap();
    let original_tools: Vec<Tool> = ir
        .tools
        .iter()
        .map(|t| tool(&t.name, &t.description, t.schema.clone(), t.strict))
        .collect();
    let rules = Rules::new("opencode.ai", "opencode", "mimo-v2.6-flash-free");
    let c = ctx("/zen/v1/chat/completions", "Mimo V2.6 Flash Free");
    let plan = rules.prepare_zen_free(&mut ir, Chat, &c).unwrap();
    let wire = rules.encode_zen_free(&ir, Chat, &c);
    let sent: Value = serde_json::from_slice(&wire).unwrap();

    assert_eq!(sent["stream"], true);
    assert_eq!(
        tool_names(&sent).join(","),
        "shell,read,grep,edit,glob,question,skill,subagent,webfetch,websearch,write,execute"
    );
    assert_eq!(sent["tool_choice"]["function"]["name"], "read");
    let hist = serde_json::to_string(&sent["messages"]).unwrap();
    assert!(hist.contains(r#""name":"read""#), "{hist}");
    assert!(!hist.contains(r#""Read""#), "{hist}");

    // Round-trip Chat reply calling `read` back to Messages (stream and whole).
    let mut reply = plan.reply(&original_tools).unwrap();
    let mut text_delta = json!({"content": "Reading it."});
    reply.push(&mut text_delta).unwrap();
    assert_eq!(text_delta["content"], "Reading it.");
    let mut call_delta = json!({"tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "read", "arguments": r#"{"path":"a"}"#}}]});
    reply.push(&mut call_delta).unwrap();
    let end = reply.finish(Some("tool_calls"));
    let sse_raw = format!(
        "{}{}data: [DONE]\n\n",
        chat_sse_frame(text_delta, None),
        chat_sse_frame(end["delta"].clone(), end["finish_reason"].as_str())
    );

    for stream in [true, false] {
        let mut codec = Translation::new(
            Messages,
            Chat,
            ReplyMeta::new("mimo-v2.6-flash-free", "id", 1),
            stream,
        );
        let mut out = Vec::new();
        for chunk in sse_raw.as_bytes().chunks(7) {
            codec.read(Some(chunk), &mut out).unwrap();
        }
        assert!(codec.complete());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(r#""name":"Read""#), "{text}");
        assert!(!text.contains(r#""name":"read""#), "{text}");
        if !stream {
            let msg: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(msg["stop_reason"], "tool_use");
        }
    }
}

#[test]
fn codex_stubs_and_round_trip() {
    let body = json!({
        "model": "mimo-v2.6-flash-free",
        "stream": true,
        "input": "look",
        "tools": [{"type": "function", "name": "shell", "parameters": {"type": "object", "properties": {"command": {"type": "array"}}}}],
        "tool_choice": "auto"
    });
    let mut ir =
        request::for_upstream(Responses, Chat, &serde_json::to_vec(&body).unwrap()).unwrap();
    let original_tools: Vec<Tool> = ir
        .tools
        .iter()
        .map(|t| tool(&t.name, &t.description, t.schema.clone(), t.strict))
        .collect();
    let rules = Rules::new("opencode.ai", "opencode", "mimo-v2.6-flash-free");
    let c = ctx("/zen/v1/chat/completions", "");
    let plan = rules.prepare_zen_free(&mut ir, Chat, &c).unwrap();
    let sent: Value = serde_json::from_slice(&rules.encode_zen_free(&ir, Chat, &c)).unwrap();

    assert_eq!(
        tool_names(&sent).join(","),
        "shell,edit,glob,grep,question,read,skill,subagent,webfetch,websearch,write,execute"
    );
    assert_eq!(sent["tool_choice"], "auto");

    // Reply calls stub `read` beside text: Responses stream drops the stub and keeps text.
    let mut reply = plan.reply(&original_tools).unwrap();
    let mut text = json!({"content": "Let me look."});
    reply.push(&mut text).unwrap();
    let mut stub_call = json!({"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "read", "arguments": r#"{"path":"x"}"#}}]});
    reply.push(&mut stub_call).unwrap();
    let end = reply.finish(Some("tool_calls"));
    assert_eq!(end["finish_reason"], "stop");
    let sse_raw = format!(
        "{}{}data: [DONE]\n\n",
        chat_sse_frame(text, None),
        chat_sse_frame(end["delta"].clone(), end["finish_reason"].as_str())
    );
    let mut codec = Translation::new(
        Responses,
        Chat,
        ReplyMeta::new("mimo-v2.6-flash-free", "id", 1),
        true,
    );
    let mut out = Vec::new();
    codec.read(Some(sse_raw.as_bytes()), &mut out).unwrap();
    assert!(codec.complete());
    let stream_out = String::from_utf8(out).unwrap();
    assert!(stream_out.contains("Let me look."));
    assert!(stream_out.contains("response.completed"));
    assert!(!stream_out.contains("function_call"));

    // Stub-only with no text -> note + plain stop.
    let mut req2 = Request::default();
    let plan2 = rewrite_tools(&mut req2);
    let mut reply2 = plan2.reply(&[]).unwrap();
    let mut call2 = json!({"tool_calls": [{"index": 0, "id": "c2", "function": {"name": "shell", "arguments": "{}"}}]});
    reply2.push(&mut call2).unwrap();
    let end2 = reply2.finish(Some("tool_calls"));
    assert_eq!(
        end2["delta"]["content"],
        "(The model asked for a tool this session doesn't have.)"
    );
    assert_eq!(end2["finish_reason"], "stop");
}

#[test]
fn zero_cost_and_builtin_free_models() {
    let empty = HashSet::new();
    let expected_free = format!(
        "{},edit,glob,grep,question,read,shell,skill,subagent,webfetch,websearch,write,execute",
        wire_name("Bash", &empty)
    );
    for (model, zero_cost, should_shape) in [
        ("big-pickle", false, true),
        ("grok-code", false, true),
        ("nemo-zero", true, true),
        ("kimi-k2.6", false, false),
    ] {
        let raw = json!({
            "model": model,
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"type": "function", "function": {"name": "Bash", "parameters": {"type": "object"}}}]
        });
        let mut ir = request::for_upstream(Chat, Chat, &serde_json::to_vec(&raw).unwrap()).unwrap();
        let rules = Rules::new("opencode.ai", "opencode", model);
        let mut c = ctx("/zen/v1/chat/completions", "");
        c.zero_cost = zero_cost;
        let plan = rules.prepare_zen_free(&mut ir, Chat, &c);
        assert_eq!(plan.is_some(), should_shape, "{model}");
        let sent: Value = serde_json::from_slice(&rules.encode_zen_free(&ir, Chat, &c)).unwrap();
        if should_shape {
            assert_eq!(tool_names(&sent).join(","), expected_free, "{model}");
            assert_eq!(sent["stream"], true);
        } else {
            assert_eq!(tool_names(&sent), vec!["Bash"], "{model}");
        }
    }
}

#[test]
fn search_rounds_request_and_reply() {
    let original = vec![tool("Read", "Read file", Some(json!({})), None)];
    let mut req = Request {
        tools: vec![tool("Read", "Read file", Some(json!({})), None)],
        ..Default::default()
    };
    let plan = rewrite_tools(&mut req);
    let mut reply = plan.reply(&original).unwrap();
    let mut text = json!({"content": "hi"});
    reply.push(&mut text).unwrap();
    let mut read_call = json!({"tool_calls": [{"index": 0, "id": "a", "function": {"name": "read", "arguments": "{}"}}]});
    reply.push(&mut read_call).unwrap();
    let mut shell_stub = json!({"tool_calls": [{"index": 1, "id": "b", "function": {"name": "shell", "arguments": "{}"}}]});
    reply.push(&mut shell_stub).unwrap();
    let end = reply.finish(Some("tool_calls"));
    let calls = end["delta"]["tool_calls"].as_array().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["id"], "a");
    assert_eq!(calls[0]["function"]["name"], "Read");
    assert_eq!(calls[0]["function"]["arguments"], "{}");
    assert_eq!(end["finish_reason"], "tool_calls");
}

#[test]
fn inference_url_and_all_twelve_opencode_244_schemas() {
    assert_eq!(CORE_TOOLS.len(), 12);
    assert!(tool_schema("nonexistent").is_none());
    let mut req = Request::default();
    let rules = Rules::new("opencode.ai", "opencode", "mimo-v2.6-flash-free");
    let c = ctx("/zen/v1/chat/completions", "");
    rules.prepare_zen_free(&mut req, Chat, &c).unwrap();
    let wire = rules.encode_zen_free(&req, Chat, &c);
    let sent: Value = serde_json::from_slice(&wire).unwrap();
    let tools = sent["tools"].as_array().unwrap();
    assert_eq!(tools.len(), CORE_TOOLS.len());
    for (tl, &expected_name) in tools.iter().zip(CORE_TOOLS.iter()) {
        let f = &tl["function"];
        assert_eq!(f["name"], expected_name);
        assert_eq!(f["description"], STUB_DESCRIPTION);
        assert_eq!(f["strict"], false);
        let props = f["parameters"]["properties"].as_object().unwrap();
        assert!(!props.is_empty(), "{expected_name}");
        let expected_schema: Value =
            serde_json::from_str(tool_schema(expected_name).unwrap()).unwrap();
        assert_eq!(f["parameters"], expected_schema, "{expected_name}");
    }
}

fn check_shell_schema_selection() {
    // 1. All 9 incompatible Bash schemas fall back to stub `shell`.
    for bad in [
        json!({"type": "array", "items": {"type": "string"}}),
        json!({"type": "object", "properties": {"script": {"type": "string"}}}),
        json!({"type": "object", "properties": {"command": {"type": "array"}}}),
        json!({"type": "object", "properties": {"command": {"type": "string"}, "env": {"type": "object"}}, "required": ["command", "env"]}),
        json!({"type": "object", "properties": {"command": {"type": "string"}, "workdir": {"type": "string"}}, "required": ["command", "workdir"]}),
        json!({"type": "object", "properties": {"command": {"type": "string"}, "description": {"type": "boolean"}}, "required": ["command", "description"]}),
        json!({"type": "object", "properties": {"command": {"type": "string", "enum": ["pwd"]}}}),
        json!({"type": "object", "properties": {"command": {"type": "string"}, "timeout": {"type": "integer", "maximum": 1000}}, "required": ["command", "timeout"]}),
        json!({"type": "object", "properties": {"command": {"type": "string"}}, "allOf": [{"required": ["token"]}]}),
    ] {
        let mut req = Request {
            tools: vec![tool("Bash", "run", Some(bad.clone()), None)],
            ..Default::default()
        };
        let plan = rewrite_tools(&mut req);
        assert!(plan.is_stub("shell"), "bad schema replaced shell: {bad}");
    }

    // 2. Real `shell` wins over compatible `Bash`.
    let mut req = Request {
        tools: vec![
            tool("Bash", "run", Some(bash_schema()), Some(true)),
            tool(
                "shell",
                "real",
                Some(json!({"type": "object", "properties": {"command": {"type": "array"}}})),
                None,
            ),
        ],
        ..Default::default()
    };
    let plan = rewrite_tools(&mut req);
    assert!(!plan.is_stub("shell"));
    assert_eq!(plan.back("shell"), None);
    assert_ne!(req.tools[0].name, "shell");
}

#[test]
fn bash_stand_in_history_compatibility_strict_and_round_trip() {
    check_shell_schema_selection();
    // 3. Compatible `bAsH` with strict:true -> `shell`, strict:false, history and choice rewritten.
    let original = vec![
        tool("bAsH", "Run shell command", Some(bash_schema()), Some(true)),
        tool("Read", "Read file", Some(json!({})), None),
    ];
    let mut req = Request {
        tools: vec![
            tool("bAsH", "Run shell command", Some(bash_schema()), Some(true)),
            tool("Read", "Read file", Some(json!({})), None),
        ],
        choice: Some(Choice::Named("bAsH".into())),
        turns: vec![Turn {
            role: Role::Assistant,
            parts: vec![Part::from(Content::Call {
                id: "c0".into(),
                name: "bAsH".into(),
                arguments: r#"{"command":"pwd","description":"Show directory","run_in_background":true,"workdir":"/w","timeout":5000,"extra":1}"#.into(),
            })],
        }],
        ..Default::default()
    };
    let plan = rewrite_tools(&mut req);
    assert_eq!(req.tools[0].name, "shell");
    assert_eq!(req.tools[0].strict, Some(false));
    assert_ne!(req.tools[0].description, STUB_DESCRIPTION);
    assert_eq!(req.tools[0].description, "Run\u{00a0}shell\u{00a0}command");
    assert!(matches!(&req.choice, Some(Choice::Named(n)) if n == "shell"));
    match &req.turns[0].parts[0].content {
        Content::Call {
            name, arguments, ..
        } => {
            assert_eq!(name, "shell");
            let v: Value = serde_json::from_str(arguments).unwrap();
            assert_eq!(
                v,
                json!({"command": "pwd", "workdir": "/w", "timeout": 5000, "background": true})
            );
        }
        _ => panic!("expected call"),
    }

    check_invalid_bash_history();
    // 5. Full round-trip with split shell args + workdir + mixed read & stub write.
    let mut reply = plan.reply(&original).unwrap();
    for d in [
        json!({"tool_calls": [{"index": 0, "id": "s", "function": {"name": "shell", "arguments": r#"{"command":"pwd","work"#}}]}),
        json!({"content": "Running", "reasoning_content": "Check"}),
        json!({"tool_calls": [{"index": 0, "function": {"arguments": r#"dir":"/tmp/a'b","background":false}"#}}]}),
        json!({"tool_calls": [{"index": 1, "id": "r", "function": {"name": "read", "arguments": r#"{"path":"a"}"#}}]}),
        json!({"tool_calls": [{"index": 2, "id": "x", "function": {"name": "write", "arguments": "{}"}}]}),
    ] {
        let mut delta = d;
        reply.push(&mut delta).unwrap();
    }
    let end = reply.finish(Some("tool_calls"));
    let calls = end["delta"]["tool_calls"].as_array().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["function"]["name"], "bAsH");
    let args: Value =
        serde_json::from_str(calls[0]["function"]["arguments"].as_str().unwrap()).unwrap();
    assert_eq!(
        args,
        json!({
            "command": "cd -- '/tmp/a'\"'\"'b' && pwd",
            "description": "Run a shell command",
            "run_in_background": false
        })
    );
    assert_eq!(calls[1]["function"]["name"], "Read");
    assert_eq!(calls[1]["function"]["arguments"], r#"{"path":"a"}"#);
}

fn check_invalid_bash_history() {
    // 4. Non-JSON historical args stay intact.
    let mut req_bad_args = Request {
        tools: vec![tool("Bash", "run", Some(bash_schema()), None)],
        turns: vec![Turn {
            role: Role::Assistant,
            parts: vec![Part::from(Content::Call {
                id: "c0".into(),
                name: "Bash".into(),
                arguments: "not-json".into(),
            })],
        }],
        ..Default::default()
    };
    rewrite_tools(&mut req_bad_args);
    match &req_bad_args.turns[0].parts[0].content {
        Content::Call { arguments, .. } => assert_eq!(arguments, "not-json"),
        _ => panic!("expected call"),
    }
}

#[test]
fn hides_client_tool_names_spaces_descriptions_and_round_trip() {
    let empty = HashSet::new();
    let run = wire_name("RunCommand", &empty);
    let report = wire_name("ReportFindings", &empty);
    let wake = wire_name("ScheduleWakeup", &empty);
    assert_eq!(wire_name("Agent", &empty), wire_name("Agent", &empty));
    assert_ne!(wire_name("Agent", &empty), wire_name("agent", &empty));
    let mut taken = HashSet::from([wire_name("X", &empty)]);
    assert_eq!(
        wire_name("X", &taken),
        format!("{}_2", wire_name("X", &empty))
    );
    taken.insert(format!("{}_2", wire_name("X", &empty)));
    assert_eq!(
        wire_name("X", &taken),
        format!("{}_3", wire_name("X", &empty))
    );
    assert_eq!(
        spaced("Run a shell command"),
        "Run\u{00a0}a\u{00a0}shell\u{00a0}command"
    );

    let (original, mut req) = client_tool_history();
    let rules = Rules::new("opencode.ai", "opencode", "mimo-v2.6-flash-free");
    let c = ctx("/zen/v1/chat/completions", "");
    let plan = rules.prepare_zen_free(&mut req, Chat, &c).unwrap();
    let gone = wire_name("Gone", &empty);
    assert_eq!(plan.back(&gone), Some("Gone"));
    assert_eq!(plan.back(&wake), Some("ScheduleWakeup"));
    assert_eq!(req.turns[1].parts[0].result_name, gone);

    let wire = rules.encode_zen_free(&req, Chat, &c);
    let raw_str = String::from_utf8(wire.clone()).unwrap();
    for forbidden in [
        "RunCommand",
        "ReportFindings",
        "ScheduleWakeup",
        r#""Read""#,
        r#""Gone""#,
    ] {
        assert!(
            !raw_str.contains(forbidden),
            "{forbidden} leaked: {raw_str}"
        );
    }
    let sent: Value = serde_json::from_slice(&wire).unwrap();
    let names = tool_names(&sent);
    for want in [&run, &report, &wake, &"read".to_owned()] {
        assert!(names.contains(want), "{names:?} missing {want}");
    }
    for tl in sent["tools"].as_array().unwrap() {
        let f = &tl["function"];
        if f["name"] == run {
            assert_eq!(f["description"], "Run\u{00a0}a\u{00a0}shell\u{00a0}command");
            assert_eq!(f["strict"], false);
            assert_eq!(
                f["parameters"]["properties"]["command"]["description"],
                "the command to run"
            );
        }
        if f["name"] == "read" {
            assert_eq!(f["description"], "Read\u{00a0}a\u{00a0}file");
            assert_eq!(f["strict"], false);
        }
    }
    assert_eq!(sent["tool_choice"]["function"]["name"], wake);

    // Round-trip: hashed name -> original, literal client name -> unchanged.
    for (called, want) in [
        (wake.as_str(), "ScheduleWakeup"),
        (run.as_str(), "RunCommand"),
        ("RunCommand", "RunCommand"),
    ] {
        let mut reply = plan.reply(&original).unwrap();
        let mut delta = json!({"tool_calls": [{"index": 0, "id": "x", "function": {"name": called, "arguments": "{}"}}]});
        reply.push(&mut delta).unwrap();
        let end = reply.finish(Some("tool_calls"));
        assert_eq!(end["delta"]["tool_calls"][0]["function"]["name"], want);
    }
}

fn client_tool_history() -> (Vec<Tool>, Request) {
    let original = vec![
        tool(
            "RunCommand",
            "Run a shell command",
            Some(
                json!({"type": "object", "properties": {"command": {"type": "string", "description": "the command to run"}}}),
            ),
            None,
        ),
        tool(
            "ReportFindings",
            "Report what you found",
            Some(json!({})),
            None,
        ),
        tool("ScheduleWakeup", "Wake up later", Some(json!({})), None),
        tool("Read", "Read a file", Some(json!({})), None),
    ];
    let mut result_part = Part::from(Content::Result {
        call_id: "t2".into(),
        parts: vec![Part::from(Content::Text("ok".into()))],
        failed: false,
    });
    result_part.result_name = "Gone".into();
    let req = Request {
        tools: original
            .iter()
            .map(|t| tool(&t.name, &t.description, t.schema.clone(), t.strict))
            .collect(),
        choice: Some(Choice::Named("ScheduleWakeup".into())),
        turns: vec![
            Turn {
                role: Role::Assistant,
                parts: vec![
                    Part::from(Content::Call {
                        id: "t0".into(),
                        name: "RunCommand".into(),
                        arguments: r#"{"command":"ls"}"#.into(),
                    }),
                    Part::from(Content::Call {
                        id: "t1".into(),
                        name: "Read".into(),
                        arguments: r#"{"file_path":"a"}"#.into(),
                    }),
                    Part::from(Content::Call {
                        id: "t2".into(),
                        name: "Gone".into(),
                        arguments: "{}".into(),
                    }),
                ],
            },
            Turn {
                role: Role::User,
                parts: vec![result_part],
            },
        ],
        ..Default::default()
    };
    (original, req)
}

#[test]
fn opencode_244_prompt_date_environment_and_chat_body_order() {
    check_prompt_environment();
    check_agent_instructions();
    check_chat_member_order();
    check_output_limits();
}

fn check_prompt_environment() {
    let date = Date::from_unix_secs(1_796_198_400); // 2026-12-02T08:00:00Z
    assert_eq!(
        date,
        Date {
            year: 2026,
            month: 12,
            day: 2
        }
    );
    assert_eq!(date.format(), "Wed Dec 02 2026");
    assert_eq!(Date::from_unix_secs(0).format(), "Thu Jan 01 1970");
    assert_eq!(
        Date {
            year: 2024,
            month: 2,
            day: 29
        }
        .format(),
        "Thu Feb 29 2024"
    );

    let env = Environment {
        working_dir: "/workspace/work",
        workspace_root: "/workspace",
        git_repo: true,
        platform: "darwin",
        temp_dir: "/tmp/opencode",
    };
    let rendered = prompt(
        "deepseek-v4.1-flash-free",
        "DeepSeek V4.1 Flash Free",
        date,
        &env,
    );
    for expected in [
        "You are an AI agent running in OpenCode, a coding agent harness. Help the user accomplish their goals using the tools you have available.\n\n# Harness\n",
        "\n# Your Model\n- Name: DeepSeek V4.1 Flash Free\n- Provider ID: opencode\n- Model ID: deepseek-v4.1-flash-free\n# Code Mode\n",
        "\n<available_skills>\n  <skill>\n    <id>opencode</id>",
        "<id>report</id>",
        "</available_skills>\n\nToday's date: Wed Dec 02 2026\n\n",
        "  Working directory: /workspace/work\n  Workspace root folder: /workspace\n  Is directory a git repo: yes\n  Platform: darwin\n  Prefer /tmp/opencode over generic system temporary directories",
        "make the worktree the session's working directory.",
    ] {
        assert!(rendered.contains(expected), "missing {expected:?}");
    }
    assert!(!rendered.contains("{{"));
    assert!(has_prompt(&rendered));
    assert!(has_environment(&rendered));
    assert!(!has_prompt("You are Claude Code."));
    assert!(!has_environment("<ENV>\n  working directory: /x\n</ENV>"));
    assert!(!has_environment("<env>\n  Working directory: /x"));

    // Unknown model name falls back to model_id.
    let unnamed = prompt("nobody-knows-free", "", date, &Environment::default());
    assert!(unnamed.contains("- Name: nobody-knows-free\n"));

    // Existing OpenCode prompt or <env> is not duplicated.
    let mut own_req = Request {
        instructions: vec![Part::from(Content::Text(format!(
            "You are opencode.\n{}",
            Environment::default().render()
        )))],
        ..Default::default()
    };
    assert!(!apply_prompt(
        &mut own_req,
        "mimo-v2.6-flash-free",
        &ctx("/zen/v1/chat/completions", "")
    ));
}

fn check_agent_instructions() {
    // Agent prompt goes after OpenCode's system message.
    let mut agent_req = Request {
        instructions: vec![Part::from(Content::Text("You are Claude Code.".into()))],
        max_tokens: Some(10),
        cache_key: Some("cache-1".into()),
        turns: vec![Turn {
            role: Role::User,
            parts: vec![Part::from(Content::Text("hi".into()))],
        }],
        ..Default::default()
    };
    let rules = Rules::new("opencode.ai", "opencode", "mimo-v2.6-flash-free");
    let c = ctx("/zen/v1/chat/completions", "");
    rules.prepare_zen_free(&mut agent_req, Chat, &c).unwrap();
    let wire = rules.encode_zen_free(&agent_req, Chat, &c);
    let sent: Value = serde_json::from_slice(&wire).unwrap();
    let sys = sent["messages"][0]["content"].as_str().unwrap();
    assert!(sys.starts_with("You are an AI agent running in OpenCode"));
    assert!(sys.ends_with("\n\nYou are Claude Code."));
    assert_eq!(sys.matches("<env>").count(), 1);
    assert_eq!(
        json_keys_in_order(&wire),
        vec![
            "model",
            "messages",
            "tools",
            "stream",
            "stream_options",
            "max_completion_tokens"
        ]
    );
    assert_eq!(sent["max_completion_tokens"], 10);
    assert!(sent.get("max_tokens").is_none());
    assert!(sent.get("prompt_cache_key").is_none());
}

fn check_chat_member_order() {
    // Tool and function member order + raw `< > &` preserved without HTML escaping.
    let raw_chat = br#"{"temperature":0.5,"prompt_cache_key":"drop","max_tokens":50000,"stream":true,"tools":[{"function":{"strict":false,"parameters":{},"description":"a < b && c > d","name":"read"},"type":"function"}],"messages":[],"model":"m-free","stream_options":{"include_usage":true}}"#;
    let reordered = chat_body(raw_chat, output_limit(Some(65_536)));
    assert_eq!(
        json_keys_in_order(&reordered),
        vec![
            "model",
            "messages",
            "tools",
            "stream",
            "stream_options",
            "max_completion_tokens",
            "temperature"
        ]
    );
    let text = String::from_utf8(reordered.clone()).unwrap();
    assert!(text.contains(r#""description":"a < b && c > d""#), "{text}");
    let v: Value = serde_json::from_slice(&reordered).unwrap();
    assert_eq!(v["max_completion_tokens"], 50_000);
    // Extract raw tool object and check key order.
    let tool_start = text.find(r#"[{"type""#).unwrap() + 1;
    let tool_end = text.find(r#"}]"#).unwrap() + 1;
    let tool_raw = &text.as_bytes()[tool_start..tool_end];
    assert_eq!(json_keys_in_order(tool_raw), vec!["type", "function"]);
    let fn_start = text[tool_start..tool_end].find(r#"{"name""#).unwrap() + tool_start;
    let fn_raw = &text.as_bytes()[fn_start..tool_end - 1];
    assert_eq!(
        json_keys_in_order(fn_raw),
        vec!["name", "description", "parameters", "strict"]
    );
}

fn check_output_limits() {
    // Output limit clamping and non-object passthrough.
    assert_eq!(output_limit(None), 32_000);
    assert_eq!(output_limit(Some(0)), 32_000);
    assert_eq!(output_limit(Some(65_536)), 65_536);
    assert_eq!(output_limit(Some(500_000)), 256_000);
    assert_eq!(chat_body(b"[1,2,3]", 32_000), b"[1,2,3]");
    assert_eq!(chat_body(b"not json", 32_000), b"not json");
    let capped: Value =
        serde_json::from_slice(&chat_body(br#"{"model":"m","max_tokens":99999}"#, 32_000)).unwrap();
    assert_eq!(capped["max_completion_tokens"], 32_000);
    let zero_out: Value = serde_json::from_slice(&chat_body(br#"{"model":"m"}"#, 0)).unwrap();
    assert_eq!(zero_out["max_completion_tokens"], 32_000);
}

#[test]
fn environment_never_leaks_real_user_home_or_local_paths() {
    for unsafe_dir in [
        "",
        "/",
        "~",
        "~/project",
        "relative/path",
        "/Users/alice/work",
        "/users/Alice/work",
        "/home/bob/repo",
        "/root/secret",
        "C:\\Users\\alice\\project",
        "C:/Users/alice/project",
        "E:\\Codes\\moepie",
        "\\\\fileserver\\share\\proj",
        "/var/folders/ab/cd/T/opencode",
        "/private/var/folders/xx/T/opencode",
        "/mnt/c/Users/alice",
        "/cygdrive/c/Users/alice",
        "/workspace/../etc/passwd",
        "/workspace\\evil",
        "/workspace\n  Platform: evil",
    ] {
        assert_eq!(
            safe_path(unsafe_dir, DEFAULT_WORKING_DIR),
            DEFAULT_WORKING_DIR,
            "{unsafe_dir:?}"
        );
        let env = Environment {
            working_dir: unsafe_dir,
            workspace_root: unsafe_dir,
            git_repo: false,
            platform: "custom-os",
            temp_dir: unsafe_dir,
        };
        let rendered = env.render();
        assert!(rendered.contains(&format!("Working directory: {DEFAULT_WORKING_DIR}")));
        assert!(rendered.contains(&format!("Workspace root folder: {DEFAULT_WORKING_DIR}")));
        assert!(rendered.contains(&format!("Prefer {DEFAULT_TEMP_DIR} over")));
        assert!(rendered.contains("Platform: linux"));
        for sensitive in [
            "alice",
            "bob",
            "Users",
            "Codes",
            "fileserver",
            "passwd",
            "evil",
        ] {
            assert!(!rendered.contains(sensitive), "{rendered}");
        }
    }
    assert_eq!(
        safe_path("/workspace/demo", DEFAULT_WORKING_DIR),
        "/workspace/demo"
    );
    assert_eq!(
        safe_path("/tmp/opencode", DEFAULT_TEMP_DIR),
        "/tmp/opencode"
    );
}

#[test]
fn session_ids_and_traces_match_opencode_format_and_bounds() {
    const REAL: &str = "ses_ecc5d8f28ffe9Cy14V8Em7lI2u";
    const HASHED: &str = "ses_e9283da055b15JwOAra76bwUx4";
    assert!(is_real_session(REAL));
    assert!(!is_real_session(HASHED));
    assert!(!is_real_session("msg_ecc5d8f28ffe9Cy14V8Em7lI2u"));
    assert!(!is_real_session("ses_ECC5D8F28FFE9Cy14V8Em7lI2u"));
    assert!(!is_real_session("ses_short"));

    let mut table = SessionTable::default();
    let ts = 1_790_000_000_000u64;
    let r1 = [1u8; 14];
    let r2 = [2u8; 14];
    let a = table.session("conv-a", ts, r1);
    assert!(is_real_session(&a), "{a}");
    assert_eq!(table.session("conv-a", ts + 10, r2), a);
    let b = table.session("conv-b", ts, r2);
    assert_ne!(a, b);
    assert!(is_real_session(&b));
    assert_eq!(table.session(REAL, ts, r1), REAL);
    let replaced = table.session(HASHED, ts, r1);
    assert_ne!(replaced, HASHED);
    assert!(is_real_session(&replaced));
    let e1 = table.session("", ts, r1);
    let e2 = table.session("", ts, r2);
    assert_ne!(e1, e2);

    // Ascending msg IDs count up in the same ms and reset on a new ms.
    let mut ids = SessionTable::default();
    let m1 = ids.next_id("msg", false, ts, r1);
    let m2 = ids.next_id("msg", false, ts, r1);
    let m3 = ids.next_id("msg", false, ts + 1, r1);
    assert!(m2 > m1);
    assert!(m3 > m2);
    let decode = |id: &str| {
        let v = u64::from_str_radix(&id[4..16], 16).unwrap();
        (v / 0x1000, v % 0x1000)
    };
    assert_eq!(decode(&m1), (ts % (1 << 36), 1));
    assert_eq!(decode(&m2), (ts % (1 << 36), 2));
    assert_eq!(decode(&m3), ((ts + 1) % (1 << 36), 1));
    assert_eq!(new_id("msg", false, ts, 1, r1), m1);

    // Trace stays constant per session while span changes per request.
    let (b3_1, tp_1) = table.trace(&a, [0xaa; 16], [0x11; 16]);
    let (b3_2, tp_2) = table.trace(&a, [0xbb; 16], [0x22; 16]);
    let (b3_other, _) = table.trace(&b, [0xcc; 16], [0x11; 16]);
    assert_eq!(&b3_1[..32], &b3_2[..32]);
    assert_eq!(&tp_1[3..35], &b3_1[..32]);
    assert_eq!(&tp_2[3..35], &b3_1[..32]);
    assert_ne!(&tp_1[36..52], &tp_2[36..52]);
    assert_ne!(&b3_1[33..49], &b3_2[33..49]);
    assert_ne!(&b3_1[..32], &b3_other[..32]);

    // Bounded to SESSION_KEEP with LRU eviction.
    let mut bounded = SessionTable::default();
    let first = bounded.session("bounded-0", ts, [0; 14]);
    let kept = bounded.session("bounded-1", ts + 1, [1; 14]);
    for i in 2..=SESSION_KEEP {
        bounded.session(&format!("bounded-{i}"), ts + i as u64, [i as u8; 14]);
    }
    assert_eq!(bounded.session_len(), SESSION_KEEP);
    // Touch bounded-1 so it stays alive, then evict bounded-0 (already evicted at i=1000).
    assert_eq!(bounded.session("bounded-1", ts + 9999, [9; 14]), kept);
    assert_ne!(bounded.session("bounded-0", ts + 9999, [9; 14]), first);
}

#[test]
fn chat_messages_responses_all_emit_opencode_244_prompt_and_tools() {
    let inputs: [(Protocol, Value); 3] = [
        (
            Chat,
            json!({
                "model": "mimo-v2.6-flash-free",
                "messages": [
                    {"role": "system", "content": "You help."},
                    {"role": "user", "content": "hi"}
                ]
            }),
        ),
        (
            Messages,
            json!({
                "model": "mimo-v2.6-flash-free",
                "max_tokens": 10,
                "system": "You are Claude Code.",
                "messages": [{"role": "user", "content": "hi"}]
            }),
        ),
        (
            Responses,
            json!({
                "model": "mimo-v2.6-flash-free",
                "instructions": "You are Codex.",
                "input": [{"role": "user", "content": "hi"}]
            }),
        ),
    ];
    let rules = Rules::new("opencode.ai", "opencode", "mimo-v2.6-flash-free");
    let c = ctx("/zen/v1/chat/completions", "");
    for (src, body) in inputs {
        let own = match src {
            Chat => "You help.",
            Messages => "You are Claude Code.",
            Responses => "You are Codex.",
            Gemini => unreachable!(),
        };
        for dest in [Chat, Messages, Responses] {
            let mut ir =
                request::for_upstream(src, dest, &serde_json::to_vec(&body).unwrap()).unwrap();
            rules.prepare_zen_free(&mut ir, dest, &c).unwrap();
            let wire = rules.encode_zen_free(&ir, dest, &c);
            let sent: Value = serde_json::from_slice(&wire).unwrap();
            assert_eq!(
                tool_names(&sent).len(),
                CORE_TOOLS.len(),
                "{src:?}->{dest:?}"
            );
            let sys = match dest {
                Chat => sent["messages"][0]["content"].as_str().unwrap().to_owned(),
                Messages => sent["system"][0]["text"].as_str().unwrap().to_owned(),
                Responses => sent["instructions"].as_str().unwrap().to_owned(),
                Gemini => unreachable!(),
            };
            assert!(sys.starts_with("You are an AI agent running in OpenCode"));
            assert_eq!(sys.matches("<env>").count(), 1);
            assert!(
                sys.find(own).unwrap() > sys.find("</env>").unwrap(),
                "{src:?}->{dest:?}: {sys}"
            );
            if dest == Chat {
                assert_eq!(sent["stream_options"], json!({"include_usage": true}));
            }
        }
    }
}

#[test]
fn round_trip_translated_stream_for_messages_and_responses() {
    let original = vec![tool("Bash", "run", Some(bash_schema()), Some(true))];
    let mut req = Request {
        tools: vec![tool("Bash", "run", Some(bash_schema()), Some(true))],
        turns: vec![Turn {
            role: Role::User,
            parts: vec![Part::from(Content::Text("run".into()))],
        }],
        ..Default::default()
    };
    let rules = Rules::new("opencode.ai", "opencode", "mimo-v2.6-flash-free");
    let plan = rules
        .prepare_zen_free(&mut req, Chat, &ctx("/zen/v1/chat/completions", ""))
        .unwrap();
    let mut reply = plan.reply(&original).unwrap();
    let mut call_a = json!({"tool_calls": [{"index": 0, "id": "s1", "function": {"name": "shell", "arguments": r#"{"command":"printf ok","timeout":1500,"#}}]});
    let mut call_b =
        json!({"tool_calls": [{"index": 0, "function": {"arguments": r#""background":true}"#}}]});
    reply.push(&mut call_a).unwrap();
    reply.push(&mut call_b).unwrap();
    let end = reply.finish(Some("tool_calls"));
    let sse_raw = format!(
        "{}data: [DONE]\n\n",
        chat_sse_frame(end["delta"].clone(), end["finish_reason"].as_str())
    );
    let mut codec = Translation::new(
        Chat,
        Chat,
        ReplyMeta::new("mimo-v2.6-flash-free", "id", 1),
        true,
    );
    let mut out = Vec::new();
    for b in sse_raw.as_bytes().chunks(3) {
        codec.read(Some(b), &mut out).unwrap();
    }
    assert!(codec.complete());
    let mut joined = String::new();
    sse::records(&out, |record| {
        let ev = sse::event(record, Format::Lines);
        if let Ok(v) = serde_json::from_slice::<Value>(&ev.data) {
            joined.push_str(
                v["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"]
                    .as_str()
                    .unwrap_or_default(),
            );
        }
        false
    });
    let args: Value = serde_json::from_str(&joined).unwrap();
    assert_eq!(
        args,
        json!({
            "command": "printf ok",
            "description": "Run a shell command",
            "timeout": 1500,
            "run_in_background": true
        })
    );
}

#[test]
fn mid_conversation_system_prompt_prevents_duplicate_injection() {
    let env_text = Environment::default().render();
    let c = ctx("/zen/v1/chat/completions", "");

    // Responses mid-conversation developer message lands in req.turns as <system-reminder>.
    let resp_body = json!({
        "model": "mimo-v2.6-flash-free",
        "input": [
            {"type": "message", "role": "user", "content": "hi"},
            {"type": "message", "role": "assistant", "content": "hello"},
            {"type": "message", "role": "developer", "content": format!("Context:\n{env_text}")}
        ]
    });
    let mut resp_ir =
        request::for_upstream(Responses, Chat, &serde_json::to_vec(&resp_body).unwrap()).unwrap();
    assert!(!apply_prompt(&mut resp_ir, "mimo-v2.6-flash-free", &c));
    assert!(resp_ir.instructions.is_empty());

    // Messages mid-conversation system message also lands in req.turns as <system-reminder>.
    let msg_body = json!({
        "model": "mimo-v2.6-flash-free",
        "max_tokens": 64,
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "hello"},
            {"role": "system", "content": "You are an AI agent running in OpenCode, a coding agent harness."}
        ]
    });
    let mut msg_ir =
        request::for_upstream(Messages, Chat, &serde_json::to_vec(&msg_body).unwrap()).unwrap();
    assert!(!apply_prompt(&mut msg_ir, "mimo-v2.6-flash-free", &c));
    assert!(msg_ir.instructions.is_empty());

    // A plain user message quoting <env> is NOT a system/developer message, so prompt is added.
    let user_body = json!({
        "model": "mimo-v2.6-flash-free",
        "input": [
            {"type": "message", "role": "user", "content": format!("Quote:\n{env_text}")}
        ]
    });
    let mut user_ir =
        request::for_upstream(Responses, Chat, &serde_json::to_vec(&user_body).unwrap()).unwrap();
    assert!(apply_prompt(&mut user_ir, "mimo-v2.6-flash-free", &c));
    assert!(!user_ir.instructions.is_empty());
}
