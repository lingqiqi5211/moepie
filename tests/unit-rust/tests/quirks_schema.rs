use moepie_protocol::{Protocol::*, quirks::Rules};
use serde_json::{Value, json};
fn rewrite(host: &str, model: &str, body: &str) -> String {
    String::from_utf8(Rules::new(host, "", model).body(
        Chat,
        body.as_bytes().to_vec(),
        Default::default(),
    ))
    .unwrap()
}
#[test]
fn schema_positions_on_all_three_key_wires() {
    let schema = json!({"type":"object","properties":{
        "pattern":{"pattern":r"\0","enum":["x"],"required":null},
        "oneOf":{"oneOf":[{"type":"string"}]},
        "items":{"items":{"enum":["v"]}},
        "default":{"default":{"oneOf":[],"pattern":r"\0","required":null}}
    }});
    for (wire, tool, path) in [
        (
            Chat,
            json!({"type":"function","function":{"name":"run","parameters":schema}}),
            "/tools/0/function/parameters",
        ),
        (
            Responses,
            json!({"type":"function","name":"run","parameters":schema}),
            "/tools/0/parameters",
        ),
        (
            Messages,
            json!({"name":"run","input_schema":schema}),
            "/tools/0/input_schema",
        ),
    ] {
        let q = json!({"tools":[tool]}).to_string();
        let fields = |host, model| {
            let bytes =
                Rules::new(host, "", model).body(wire, q.as_bytes().to_vec(), Default::default());
            let v: Value = serde_json::from_slice(&bytes).unwrap();
            let p = &v.pointer(path).unwrap()["properties"];
            assert_eq!(
                p["default"]["default"],
                schema["properties"]["default"]["default"]
            );
            p.clone()
        };
        assert_eq!(
            fields("api.deepseek.com", "m")["pattern"]["pattern"],
            r"\u0000"
        );
        assert_eq!(
            fields("api.kimi.com", "m")["items"]["items"]["type"],
            "string"
        );
        assert!(fields("api.x.ai", "m")["pattern"].get("required").is_none());
        assert_eq!(
            fields("openrouter.ai", "m")["oneOf"]["anyOf"],
            schema["properties"]["oneOf"]["oneOf"]
        );
        assert_eq!(fields("relay.test", "gemini-3")["items"]["type"], "array");
    }
}

