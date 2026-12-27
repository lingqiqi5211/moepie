use moepie_protocol::quirks::{
    Rules,
    codex::{Account, Target},
};
use serde_json::{Value, json};

fn target(host: &str, account: Account) -> Target<'_> {
    Target {
        rules: Rules::new(host, "", "model"),
        account,
    }
}
fn native() -> Target<'static> {
    target("relay.invalid", Account::Codex)
}
fn bytes(v: Value) -> Vec<u8> {
    serde_json::to_vec(&v).unwrap()
}
fn parse(b: &[u8]) -> Value {
    serde_json::from_slice(b).unwrap()
}

#[test]
fn prefixes_and_pairs() {
    let id = "a".repeat(65);
    let hash = "635361c48bb9eab14198e76ea8ab7f1a41685d6ad62aa9146d301d4f17eb0ae0";
    let body = bytes(json!({"input":[
        {"type":"tool_search_call","id":"fc_a_b","call_id":id},
        {"type":"custom_tool_call","id":"ab_","call_id":format!(" {id} ")},
        {"type":"custom_tool_call_output","call_id":id},
        {"type":"custom_tool_call","id":"xyz"},
        {"type":"message","id":"bad:好","call_id":"a".repeat(64)},
        {"type":"reasoning","id":"rs_!"},
        {"type":"reasoning","id":"a".repeat(64)},
        {"type":"custom_tool_call","id":""},null,42
    ]}));
    let relay = target("relay.invalid", Account::None);
    let r = parse(&relay.ids(body.clone(), false));
    assert_eq!(
        r["input"][0],
        json!({"type":"tool_search_call","id":"tsc_a_b","call_id":id})
    );
    assert_eq!(r["input"][4]["id"], "bad:好");
    let fixed = native().ids(body, false);
    assert_eq!(
        parse(&fixed)["input"],
        json!([
        {"type":"tool_search_call","id":"tsc_a_b","call_id":hash},
        {"type":"custom_tool_call","id":"ctc_ab_","call_id":hash},
        {"type":"custom_tool_call_output","call_id":hash},
        {"type":"custom_tool_call","id":"ctc_xyz"},
        {"type":"message","id":"bad__","call_id":"a".repeat(64)},
        {"type":"reasoning","id":"a".repeat(64)},
        {"type":"custom_tool_call","id":""},null,42])
    );
    assert_eq!(native().ids(fixed.clone(), false), fixed);
}

#[test]
fn strict_destinations_and_raw_fields() {
    let b = br#"{ "input" : [{"id":"bad.id","arguments":{"id":"x.y","n":12345678901234567890123456789}}] }"#.to_vec();
    for t in [
        target("api.openai.com", Account::None),
        target("x.openai.azure.com", Account::None),
        target("relay.invalid", Account::Copilot),
        native(),
    ] {
        let result = String::from_utf8(t.ids(b.clone(), false)).unwrap();
        assert!(result.contains("bad_id"));
        assert!(result.contains(r#"{"id":"x.y","n":12345678901234567890123456789}"#));
    }
    let other = target("notopenai.com", Account::Other);
    assert_eq!(other.ids(b.clone(), false), b);
    assert_eq!(parse(&other.ids(b, true))["input"][0]["id"], "bad_id");
    for clean in [
        r#"{ "input": [{"type":"tool_search_call","id":"tsc_x"},{"type":"custom_tool_call","id":"ctc_x"},{"id":"A_b-c9"}] }"#,
        r#"{ "input":"id" }"#,
        r#"{ "input": [{}] }"#,
        "bad id",
    ] {
        assert_eq!(
            native().ids(clean.as_bytes().to_vec(), false),
            clean.as_bytes()
        );
    }
}

#[test]
fn optional_and_required_handles() {
    let long = "x".repeat(65);
    let digest = "9537c5fdf120482f7d58d25e9ed583f52c02b4e304ea814db1633ad565aed7e9";
    for typ in [
        "",
        "message",
        "function_call",
        "function_call_output",
        "custom_tool_call",
        "custom_tool_call_output",
        "tool_search_call",
        "tool_search_output",
        "computer_call_output",
        "shell_call",
        "shell_call_output",
        "apply_patch_call",
        "apply_patch_call_output",
        "mcp_approval_response",
        "additional_tools",
        "compaction",
    ] {
        let result = native().ids(bytes(json!({"input":[{"type":typ,"id":long}]})), false);
        assert_eq!(parse(&result), json!({"input":[{"type":typ}]}));
    }
    for (typ, prefix) in [
        ("reasoning", "rs_"),
        ("web_search_call", "ws_"),
        ("file_search_call", "fs_"),
        ("computer_call", "cu_"),
        ("image_generation_call", "ig_"),
        ("code_interpreter_call", "ci_"),
        ("mcp_call", "mcp_"),
        ("mcp_list_tools", "mcpl_"),
        ("mcp_approval_request", "mcpr_"),
        ("new", ""),
    ] {
        let result = native().ids(bytes(json!({"input":[{"type":typ,"id":long}]})), false);
        assert_eq!(
            parse(&result)["input"][0]["id"],
            format!("{prefix}{}", &digest[..64 - prefix.len()])
        );
    }
    for (start, expected) in [
        ("a_", "a_"),
        ("a-1b_", "a-1b_"),
        ("a-1bc_", ""),
        ("_", ""),
        ("a!_", ""),
    ] {
        let result = native().ids(
            bytes(json!({"input":[{"type":"new","id":format!("{start}{long}")}]})),
            false,
        );
        let value = parse(&result);
        let id = value["input"][0]["id"].as_str().unwrap();
        assert!(
            id.starts_with(expected) && id[expected.len()..].bytes().all(|c| c.is_ascii_hexdigit())
        );
        assert_eq!(id.len(), 64);
    }
}
