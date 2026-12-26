use moepie_protocol::quirks::{
    Rules,
    codex::{
        Access, Account, AgentError, Reader, Refusal, Target, VendorOptions, has_sealed_agent,
        without_unreadable,
    },
};
use serde_json::{Value, json};
fn target(host: &str, account: Account) -> Target<'_> {
    Target {
        rules: Rules::new(host, "", ""),
        account,
    }
}
fn relay() -> Target<'static> {
    target("relay.invalid", Account::None)
}
fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}
fn parse(b: Vec<u8>) -> Value {
    serde_json::from_slice(&b).unwrap()
}
fn agent(header: &str) -> Value {
    json!({"type":"agent_message","id":"ag_1","content":[{"type":"input_text","text":header},{"type":"encrypted_content","encrypted_content":"gAAAAABc-1_=="},{"type":"encrypted_content","encrypted_content":"plain"}]})
}
fn body(v: &Value) -> Vec<u8> {
    bytes(&json!({"input":[v]}))
}

#[test]
fn native_agent_detection() {
    let task = agent("Message Type: NEW_TASK\nx");
    assert!(has_sealed_agent(&body(&task)));
    for value in ["gAAAAA", "gAAAAAfoo===", "gAAAAA+", "foreign", "gAAAAA="] {
        let mut v = task.clone();
        v["content"][1]["encrypted_content"] = json!(value);
        assert!(!has_sealed_agent(&body(&v)));
    }
    for key in ["TYPE", "Type", "type"] {
        let b = format!(
            r#"{{"input":[{{"{key}":"agent\u005fmessage","Content":[{{"type":"encrypted_content","encrypted_content":"gAAAAAb"}}]}}]}}"#
        );
        assert!(has_sealed_agent(b.as_bytes()));
        assert_eq!(
            relay().for_vendor(b.into_bytes(), VendorOptions::default()),
            Err(AgentError::SealedTask)
        );
    }
    for b in [
        body(&json!({"type":"message","content":task["content"]})),
        body(&json!({"type":"function_call","arguments":task})),
        body(
            &json!({"type":"agent_message","content":[{"type":"text","encrypted_content":"gAAAAAb"}]}),
        ),
        br#"{"input":"agent_message"}"#.to_vec(),
        br#"{"agent_message":1}"#.to_vec(),
        b"agent_message".to_vec(),
    ] {
        assert!(!has_sealed_agent(&b));
    }
}

#[test]
fn tasks_require_their_reader() {
    let b = body(&agent("Message Type: NEW_TASK\nx"));
    let same = VendorOptions {
        reader: Reader::SameResponsesRelay,
        ..Default::default()
    };
    assert_eq!(
        target("relay.invalid", Account::Codex).for_vendor(b.clone(), Default::default()),
        Ok(b.clone())
    );
    assert_eq!(relay().for_vendor(b.clone(), same), Ok(b.clone()));
    assert_eq!(
        target("api.openai.com", Account::Other).for_vendor(b.clone(), same),
        Err(AgentError::SealedTask)
    );
    assert_eq!(
        relay().for_vendor(
            b.clone(),
            VendorOptions {
                reader: Reader::AnotherCandidate,
                ..Default::default()
            }
        ),
        Err(AgentError::NeedsOtherReader)
    );
    for header in [
        "",
        "Message Type: MESSAGE",
        "Message Type: NEW_TASK\n",
        "Message Type: FOLLOWUP_TASK\n",
    ] {
        let mixed = bytes(&json!({"input":[agent("Message Type: MESSAGE\nok"),agent(header)]}));
        assert_eq!(
            relay().for_vendor(mixed, Default::default()),
            Err(AgentError::SealedTask)
        );
    }
    assert_eq!(
        without_unreadable(&b, Refusal::NotFound("ag_1")),
        Err(AgentError::SealedTask)
    );
}