#[test]
fn pattern_repairs_preserve_every_other_byte() {
    let raw = r#"{ "tools":[{"function":{"parameters":{"properties":{"pattern":{"pattern":"[a&&[b--~~]\\0\\01\\\\0","default":{"pattern":"\\0"}}},"enum":[{"pattern":"\\0"}]}}}],"pattern":"\\0"}"#;
    assert_eq!(
        rewrite("api.deepseek.com", "m", raw),
        raw.replacen(r"\\0", r"\\u0000", 1)
    );
    let fixed = raw.replace("[a&&[b--~~]", r"[a&\\&\\[b-\\-~\\~]");
    assert_eq!(rewrite("relay.test", "x/GroK-4", raw), fixed);
    assert_eq!(rewrite("api.x.ai", "m", raw), fixed);
    for host in ["notapi.deepseek.com", "api.x.ai.test", "relay.test"] {
        assert_eq!(rewrite(host, "deepseek", raw), raw);
    }
    assert_eq!(rewrite("api.deepseek.com", "m", &raw[1..]), &raw[1..]);
}
#[test]
fn union_keys_do_not_rename_properties_or_literals() {
    let raw = r#"{"tools":[{"input_schema":{"properties":{"oneOf":{"items":{"oneOf" : [{"oneOf" : []}]},"default":{"oneOf":1}}},"examples":[{"oneOf":1}]}}]}"#;
    for host in ["api.cline.bot", "api.kilo.ai", "openrouter.ai"] {
        assert_eq!(
            rewrite(host, "m", raw),
            raw.replace("\"oneOf\" :", "\"anyOf\" :")
        );
    }
    assert_eq!(rewrite("notopenrouter.ai", "m", raw), raw);
}
#[test]
fn kimi_infers_literals_and_only_reachable_definitions() {
    let raw = r##"{"tools":[{"parameters":{"properties":{"a":{"$ref":"#/$defs/link"},"b":{"$ref":"#/$defs/loop"},"c":{"$ref":"#/default"},"lit":{ "enum":[1,2.0,null]},"mixed":{"enum":[1,true]},"obj":{"properties":{},"const":"x"},"on":{"const":true}},"$defs":{"link":{"$ref":"#/$defs/%61~1b"},"a/b":{"oneOf":[{"type":"integer"},{"type":"string"}]},"loop":{"$ref":"#/$defs/loop"},"spare":{"minimum":1}},"default":{"minimum":1}}}]}"##;
    let expected = raw
        .replace("\"a/b\":{", r#""a/b":{"type":["string","integer"],"#)
        .replace("{ \"enum\"", r#"{"type":["number","null"], "enum""#)
        .replace("\"obj\":{", r#""obj":{"type":"object","#)
        .replace("\"on\":{", r#""on":{"type":"boolean","#);
    for host in ["api.moonshot.cn", "api.kimi.com"] {
        assert_eq!(rewrite(host, "m", raw), expected);
    }
    assert_eq!(rewrite("relay.test", "kimi", raw), raw);
}
#[test]
fn xai_folds_root_and_only_drops_schema_nulls() {
    let mut v = json!({"tools":[{"type":"namespace","tools":[{"parameters":{"oneOf":[{"properties":{"a":{"type":"string","required":null}},"required":["a"]},{"properties":{"b":{}},"required":["b"]}],"default":{"required":null}}}]}]});
    let body = Rules::new("api.x.ai", "", "m").body(
        Responses,
        v.to_string().into_bytes(),
        Default::default(),
    );
    v = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        v["tools"][0]["tools"][0]["parameters"],
        json!({"type":"object","properties":{"a":{"type":"string"},"b":{}},"default":{"required":null}})
    );
}
#[test]
fn gemini_shapes_only_declarations_and_preserves_negative_constraints() {
    let schema = json!({"properties":{"x-a":{"x-extra":1,"default":3},"rows":{"items":true},"gone":false,"u":{"anyOf":[false,{"type":"string"}]},"negative":{"type":"string","not":{"enum":["a"]}},"obj":{"default":{"x-keep":true}},"mix":{"enum":[false,"x"]}},"additionalProperties":false});
    let body =
        json!({"tools":[{"functionDeclarations":[{"parametersJsonSchema":schema}]}]}).to_string();
    let fixed = rewrite("relay.test", "google/Gemini-3", &body);
    let v: Value = serde_json::from_str(&fixed).unwrap();
    let s = &v["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"];
    assert_eq!(s["type"], "object");
    assert_eq!(s["additionalProperties"], false);
    assert_eq!(
        s["properties"],
        json!({"x-a":{"type":"integer","default":3},"rows":{"type":"array","items":{"type":"string"}},"u":{"type":"string","anyOf":[{"type":"string"}]},"negative":{"type":"string","not":{"enum":["a"]}},"obj":{"type":"object","default":{"x-keep":true}},"mix":{"enum":[false,"x"]}})
    );
    assert_eq!(rewrite("relay.test", "gemini/m", &body), body);
}

// Both rules edit the byte after a compact schema's brace: one renames the
// first key, the other inserts a type in front of it.
#[test]
fn compact_unions_on_routers_take_a_type_and_the_new_keyword() {
    let schema = r#"{"properties":{"x":{"oneOf":[{"type":"string"}]},"y":{ "oneOf" : [{"items":{"oneOf":[{"const":1}]}}]},"z":{"title":"t","oneOf":[{"type":"null"},{"type":"integer"}]}}}"#;
    let want = r#"{"type":"object","properties":{"x":{"type":"string","anyOf":[{"type":"string"}]},"y":{"type":"array", "anyOf" : [{"type":"array","items":{"type":"integer","anyOf":[{"type":"integer","const":1}]}}]},"z":{"type":"integer","title":"t","anyOf":[{"type":"null"},{"type":"integer"}]}}}"#;
    for host in ["openrouter.ai", "api.cline.bot", "api.kilo.ai"] {
        for (wire, tool) in [
            (
                Chat,
                r#"{"type":"function","function":{"name":"f","parameters":@}}"#,
            ),
            (
                Responses,
                r#"{"type":"function","name":"f","parameters":@}"#,
            ),
            (Messages, r#"{"name":"f","input_schema":@}"#),
        ] {
            let body = |schema| {
                format!(
                    r#"{{"model":"google/gemini-2.5-pro","tools":[{}]}}"#,
                    tool.replace('@', schema)
                )
            };
            let sent = Rules::new(host, "", "google/gemini-2.5-pro").body(
                wire,
                body(schema).into_bytes(),
                Default::default(),
            );
            assert_eq!(
                String::from_utf8(sent).unwrap(),
                body(want),
                "{host} {wire:?}"
            );
        }
    }
}

#[test]
fn gemini_types_cua_driver_unions_and_items_before_enum() {
    let schema = include_str!("../fixtures/cua-driver-drag.json").trim();
    let want = schema
        .replace(r#""scope":{"const""#, r#""scope":{"type":"string","const""#)
        .replace(
            r#""target":{"anyOf":[{"description""#,
            r#""target":{"type":"object","anyOf":[{"type":"object","description""#,
        );
    let rows = r#"{"type":"object","properties":{"display":{"description":"columns","items":{"type":"string"},"enum":["name","size"]},"filter":{"properties":{"q":{"type":"string"}},"const":"x"},"m":{"enum":["a","b"]}}}"#;
    let typed = rows
        .replace(r#""display":{"#, r#""display":{"type":"array","#)
        .replace(r#""filter":{"#, r#""filter":{"type":"object","#)
        .replace(r#""m":{"#, r#""m":{"type":"string","#);
    for (schema, want) in [(schema, want), (rows, typed)] {
        for tool in [
            r#"{"tools":[{"type":"function","function":{"name":"f","parameters":@}}]}"#,
            r#"{"tools":[{"type":"function","name":"f","parameters":@}]}"#,
            r#"{"tools":[{"name":"f","input_schema":@}]}"#,
        ] {
            let body = tool.replace('@', schema);
            assert_eq!(
                rewrite("relay.test", "google/gemini-3.8-flash", &body),
                tool.replace('@', &want)
            );
            assert_eq!(rewrite("relay.test", "openai/gpt-5.5", &body), body);
        }
    }
}

// A type inside a negation or a condition would turn the rule round. What
// Vertex cannot hold is still removed there.
#[test]
fn gemini_shapes_negations_and_conditions_without_typing_them() {
    let body =
        |v: &str| format!(r#"{{"tools":[{{"parameters":{{"type":"object","properties":{v}}}}}]}}"#);
    for (from, to) in [
        (
            r#"{"a":{"type":"string","not":{"x-extra":1,"enum":["a"]}}}"#,
            r#"{"a":{"type":"string","not":{"enum":["a"]}}}"#,
        ),
        (
            r#"{"a":{"type":"string","if":true,"then":true}}"#,
            r#"{"a":{"type":"string","if":{},"then":{"type":"string"}}}"#,
        ),
        (
            r#"{"a":{"type":"string","if":false,"not":false}}"#,
            r#"{"a":{"type":"string"}}"#,
        ),
        (
            r#"{"a":{"type":"string","not":{"properties":{"b":true,"c":false}}}}"#,
            r#"{"a":{"type":"string","not":{"properties":{"b":{}}}}}"#,
        ),
    ] {
        let sent: Value =
            serde_json::from_str(&rewrite("relay.test", "google/gemini-3", &body(from))).unwrap();
        assert_eq!(sent, serde_json::from_str::<Value>(&body(to)).unwrap());
    }
}

#[test]
fn deepseek_patterns_keep_special_names_punctuation_and_large_numbers() {
    let raw = r#" { "id":9007199254740993, "b_key":"val", "a_key":1.0,
  "tools": [ {"name":"Artifact","description":"Writes <tags> & &amp; entities","input_schema":{"type":"object","properties":{
    "a\\b":{"type":"string","pattern":"^[^\\0]*$"},
    ":x":{"pattern":"\\0"},
    "@special":{"pattern":"\\0"},
    "a|b":{"pattern":"\\0"},
    "plain":{"pattern":"^https?://.*$"}}}} ],
  "messages":[{"role":"user","content":"hello <world> & \\0"}] } "#;
    let (tools, rest) = raw.split_once("\"messages\"").unwrap();
    let fixed = format!("{}\"messages\"{rest}", tools.replace(r"\\0", r"\\u0000"));
    assert_eq!(fixed.matches("u0000").count(), 4);
    for (host, preset, want) in [
        ("api.deepseek.com", "", fixed.as_str()),
        ("relay.test", "deepseek", &fixed),
        ("localhost", "deepseek", &fixed),
        ("relay.test", "", raw),
        ("relay.test", "mistral", raw),
    ] {
        for wire in [Chat, Responses, Messages] {
            let sent = Rules::new(host, preset, "m").body(
                wire,
                raw.as_bytes().to_vec(),
                Default::default(),
            );
            let sent = String::from_utf8(sent).unwrap();
            assert_eq!(sent, want, "{host} {preset} {wire:?}");
        }
    }
    for body in [r#"{"tools":"#, "null", r#"{"tools":[null]}"#] {
        assert_eq!(rewrite("api.deepseek.com", "m", body), body);
    }
}
