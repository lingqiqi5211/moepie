use moepie_protocol::quirks::codex::{
    InputMode, compact_key, local_summary, local_turn, plain_compact, prepare_input, previous_model,
};
use serde_json::{Value, json};
fn bytes(v: Value) -> Vec<u8> {
    serde_json::to_vec(&v).unwrap()
}
fn parse(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap()
}
const META: &str = r#"{"compaction":{"implementation":"responses_compaction_v2","reason":"model_downshift"}, "x":1}"#;
const LOCAL: &str =
    r#"{"compaction":{"implementation":"responses","reason":"model_downshift"}, "x":1}"#;

#[test]
fn trigger_and_native_input() {
    let body = bytes(
        json!({"model":"a","input":[{"type":"additional_tools"},{"type":"message","role":"user","content":"hi"},{"type":"compaction_trigger"},{"type":"additional_tools"}],"tools":[1],"parallel_tool_calls":true,"tool_choice":"required","client_metadata":{"x-codex-turn-metadata":META,"z":2}}),
    );
    for mode in [InputMode::Native, InputMode::Own] {
        let x = prepare_input(body.clone(), mode, None);
        assert_eq!(x.body, body);
        assert!(!x.compact);
    }
    let x = prepare_input(body, InputMode::Summary, Some("routed"));
    assert!(x.compact);
    let b = parse(&x.body);
    assert_eq!(b["model"], "routed");
    assert_eq!(b["tools"], json!([]));
    assert_eq!(b["parallel_tool_calls"], false);
    assert_eq!(b["tool_choice"], "auto");
    assert_eq!(
        b["client_metadata"],
        json!({"x-codex-turn-metadata":LOCAL,"z":2})
    );
    assert_eq!(b["input"].as_array().unwrap().len(), 2);
    assert_eq!(b["input"][0]["content"], "hi");
    let prompt = &b["input"][1];
    assert_eq!(prompt["role"], "user");
    assert!(
        prompt["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("You are performing a CONTEXT CHECKPOINT COMPACTION.")
    );
    let plain = parse(&plain_compact(x.body.clone()).unwrap());
    assert_eq!(&plain["input"][1], prompt);
    assert_eq!(
        plain["input"][0]["content"][0]["text"],
        "This is the conversation so far:\n\n[user]\nhi\n\n"
    );
    assert!(local_summary(&x.body, "test").unwrap().ends_with("\nhi\n"));
    let model = prepare_input(br#"{"model":"a"}"#.to_vec(), InputMode::Own, Some("b"));
    assert_eq!(parse(&model.body), json!({"model":"b"}));
}

#[test]
fn portable_summaries_and_foreign_reasoning() {
    let body = bytes(
        json!({"input":[{"type":"compaction","encrypted_content":"magpie1:aGk="},{"type":"compaction_summary","encrypted_content":"magpie1:aG\r\nk="},{"type":"compaction","encrypted_content":"native"},{"type":"reasoning","content":null,"encrypted_content":"readable"},{"type":"reasoning","content":[],"encrypted_content":"readable"},{"type":"reasoning","encrypted_content":"readable"},{"type":"reasoning","content":[],"encrypted_content":"magpie-claude1:x"},{"type":"reasoning","content":[1],"encrypted_content":"foreign"},{"type":"reasoning","content":"foreign","encrypted_content":"x"},{"type":"reasoning"},{"type":"compaction_summary","encrypted_content":"magpie1:bad!"}]}),
    );
    for mode in [InputMode::Own, InputMode::Native, InputMode::Summary] {
        let x = prepare_input(body.clone(), mode, None);
        assert_eq!(x.invalid_summaries, [10]);
        assert!(!x.compact);
        let v = parse(&x.body);
        assert_eq!(v["input"][0], v["input"][1]);
        assert_eq!(v["input"][0]["role"], "user");
        assert!(
            v["input"][0]["content"][0]["text"]
                .as_str()
                .unwrap()
                .ends_with("\nhi")
        );
        let end = if mode == InputMode::Own { 6 } else { 10 };
        assert_eq!(
            &v["input"].as_array().unwrap()[2..],
            &parse(&body)["input"].as_array().unwrap()[2..end]
        );
    }
}

#[test]
fn claude_envelopes_stay_off_responses_relays() {
    let summary = json!([{"type":"summary_text","text":"visible"}]);
    let native = json!({"type":"reasoning","encrypted_content":"gAAAA-openai-sealed"});
    let b = bytes(json!({"model":"relay","input":[
        {"type":"reasoning","encrypted_content":"magpie-claude1:x","summary":summary},
        {"type":"reasoning","encrypted_content":"magpie-claude1:y"},native
    ]}));
    let request = moepie_protocol::chat::Request::parse(&b).unwrap();
    let out = request.native("relay", moepie_protocol::Protocol::Responses);
    assert_eq!(
        parse(&out)["input"],
        json!([{"type":"reasoning","summary":summary},native])
    );
    assert_eq!(
        parse(&prepare_input(b, InputMode::Own, None).body)["input"],
        json!([native])
    );
}

#[test]
fn metadata_and_guard_key() {
    assert_eq!(local_turn(META).as_deref(), Some(LOCAL));
    for s in [
        LOCAL,
        "{}",
        "bad",
        r#"{"compaction":{"implementation": "x"}}"#,
        r#"{"compaction":{"implementation":"v2"},"implementation":"v2"}"#,
        r#"{"compaction":{}}"#,
    ] {
        assert_eq!(local_turn(s), None);
    }
    let b = bytes(
        json!({"model":"a","prompt_cache_key":"thread","client_metadata":{"x-codex-turn-metadata":META}}),
    );
    assert!(previous_model("", &b));
    assert!(!previous_model("{}", &b));
    assert!(previous_model(
        r#"{"compaction":{"reason":"comp_hash_changed"}}"#,
        b""
    ));
    assert!(!previous_model(r#"{"compaction":{"reason":"manual"}}"#, &b));
    for raw in [
        "bad",
        "{}",
        r#"{"prompt_cache_key":""}"#,
        r#"{"model":3,"prompt_cache_key":"x"}"#,
    ] {
        assert!(!previous_model("", raw.as_bytes()));
        assert_eq!(compact_key(raw.as_bytes()), None);
    }
    assert_eq!(compact_key(&b).as_deref(), Some("a\0thread"));
    assert_eq!(
        compact_key(br#"{"prompt_cache_key":"x"}"#).as_deref(),
        Some("\0x")
    );
}

#[test]
fn plain_transcript() {
    let b = bytes(
        json!({"previous_response_id":"x","other":2,"input":[{"role":"user","content":[{"text":"a"},{"text":""},{"text":"b"}]},{"type":"agent_message","content":"c"},{"type":"message","role":"assistant","content":"d"},{"type":"function_call","name":"run","arguments":"arg","input":"unused"},{"type":"custom_tool_call","name":"f","input":"i"},{"type":"function_call_output","output":"x"},{"type":"custom_tool_call_output","output":[{"text":"y"}]},{"type":"reasoning","summary":[{"text":"z"}],"content":"secret"},{"type":"unknown","content":"hidden"},{"content":"  "},{"content":"no role"}]}),
    );
    let out = parse(&plain_compact(b.clone()).unwrap());
    assert_eq!(out["other"], 2);
    assert!(out.get("previous_response_id").is_none());
    assert_eq!(
        out["input"][0]["content"][0]["text"],
        "This is the conversation so far:\n\n[user]\na\nb\n\n[user]\nc\n\n[assistant]\nd\n\n[tool call]\nrun arg\n\n[tool call]\nf i\n\n[tool output]\nx\n\n[tool output]\ny\n\n[reasoning]\nz\n\n[user]\nno role\n\n"
    );
    let s = local_summary(&b, "unavailable").unwrap();
    assert!(
        s.contains("(unavailable)")
            && s.ends_with(
                "## The user's messages\n\na\nb\n\nc\n\nno role\n\n## The last reply\n\nd\n"
            )
    );
    assert!(!s.contains("magpie") && !s.contains("moepie"));
}

#[test]
fn sealed_transcripts_keep_visible_text_and_explain_each_gap() {
    let b = bytes(json!({"input":[
        {"type":"agent_message","content":[{"type":"input_text","text":"Message Type: MESSAGE\nvisible"},{"type":"encrypted_content","encrypted_content":"gAAAAAb","text":"cipher-copy"}]},
        {"type":"agent_message","content":[{"type":"input_text","text":"Message Type: NEW_TASK\nassign"},{"type":"encrypted_content","encrypted_content":"gAAAAAc"}]},
        {"Type":"agent_message","Content":[{"Type":"encrypted_content","Encrypted_Content":"gAAAAAd"}]},
        {"role":"assistant","content":"after"}
    ]}));
    let plain = parse(&plain_compact(b.clone()).unwrap());
    let local = local_summary(&b, "test").unwrap();
    for text in [
        plain["input"][0]["content"][0]["text"].as_str().unwrap(),
        &local,
    ] {
        assert!(text.contains("visible") && text.contains("assign") && text.contains("after"));
        assert_eq!(
            text.matches("[An encrypted agent message could not be included.]")
                .count(),
            1
        );
        assert_eq!(
            text.matches("[Encrypted agent task content could not be included.]")
                .count(),
            2
        );
        assert!(!text.contains("gAAAAA") && !text.contains("cipher-copy"));
    }
}

#[test]
fn compact_byte_budgets() {
    let tool = format!("{}好{}", "a".repeat(1999), "b".repeat(1999));
    let b = bytes(
        json!({"input":[{"content":"old"},{"role":"assistant","content":"previous"},{"content":"z".repeat(400001)},{"type":"function_call_output","output":tool},{"content":" latest "},{"role":"assistant","content":" last "}]}),
    );
    let s = local_summary(&b, "deadline").unwrap();
    assert!(
        s.contains("latest 1 of 3 messages")
            && s.ends_with("\nlatest\n\n## The last reply\n\nlast\n")
    );
    let out = parse(&plain_compact(b).unwrap());
    let t = out["input"][0]["content"][0]["text"].as_str().unwrap();
    assert_eq!(
        t.len(),
        400000 + "This is the conversation so far:\n\n…\n".len()
    );
    assert!(
        t.starts_with("This is the conversation so far:\n\n…\nzz")
            && t.contains("aa\n…\nbb")
            && t.ends_with("[assistant]\n last \n\n")
    );
    assert!(!t.contains('\u{fffd}'));
    let edge = bytes(
        json!({"input":[{"content":"a".repeat(80000)},{"type":"function_call_output","output":"b".repeat(4000)}]}),
    );
    assert!(
        local_summary(&edge, "x")
            .unwrap()
            .ends_with(&format!("{}\n", "a".repeat(80000)))
    );
    assert!(
        !String::from_utf8(plain_compact(edge).unwrap())
            .unwrap()
            .contains('…')
    );
}

#[test]
fn invalid_summary_position_counts_nonobjects() {
    let b = bytes(json!({"input":[42,{"type":"compaction","encrypted_content":"magpie1:!"}]}));
    let out = prepare_input(b, InputMode::Own, None);
    assert_eq!(out.invalid_summaries, [1]);
    assert_eq!(parse(&out.body), json!({"input":[42]}));
}