#[test]
fn ordinary_message_explains_omission() {
    for who in ["", "peer"] {
        let mut v = agent("Message Type: MESSAGE\nhello");
        v["author"] = json!(who);
        let b = body(&v);
        assert_eq!(
            relay().for_vendor(
                b.clone(),
                VendorOptions {
                    reader: Reader::AnotherCandidate,
                    ..Default::default()
                }
            ),
            Err(AgentError::NeedsOtherReader)
        );
        let out = relay().for_vendor(b, Default::default()).unwrap();
        assert!(!has_sealed_agent(&out));
        let result = parse(out);
        let parts = &result["input"][0]["content"];
        assert_eq!(parts[0], v["content"][0]);
        assert_eq!(parts[2], v["content"][2]);
        assert_eq!(parts[1]["type"], "input_text");
        let note = parts[1]["text"].as_str().unwrap();
        assert!(
            note.contains(if who.is_empty() {
                "another agent"
            } else {
                "peer"
            }) && note.contains("cannot open")
        );
        assert!(!note.contains("magpie") && !note.contains("moepie"));
    }
}

#[test]
fn private_fields_and_effort() {
    let mut b = json!({"include":["output.encrypted_content","keep","output.encrypted_content"],"stream_options":{"reasoning_summary_delivery":true,"x":3},"reasoning":{"effort":"a","other":2},"input":[
        {"type":"configuration_update","reasoning":{"effort":"low"}},
        {"type":"message","role":"developer","encrypted_content":"secret","internal_chat_message_metadata_passthrough":{}},
        {"role":"developer"},
        {"type":"function_call","role":"developer","encrypted_function_args":["secret"],"arguments":{"encrypted_content":4}},
        {"type":"configuration_update","reasoning":{"effort":"high"}},
        {"type":"configuration_update","reasoning":{"effort":""}}
    ]});
    for kind in [
        "reasoning",
        "compaction",
        "compaction_summary",
        "context_compaction",
    ] {
        b["input"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":kind,"encrypted_content":"keep","encrypted_function_args":[]}));
    }
    for t in [
        target("api.openai.com", Account::None),
        target("relay.invalid", Account::Codex),
    ] {
        assert_eq!(
            t.for_vendor(
                bytes(&b),
                VendorOptions {
                    compaction: true,
                    ..Default::default()
                }
            )
            .unwrap(),
            bytes(&b)
        );
    }
    for compact in [false, true] {
        let out = parse(
            relay()
                .for_vendor(
                    bytes(&b),
                    VendorOptions {
                        compaction: compact,
                        ..Default::default()
                    },
                )
                .unwrap(),
        );
        let role = if compact { "system" } else { "developer" };
        assert_eq!(
            out,
            json!({"include":["keep"],"stream_options":{"x":3},"reasoning":{"effort":"high","other":2},"input":[{"type":"message","role":role},{"role":role},{"type":"function_call","role":"developer","arguments":{"encrypted_content":4}},{"type":"reasoning","encrypted_content":"keep"},{"type":"compaction","encrypted_content":"keep"},{"type":"compaction_summary","encrypted_content":"keep"},{"type":"context_compaction","encrypted_content":"keep"}]})
        );
    }
    let empty = json!({"stream_options":{"reasoning_summary_delivery":false},"include":["output.encrypted_content"],"input":[b["input"][0]]});
    assert_eq!(
        parse(
            relay()
                .for_vendor(bytes(&empty), Default::default())
                .unwrap()
        ),
        json!({"input":[]})
    );
    let clean=br#"{ "stream_options": {"x":1}, "include":["a"], "input": [{"type":"message","content":"same"}] }"#;
    assert_eq!(
        relay()
            .for_vendor(clean.to_vec(), Default::default())
            .unwrap(),
        clean
    );
}

#[test]
fn access_scope_and_bytes() {
    for (b, expected) in [
        (
            r#"{"access_programs":1,"x":2,"access_programs":3,"y":4}"#,
            r#"{"x":2,"y":4}"#,
        ),
        (
            r#"{"x":2,"access_programs":1,"access_programs":3}"#,
            r#"{"x":2}"#,
        ),
        (r#"{"access_programs":null}"#, "{}"),
        (
            r#"{"x":{"access_programs":1}, "access_programs":2, "y":3}"#,
            r#"{"x":{"access_programs":1}, "y":3}"#,
        ),
        ("\n {\"x\":2, \"access_programs\":{}}\n", "\n {\"x\":2}\n"),
        (r#"{"access\u005fprograms":1}"#, "{}"),
        (r#"{"access_programs":1} x"#, r#"{"access_programs":1} x"#),
    ] {
        for t in [relay(), target("notopenai.com", Account::Other)] {
            assert_eq!(
                t.for_vendor(b.as_bytes().to_vec(), Default::default())
                    .unwrap(),
                expected.as_bytes()
            );
        }
    }
    let b = br#"{ "access_programs": {} }"#.to_vec();
    for (t, access) in [
        (relay(), Access::Remote),
        (relay(), Access::CodexAsSent),
        (target("api.openai.com", Account::None), Access::Ordinary),
        (target("relay.invalid", Account::Codex), Access::Ordinary),
    ] {
        assert_eq!(
            t.for_vendor(
                b.clone(),
                VendorOptions {
                    access,
                    ..Default::default()
                }
            )
            .unwrap(),
            b
        );
    }
    assert_eq!(
        parse(
            target("relay.invalid", Account::Copilot)
                .for_vendor(
                    b,
                    VendorOptions {
                        access: Access::CodexAsSent,
                        ..Default::default()
                    }
                )
                .unwrap()
        ),
        json!({})
    );
}

#[test]
fn responses_and_vendor_share_destination_rules() {
    use moepie_protocol::Protocol::Responses;
    let b = br#"{ "access_programs": null, "store":false, "input":[{"type":"reasoning","encrypted_content":42},{"type":"reasoning"},{"type":"reasoning","encrypted_content":"s","content":[1]}] }"#;
    for (t, access, keep, count) in [
        (
            target("chatgpt.com", Account::Codex),
            Access::Ordinary,
            true,
            2,
        ),
        (relay(), Access::Remote, true, 3),
        (relay(), Access::CodexAsSent, true, 3),
        (
            target("api.openai.com", Account::None),
            Access::Ordinary,
            true,
            1,
        ),
        (
            target("a.openai.azure.com", Account::None),
            Access::Ordinary,
            false,
            1,
        ),
        (relay(), Access::Ordinary, false, 3),
        (
            target("relay.invalid", Account::Copilot),
            Access::CodexAsSent,
            false,
            3,
        ),
    ] {
        let vendor = |body| {
            t.for_vendor(
                body,
                VendorOptions {
                    access,
                    ..Default::default()
                },
            )
            .unwrap()
        };
        let generic = |body| {
            t.rules.body(
                Responses,
                body,
                moepie_protocol::quirks::Options {
                    account: t.account,
                    access,
                    ..Default::default()
                },
            )
        };
        let once = vendor(b.to_vec());
        let expected = parse(once.clone());
        assert_eq!(
            expected.get("access_programs"),
            keep.then_some(&Value::Null)
        );
        assert_eq!(expected["input"].as_array().unwrap().len(), count);
        assert_eq!(expected["input"][0]["encrypted_content"], 42);
        assert_eq!(generic(once.clone()), once);
        assert_eq!(parse(generic(b.to_vec())), expected);
        assert_eq!(vendor(once.clone()), once);
        assert_eq!(parse(vendor(generic(b.to_vec()))), expected);
    }
}

#[test]
fn default_responses_preserve_nonstring_reasoning_seals() {
    use moepie_protocol::Protocol::Responses;
    let b = br#"{"input":[{"type":"reasoning","encrypted_content":42}]}"#;
    for host in ["api.openai.com", "a.openai.azure.com"] {
        assert_eq!(
            Rules::new(host, "", "").body(Responses, b.to_vec(), Default::default()),
            b
        );
    }
    for host in ["relay.invalid", "chatgpt.com", "a.openai.azure.com"] {
        let raw = br#"{"access_programs":null,"input":[]}"#;
        assert_eq!(
            parse(Rules::new(host, "", "").body(Responses, raw.to_vec(), Default::default())),
            json!({"input":[]})
        );
    }
}

#[test]
fn refusal_replaces_only_the_named_ordinary_seal() {
    let ordinary = agent("Message Type: MESSAGE\nhello");
    let mut task = agent("Message Type: NEW_TASK\nwork");
    task["id"] = json!("task");
    let b = bytes(&json!({"input":[ordinary,task]}));
    for refusal in [
        Refusal::NotFound("ag_1"),
        Refusal::ForeignReasoning(Some("ag_1")),
    ] {
        let out = parse(without_unreadable(&b, refusal).unwrap().unwrap());
        let item = &out["input"][0];
        assert_eq!(out["input"][1], task);
        assert!(item.get("id").is_none());
        assert_eq!(item["content"][0], ordinary["content"][0]);
        assert!(
            item["content"][1]["text"]
                .as_str()
                .unwrap()
                .contains("cannot open")
        );
        assert!(!item.to_string().contains("gAAAAA"));
    }
    assert_eq!(
        without_unreadable(&b, Refusal::ForeignReasoning(Some("task"))),
        Err(AgentError::SealedTask)
    );
}

#[test]
fn substitution_respects_private_destination() {
    let mut item = agent("Message Type: MESSAGE\nhello");
    let keys = [
        "internal_chat_message_metadata_passthrough",
        "encrypted_function_args",
        "encrypted_content",
    ];
    for key in keys {
        item[key] = json!({"turn":1});
    }
    for (t, private) in [
        (target("api.openai.com", Account::None), true),
        (relay(), false),
    ] {
        let out = parse(t.for_vendor(body(&item), Default::default()).unwrap());
        for key in keys {
            assert_eq!(out["input"][0].get(key), private.then_some(&item[key]));
        }
        assert_eq!(out["input"][0]["content"][1]["type"], "input_text");
    }
}

#[test]
fn foreign_retry_folds_types_and_ids_in_input_order() {
    let b = br#"{"input":[{"Type":"reasoning"},{"type":"message","Type":"reasoning"},{"type":"reasoning","Type":"message","id":"old","ID":"last"}]}"#;
    let items = parse(b.to_vec())["input"].clone();
    for id in [None, Some("missing")] {
        assert_eq!(
            parse(
                without_unreadable(b, Refusal::ForeignReasoning(id))
                    .unwrap()
                    .unwrap()
            ),
            json!({"input":[items[2]]})
        );
    }
    assert_eq!(without_unreadable(b, Refusal::NotFound("old")), Ok(None));
    assert_eq!(
        parse(
            without_unreadable(b, Refusal::NotFound("last"))
                .unwrap()
                .unwrap()
        ),
        json!({"input":[items[0],items[1]]})
    );
}

#[test]
fn reasoning_uses_last_spelling_in_wire_order() {
    let b = br#"{"input":[
        {"type":"reasoning","encrypted_content":"","Encrypted_Content":"s"},
        {"type":"reasoning","Encrypted_Content":"s","encrypted_content":""},
        {"type":"reasoning","encrypted_content":"s","content":[],"Content":[1]},
        {"type":"reasoning","encrypted_content":"s","Content":[1],"content":[]},
        {"type":"message","Type":"reasoning"},
        {"type":"reasoning","Type":"message"},
        {"TYPE":"message","Type":"reasoning"}
    ]}"#;
    let items = parse(b.to_vec())["input"].clone();
    let expected = json!({"input":[items[0],items[3],items[5]]});
    for host in ["api.openai.com", "a.openai.azure.com"] {
        let t = target(host, Account::None);
        let v = t.for_vendor(b.to_vec(), Default::default()).unwrap();
        assert_eq!(parse(v.clone()), expected);
        assert_eq!(
            t.rules.body(
                moepie_protocol::Protocol::Responses,
                v.clone(),
                Default::default()
            ),
            v
        );
        assert_eq!(
            parse(t.rules.body(
                moepie_protocol::Protocol::Responses,
                b.to_vec(),
                Default::default()
            )),
            expected
        );
    }
}

#[test]
fn rewritten_items_keep_alias_order_and_sealed_tasks() {
    let t = target("a.openai.azure.com", Account::None);
    let b = br#"{"input":[{"type":"reasoning","encrypted_content":"","Encrypted_Content":"s","encrypted_function_args":[]},{"type":"agent_message","Type":"reasoning","content":[{"type":"encrypted_content","encrypted_content":"gAAAAAb"}]}]}"#;
    let options = VendorOptions {
        reader: Reader::SameResponsesRelay,
        ..Default::default()
    };
    let once = t.for_vendor(b.to_vec(), options).unwrap();
    assert_eq!(parse(once.clone())["input"].as_array().unwrap().len(), 2);
    assert!(
        std::str::from_utf8(&once)
            .unwrap()
            .contains(r#""encrypted_content":"","Encrypted_Content":"s""#)
    );
    assert_eq!(t.for_vendor(once.clone(), options).unwrap(), once);
    let retry = parse(
        without_unreadable(b, Refusal::ForeignReasoning(None))
            .unwrap()
            .unwrap(),
    );
    assert_eq!(retry["input"], json!([parse(b.to_vec())["input"][1]]));
    assert_eq!(
        t.for_vendor(b.to_vec(), Default::default()),
        Err(AgentError::SealedTask)
    );
}

#[test]
fn reasoning_scope() {
    let items = json!([{"type":"reasoning"},{"type":"reasoning","encrypted_content":"s","content":[1]},{"type":"reasoning","encrypted_content":"s","content":[]},{"type":"reasoning","encrypted_content":42,"content":"x"},{"type":"reasoning","encrypted_content":""},{"type":"message","content":[1]}]);
    let b = bytes(&json!({"input":items}));
    let strict = json!([items[2], items[3], items[5]]);
    let both = VendorOptions {
        bare_refused: true,
        text_refused: true,
        ..Default::default()
    };
    for (t, o) in [
        (relay(), both),
        (target("api.openai.com", Account::None), Default::default()),
        (
            target("test.openai.azure.com", Account::None),
            Default::default(),
        ),
    ] {
        assert_eq!(parse(t.for_vendor(b.clone(), o).unwrap())["input"], strict);
    }
    let codex = target("relay.invalid", Account::Codex);
    assert_eq!(
        parse(codex.for_vendor(b.clone(), Default::default()).unwrap())["input"],
        json!([items[0], items[2], items[3], items[4], items[5]])
    );
    assert_eq!(
        relay().for_vendor(b.clone(), Default::default()).unwrap(),
        b
    );
    let deep = Target {
        rules: Rules::new("relay.invalid", "", "deepseek-v4"),
        ..relay()
    };
    assert_eq!(deep.for_vendor(b.clone(), both).unwrap(), b);
    let stored = bytes(&json!({"store":true,"input":items}));
    assert_eq!(
        relay()
            .for_vendor(
                stored.clone(),
                VendorOptions {
                    bare_refused: true,
                    ..Default::default()
                }
            )
            .unwrap(),
        stored
    );
}

#[test]
fn conflicting_case_cannot_hide_a_task() {
    for raw in [
        r#"{"Type":"message","type":"agent_message","content":[{"type":"encrypted_content","encrypted_content":"gAAAAAb"}]}"#,
        r#"{"type":"agent_message","Type":"message","content":[{"type":"encrypted_content","encrypted_content":"gAAAAAb"}]}"#,
        r#"{"type":"agent_message","Content":[],"content":[{"Type":"message","type":"encrypted_content","Encrypted_Content":"plain","encrypted_content":"gAAAAAb"}]}"#,
        r#"{"type":"agent_message","content":[{"type":"input_text","text":"Message Type: MESSAGE\n"}],"Content":[{"type":"encrypted_content","encrypted_content":"gAAAAAb"}]}"#,
    ] {
        let b = format!(r#"{{"input":[{raw}]}}"#).into_bytes();
        assert!(has_sealed_agent(&b), "{raw}");
        assert_eq!(
            relay().for_vendor(b, Default::default()),
            Err(AgentError::SealedTask)
        );
    }
}

#[test]
fn folded_reasoning_and_missing_ids() {
    let items = json!([{"Type":"reasoning"},{"type":"reasoning","Encrypted_Content":"s"},{"type":"reasoning","encrypted_content":"s","Content":[1]},{"type":"reasoning","encrypted_content":"s","Content":[]},{"type":"reasoning","ENCRYPTED_CONTENT":42},{"type":"message","ID":"msg_1"}]);
    let b = bytes(&json!({"input":items}));
    let strict = target("api.openai.com", Account::None);
    assert_eq!(
        parse(strict.for_vendor(b.clone(), Default::default()).unwrap())["input"],
        json!([items[1], items[3], items[4], items[5]])
    );
    let retry = without_unreadable(&b, Refusal::NotFound("msg_1"))
        .unwrap()
        .unwrap();
    assert_eq!(
        parse(retry)["input"].as_array().unwrap(),
        &items.as_array().unwrap()[..5]
    );
}

#[test]
fn strict_relay_checks_the_remaining_seal() {
    let input = json!([{"Type":"reasoning","encrypted_content":"s"},{"type":"reasoning","encrypted_content":"s"},{"TYPE":"reasoning","encrypted_content":42}]);
    let b = bytes(&json!({"input":input}));
    let options = VendorOptions {
        bare_refused: true,
        ..Default::default()
    };
    assert_eq!(
        parse(relay().for_vendor(b.clone(), options).unwrap()),
        json!({"input":[input[1]]})
    );
    assert_eq!(
        target("api.openai.com", Account::None)
            .for_vendor(b.clone(), options)
            .unwrap(),
        b
    );
}

#[test]
fn narrow_refusals() {
    let a = json!({"type":"reasoning","id":"rs_a"});
    let b = json!({"type":"reasoning","id":"rs_b"});
    let m = json!({"type":"message","internal_chat_message_metadata_passthrough":{"x":1,"y":2}});
    let input = bytes(&json!({"input":[a,b,m]}));
    let change = |reason| parse(without_unreadable(&input, reason).unwrap().unwrap());
    assert_eq!(
        change(Refusal::ForeignReasoning(Some("rs_a"))),
        json!({"input":[b,m]})
    );
    assert_eq!(change(Refusal::NotFound("rs_b")), json!({"input":[a,m]}));
    for id in [None, Some("missing")] {
        assert_eq!(change(Refusal::ForeignReasoning(id)), json!({"input":[m]}));
    }
    assert_eq!(
        change(Refusal::Passthrough("x"))["input"][2],
        json!({"type":"message","internal_chat_message_metadata_passthrough":{"y":2}})
    );
    assert_eq!(
        change(Refusal::Passthrough(""))["input"][2],
        json!({"type":"message"})
    );
    for r in [
        Refusal::NotFound("missing"),
        Refusal::NotFound(""),
        Refusal::Passthrough("z"),
    ] {
        assert_eq!(without_unreadable(&input, r), Ok(None));
    }
    assert_eq!(without_unreadable(b"{", Refusal::NotFound("abc")), Ok(None));
}
