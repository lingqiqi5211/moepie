use moepie_protocol::quirks::{
    Rules,
    codex::{Account, Target, instructions_after_input},
};
use serde_json::{Value, json};

fn account() -> Target<'static> {
    Target {
        rules: Rules::new("relay.invalid", "", ""),
        account: Account::Codex,
    }
}
fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}
fn parse(v: Vec<u8>) -> Value {
    serde_json::from_slice(&v).unwrap()
}
fn prepare(v: Value) -> Value {
    parse(account().account_body(bytes(&v), "base\nmore"))
}

#[test]
fn account_shape() {
    let body = json!({"model":"gpt-6-sol","instructions":"client","input":"hi","store":true,"stream":false,"tool_choice":"required","max_output_tokens":22,"max_completion_tokens":23,"temperature":0.1,"top_p":0.2,"previous_response_id":"p","user":"old","safety_identifier":"s","prompt_cache_options":{},"service_tier":"default","reasoning":{"effort":"ultra"},"include":["a"],"other":{"top_p":7}});
    assert_eq!(
        prepare(body.clone()),
        json!({"model":"gpt-6-sol","instructions":"base\nmore","input":[{"type":"message","role":"developer","content":[{"type":"input_text","text":"client"}]},{"type":"message","role":"user","content":[{"type":"input_text","text":"hi"}]}],"prompt_cache_key":"87084131-bf80-d42d-f110-4f47868ffe35","store":false,"stream":true,"tool_choice":"auto","parallel_tool_calls":true,"text":{"verbosity":"medium"},"reasoning":{"effort":"max","summary":"auto"},"include":["a","reasoning.encrypted_content"],"other":{"top_p":7}})
    );
    for tier in ["priority", "ultrafast"] {
        let out = prepare(
            json!({"service_tier":tier,"text":null,"reasoning":{"effort":"none"},"parallel_tool_calls":false,"include":["x"]}),
        );
        assert_eq!(out["service_tier"], tier);
        assert_eq!(out.get("text"), Some(&Value::Null));
        assert_eq!(out["parallel_tool_calls"], false);
        assert_eq!(out["reasoning"], json!({"effort":"none"}));
        assert_eq!(out["input"], json!([]));
        assert!(out.get("include").is_none() && out.get("prompt_cache_key").is_none());
    }
    let other = Target {
        account: Account::Other,
        ..account()
    };
    assert_eq!(other.account_body(bytes(&body), "x"), bytes(&body));
    for b in ["{", "null", "[]"] {
        assert_eq!(
            account().account_body(b.as_bytes().to_vec(), "base"),
            b.as_bytes()
        );
    }
}

#[test]
fn instruction_order_and_cache() {
    for model in [
        "GPT-6.2",
        "gpt-6.3-sol",
        "a/b/gpt-6.10",
        "gpt-7",
        "gpt-7.1-luna",
    ] {
        assert!(instructions_after_input(model));
    }
    for model in [
        "gpt-6",
        "gpt-6.1-sol",
        "gpt-5.9",
        "gpt-7.",
        "gpt-7.2x",
        "gpt-+7",
        "chatgpt-7",
        "o3",
        "",
    ] {
        assert!(!instructions_after_input(model));
    }
    let first = json!({"role":"user","type":"message","content":"hi"});
    for input in [
        json!([first]),
        json!([first,{"role":"user","content":"other"}]),
    ] {
        let out = prepare(json!({"model":"a/gpt-6.2","instructions":"client","input":input}));
        assert!(out.get("instructions").is_none());
        assert_eq!(out["input"][0]["content"][0]["text"], "base\nmore");
        assert_eq!(out["input"][1]["content"][0]["text"], "client");
        assert_eq!(
            out["prompt_cache_key"],
            "a56f5f57-4577-5357-30d6-0cf692ecff3c"
        );
    }
    let b=br#"{"input":[{"role":"user","content":[{"text":"<&>\u2028\u2029","n":12345678901234567890123456789}]}],"instructions":"client"}"#;
    let v = account().account_body(b.to_vec(), "base");
    assert!(String::from_utf8_lossy(&v).contains("12345678901234567890123456789"));
    assert_eq!(
        parse(v)["prompt_cache_key"],
        "583e874d-463c-f935-3ab7-effe8fe08b81"
    );
    let out = prepare(
        json!({"input":[first],"instructions":" base\ncustom","prompt_cache_key":"thread","reasoning":{"effort":"low","summary":null},"include":["reasoning.encrypted_content"]}),
    );
    assert_eq!(out["input"], json!([first]));
    assert_eq!(out["instructions"], " base\ncustom");
    assert_eq!(out["prompt_cache_key"], "thread");
    assert_eq!(out["include"], json!(["reasoning.encrypted_content"]));
    assert_eq!(out["reasoning"], json!({"effort":"low","summary":null}));
}

