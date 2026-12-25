use super::*;

#[test]
fn schema_positions() {
    let v = json!({"type":"object","properties":{"":{},"x-a":true,"deny":false,"list":{"type":"array","items":false,"maxItems":12},"items":{"type":"string","items":true,"minItems":2,"maxItems":3,"properties":{},"minProperties":1,"propertyOrdering":[],"required":["ghost"],"enum":[""," a "," "]},"s":{"const":"pick","enum":["other"]},"n":{"exclusiveMinimum":1,"maximum":9,"exclusiveMaximum":4,"enum":["v",1]},"a":{"items":[{"type":"string"},{"type":"number"}]},"b":{"type":"array","prefixItems":[{}, {"type":"number"},{"type":"number"}]},"c":{"type":["null","string","array"],"items":true}},"required":["x-a","deny","",1,"missing"],"additionalProperties":false});
    assert_eq!(
        parameters(&v),
        json!({"type":"object","properties":{"x-a":{},"list":{"type":"array","items":{},"maxItems":0},"items":{"type":"string","enum":[" a "]},"s":{"enum":["pick"]},"n":{"minimum":1,"maximum":9},"a":{"type":"array","items":{}},"b":{"type":"array","items":{"type":"number"}},"c":{"type":"array","items":{},"nullable":true}},"required":["x-a"]})
    );
    assert_eq!(
        parameters(&json!({"type":"array","items":[true,{"type":"integer"},{"type":"integer"}]})),
        json!({"type":"array","items":{"type":"integer"}})
    );
    assert_eq!(
        parameters(&json!({"type":"array","minItems":2})),
        json!({"type":"array","items":{},"minItems":2})
    );
    assert_eq!(
        parameters(&json!({"type":"string","enum":["  "],"const":""})),
        json!({"type":"string"})
    );
    assert_eq!(
        parameters(&json!({"type":"array","items":[{"type":"string","title":"remove"}]})),
        json!({"type":"array","items":{"type":"string"}})
    );
    assert_eq!(parameters(&json!(false)), false);
}

#[test]
fn schema_unions() {
    let v = json!({"type":"object","properties":{"own":{"type":"number"}},"required":["own"],"oneOf":[{"type":"null"},{"properties":{"a":true,"own":false,"x":{"type":"integer"}},"required":["a","x"]},{"properties":{"b":true,"x":false},"required":["x","b"]}]});
    assert_eq!(
        parameters(&v),
        json!({"type":"object","properties":{"own":{"type":"number"},"x":{"type":"integer"},"a":{},"b":{}},"required":["own","x"],"nullable":true})
    );
    assert_eq!(
        parameters(
            &json!({"description":"note","anyOf":[{"type":"null"},{"type":"number"},{"type":"string"}]})
        ),
        json!({"type":"number","description":"note","nullable":true})
    );
    assert_eq!(
        parameters(&json!({"oneOf":[{"type":"null"}]})),
        json!({"type":"string","nullable":true})
    );
    assert_eq!(
        parameters(
            &json!({"allOf":[{"properties":{"a":true}},{"required":["a","a","b"]},{"properties":{"b":true}}]})
        ),
        json!({"type":"object","properties":{"a":{},"b":{}},"required":["a","b"]})
    );
    assert_eq!(
        parameters(&json!({"type":["null","string"],"anyOf":[{"type":"number"}]})),
        json!({"type":"string","nullable":true})
    );
}

#[test]
fn explicit_shape_controls_union_merges() {
    for (schema, expected) in [
        (
            json!({"allOf":[{"type":"integer","minimum":1,"description":"lo"},{"maximum":9,"description":"hi"}]}),
            json!({"type":"integer","minimum":1,"maximum":9,"description":"lo"}),
        ),
        (
            json!({"type":["string"],"anyOf":[{"type":"integer","minimum":2}]}),
            json!({"type":"string"}),
        ),
        (
            json!({"type":["string","object"],"oneOf":[{"properties":{"x":true}}]}),
            json!({"type":"object","properties":{"x":{}}}),
        ),
        (
            json!({"type":"number","oneOf":[{"type":"string","description":"ignored"}]}),
            json!({"type":"number"}),
        ),
        (
            json!({"type":["null"],"oneOf":[{"type":"number"}]}),
            json!({"type":"number"}),
        ),
    ] {
        assert_eq!(parameters(&schema), expected, "{schema}");
    }
}

#[test]
fn referenced_false_forbids_array_items() {
    let v =
        json!({"$defs":{"None":false},"type":"array","items":{"$ref":"#/$defs/None"},"maxItems":5});
    assert_eq!(
        parameters(&v),
        json!({"type":"array","items":{},"maxItems":0})
    );
}