#[test]
fn empty_base_keeps_one_client_instruction() {
    let user = json!({"role":"user","content":"hi"});
    let developer = json!({"role":"developer","type":"message","content":[{"type":"input_text","text":"client"}]});
    for model in ["gpt-6.2-sol", "gpt-7", "gpt-6.1", "custom"] {
        let raw = bytes(&json!({"model":model,"instructions":"client","input":[user]}));
        let out = parse(account().account_body(raw, ""));
        if matches!(model, "gpt-6.2-sol" | "gpt-7") {
            assert!(out.get("instructions").is_none(), "{out}");
            assert_eq!(out["input"], json!([developer, user]));
        } else {
            assert_eq!(out["instructions"], "client");
            assert_eq!(out["input"], json!([user]));
        }
    }
}

#[test]
fn cache_key_matches_go_control_escapes() {
    for (content, expected) in [
        ("a\u{8}b", "2668a5bd-bd65-6a41-3af3-bbe6e7ba5885"),
        ("a\u{c}b", "ebf9131b-2563-89db-7e00-24490ddf7699"),
        (r"a\bb\f", "1ea4968a-b920-dc19-1866-3c06c0766b7f"),
    ] {
        let body = json!({"model":"gpt-6-sol","input":[{"role":"user","content":content}]});
        assert_eq!(prepare(body)["prompt_cache_key"], expected);
    }
}

#[test]
fn stateless_history() {
    let input = json!([1,{"role":"system","id":"a","status":"done"},{"type":"message","role":"system","status":"done"},{"type":"reasoning","status":"x"},{"type":"item_reference","id":"a"},{"type":"function_call_output","id":"n","namespace":"ns"},{"type":"custom_tool_call_output","call_id":"","id":"n"},{"type":"function_call_output","call_id":null,"id":"n"},{"type":"custom_tool_call_output","call_id":"x","output":{"foo":1}},{"type":"local_shell_call_output","output":"z"},{"type":"other","role":"system","status":"s","id":"a"}]);
    assert_eq!(
        prepare(json!({"input":input}))["input"],
        json!([1,{"role":"developer"},{"type":"message","role":"developer"},{"type":"reasoning"},input[5],input[6],input[7],{"type":"message","role":"assistant","content":"[Previous tool result; call_id=x]: {\"foo\":1}"},{"type":"message","role":"assistant","content":"[Previous tool result; call_id=unknown]: z"},{"type":"other","role":"system","status":"s"}])
    );
    let head = "a".repeat(15999);
    let out = prepare(
        json!({"input":[{"type":"function_call_output","name":"ls","call_id":" x ","output":format!("{head}好")}]}),
    );
    assert_eq!(
        out["input"][0]["content"],
        format!("[Previous ls result; call_id=x]: {head}\n...[truncated]")
    );
}