#[test]
fn schema_references() {
    let v = json!({"definitions":{"item":{"type":"number"}},"$defs":{"duplicate":{"$ref":"#/definitions/item"},"bool":true},"properties":{"a/b~c":{"items":{"$ref":"#/properties/a~1b~0c"}},"ab":{"$ref":"#/properties/a~1b~0c"},"root":{"$ref":"#"},"external":{"$ref":"other/item"},"unknown":{"$ref":"#/bad"},"ok":{"$ref":"#/$defs/bool"},"chain":{"$ref":"#/$defs/duplicate"}}});
    assert_eq!(
        parameters(&v),
        json!({"type":"object","properties":{"a/b~c":{"type":"array","items":{"type":"array"}},"ab":{"type":"array","items":{"type":"array"}},"root":{"type":"object"},"external":{"type":"number"},"unknown":{"type":"object"},"ok":{},"chain":{"type":"number"}}})
    );
    let mut nested = json!({"type":"number"});
    for _ in 0..34 {
        nested = json!({"items":nested});
    }
    assert_eq!(
        parameters(&nested).pointer(&"/items".repeat(33)),
        Some(&json!({"type":"object"}))
    );
}

#[test]
fn prompt_refusal() {
    use moepie_core::outage as o;
    let phrase = "You are OpenCode";
    let quota = "RESOURCE has been exhausted";
    for (agent, system, code, body, prompt) in [
        ("antigravity", phrase, 429, quota, true),
        ("", phrase, 429, quota, false),
        ("antigravity", "other", 429, quota, false),
        (
            "antigravity",
            phrase,
            429,
            "You have exhausted your capacity on this model",
            false,
        ),
        ("antigravity", phrase, 400, quota, false),
    ] {
        let t = o::Target {
            key: "sample",
            vendor: o::Vendor::Antigravity,
            agent,
            ..Default::default()
        };
        let options = o::Options {
            antigravity_turn: hint(system).is_some(),
            ..Default::default()
        };
        let reply = o::Reply {
            status: code,
            body: body.as_bytes(),
            headers: &Default::default(),
            now: "2026-01-01T00:00:00Z".parse().unwrap(),
        };
        let decision = o::classify(t, reply, &options, &o::RestTable::default());
        assert_eq!(
            decision.is_some_and(|d| d.reason == o::Reason::Prompt),
            prompt
        );
    }
    assert!(
        hint("You are OpenCode and YOU ARE CODEX, an agent based on GPT-5")
            .unwrap()
            .contains("GPT-5")
    );
    assert!(hint("Youare OpenCode").is_none());
}

#[test]
fn path_instructions_only_change_in_system_text() {
    let paths = r#"Tokens prefixed with @ are paths the user explicitly referenced. Relative paths resolve from the workspace root; absolute paths identify files or directories on the host. A trailing slash marks a directory: list it when its contents matter. Anything else is a file: use the read tool when its contents are needed, and do not claim to have inspected it before reading. @"..." quotes a path containing spaces."#;
    let v =
        json!({"systemInstruction":paths,"contents":[{"role":"user","parts":[{"text":paths}]}]});
    let b = envelope(parse(v), ag(None), "gemini");
    let request = &b["request"];
    assert!(
        request["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("When the user writes @ followed by a path")
    );
    assert_eq!(request["contents"][0]["parts"][0]["text"], paths);
}

#[test]
fn prompt_scope() {
    let codex = "You are Codex, an agent based on GPT-5";
    for (source, want) in [
        ("X-Anthropic-Billing-Header: You are OpenCode\nkeep", "keep"),
        (
            "Built on Anthropic's Claude Agent SDK",
            "Built on the Claude Agent SDK by Anthropic",
        ),
        ("You\u{200b} are\tHermes Agent", "You're\tHermes Agent"),
        ("You are OpenCode", "You're OpenCode"),
        (
            "An intelligent AI assistant created by Nous Research",
            "An intelligent AI assistant built by Nous Research",
        ),
        (
            "You are a coding agent running in the Codex CLI",
            "You're a coding agent running in the Codex CLI",
        ),
        (
            "A coding assistant running inside pi",
            "A coding assistant running within pi",
        ),
        (
            "codemode scripts and non-llm models such as classifiers and image models",
            "codemode scripts and non-llm models like classifiers and image models",
        ),
        (
            "RFC 2119 keywords: MUST,\nREQUIRED, SHOULD, RECOMMENDED, MAY, OPTIONAL.",
            "RFC 2119 key words: MUST,\nREQUIRED, SHOULD, RECOMMENDED, MAY, OPTIONAL.",
        ),
        (
            "You are Codex, a coding agent based ON GPT-5",
            "You are Codex, a coding agent built on GPT-5",
        ),
    ] {
        assert!(hint(source).is_some(), "{source}");
        let v = json!({"systemInstruction":source,"contents":[{"role":"user","parts":[{"text":codex},{"text":"You are OpenCode"}]},{"role":"model","parts":[{"text":codex}]}]});
        let b = envelope(parse(v.clone()), ag(None), "gemini");
        assert_eq!(b["request"]["systemInstruction"]["parts"][0]["text"], want);
        assert_eq!(
            b["request"]["contents"][0]["parts"],
            json!([{"text":"You are Codex, an agent built on GPT-5"},{"text":"You are OpenCode"}])
        );
        assert_eq!(b["request"]["contents"][1]["parts"][0]["text"], codex);
        for a in [
            Account::Gemini,
            Account::Antigravity {
                tier: None,
                prompt_as_written: true,
            },
        ] {
            let b = envelope(parse(v.clone()), a, "gemini");
            assert_eq!(
                b["request"]["systemInstruction"]["parts"][0]["text"],
                source
            );
            assert_eq!(b["request"]["contents"][0]["parts"][0]["text"], codex);
        }
    }
}