#[test]
fn call_types_and_aliases() {
    for (call, result) in [
        ("function_call", "function_call_output"),
        ("local_shell_call", "local_shell_call_output"),
        ("local_shell_call", "function_call_output"),
        ("custom_tool_call", "custom_tool_call_output"),
        ("tool_search_call", "tool_search_output"),
    ] {
        let out = prepare(
            json!({"input":[{"type":result,"call_id":"a".repeat(65),"id":"x"},{"type":call,"call_id":format!(" {} ","a".repeat(65)),"status":"ok"}]}),
        );
        let hash = "635361c48bb9eab14198e76ea8ab7f1a41685d6ad62aa9146d301d4f17eb0ae0";
        assert_eq!(
            out["input"],
            json!([{"type":result,"call_id":hash},{"type":call,"call_id":hash,"status":"ok"}])
        );
    }
    let out = prepare(
        json!({"input":[{"type":"custom_tool_call","call_id":"id"},{"type":"function_call_output","call_id":"id","output":"x"}]}),
    );
    assert_eq!(
        out["input"][1]["content"],
        "[Previous tool result; call_id=id]: x"
    );
}

#[test]
fn search_placement() {
    let cached = json!({"type":"web_search","external_web_access":false});
    let call = json!({"type":"web_search_call"});
    let b = bytes(&json!({"input":[call]}));
    let other = Target {
        account: Account::None,
        ..account()
    };
    assert_eq!(other.declare_search(b.clone(), true), b);
    let lite = json!({"type":"additional_tools","role":"developer","tools":[cached]});
    assert_eq!(
        parse(account().declare_search(b.clone(), true)),
        json!({"input":[lite,call],"tool_choice":"none"})
    );
    assert_eq!(
        parse(account().declare_search(b, false)),
        json!({"input":[call],"tools":[cached],"tool_choice":"none"})
    );
    assert_eq!(
        prepare(json!({"input":[call],"reasoning":{"context":"all_turns"}}))["input"],
        json!([lite, call])
    );
    let first = json!({"type":"additional_tools","tools":[{"type":"function"}]});
    let out = prepare(json!({"input":[first,call,{"type":"additional_tools","tools":[]}]}));
    assert_eq!(
        out["input"][0]["tools"],
        json!([{"type":"function"},cached])
    );
    assert_eq!(out["input"][2]["tools"], json!([]));
    assert_eq!(out["tool_choice"], "auto");
    let out = prepare(
        json!({"input":[call],"tools":[{"type":"namespace","name":"other","tools":[{"type":"function","name":"run"}]}]}),
    );
    assert_eq!(out["tools"][1], cached);
    assert_eq!(out["tool_choice"], "auto");
}

#[test]
fn search_choice_tracks_tools_offered_only_in_history() {
    let cached = json!({"type":"web_search","external_web_access":false});
    let call = json!({"type":"web_search_call"});
    let function = json!({"type":"function","name":"read"});
    for (tools, choice) in [(json!([]), "none"), (json!([function]), "auto")] {
        let additional = json!({"type":"additional_tools","tools":tools});
        let body = json!({"input":[call,additional],"tool_choice":"auto"});
        let out = parse(account().declare_search(bytes(&body), false));
        let mut expected = tools;
        expected.as_array_mut().unwrap().push(cached.clone());
        assert_eq!(
            out,
            json!({"input":[call,{"type":"additional_tools","tools":expected}],"tool_choice":choice})
        );
    }
}

#[test]
fn search_exclusions() {
    let call = json!({"type":"web_search_call"});
    for tool in [
        json!({"type":"web_search_preview"}),
        json!({"type":"function","name":"web.run"}),
        json!({"type":"namespace","name":"web","tools":[{"type":"function","name":"run"}]}),
    ] {
        for v in [
            json!({"input":[call],"tools":[tool]}),
            json!({"input":[call,{"type":"additional_tools","tools":[tool]}]}),
        ] {
            assert_eq!(account().declare_search(bytes(&v), false), bytes(&v));
        }
    }
    for v in [
        json!({"input":[call],"tools":{}}),
        json!({"input":[],"hint":call}),
        json!({"input":"web_search_call"}),
        json!({"input":[{"type":"message"}]}),
    ] {
        assert_eq!(account().declare_search(bytes(&v), false), bytes(&v));
    }
    for choice in [json!("required"), json!({"type":"function"})] {
        let v = json!({"input":[call],"tools":[],"tool_choice":choice});
        let out = parse(account().declare_search(bytes(&v), false));
        assert_eq!(out["tool_choice"], choice);
        assert_eq!(out["tools"][0]["external_web_access"], false);
    }
}
