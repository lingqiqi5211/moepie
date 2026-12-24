use super::{blocks, copy_text, kind, nonempty};
use crate::{array, string};
use serde_json::{Value, json};

// The reference exposes the anonymous struct names in client errors.
const IMAGE: &str = r#"struct { AspectRatio string "json:\"aspect_ratio\""; ImageSize string "json:\"image_size\"" }"#;
const FORMAT: &str = r#"struct { Type string "json:\"type\""; MimeType string "json:\"mime_type\""; Schema json.RawMessage "json:\"schema\""; AspectRatio string "json:\"aspect_ratio\""; ImageSize string "json:\"image_size\"" }"#;
const SAFETY: &str = r#"struct { Type string "json:\"type\""; Category string "json:\"category\""; Threshold string "json:\"threshold\"" }"#;

fn string_fields(v: &Value, fields: &[&str], path: &str) -> Result<(), String> {
    for &key in fields {
        let x = &v[key];
        if !x.is_null() && !x.is_string() {
            return Err(format!(
                "json: cannot unmarshal {} into Go struct field {path}.{key} of type string",
                kind(x)
            ));
        }
    }
    Ok(())
}

fn entries<'a>(v: &'a Value, name: &str, ty: &str, fields: &[&str]) -> Result<&'a [Value], String> {
    if !v.is_null() && !v.is_array() {
        return Err(format!(
            "{name}: json: cannot unmarshal {} into Go value of type []{ty}",
            kind(v)
        ));
    }
    for x in array(v) {
        if !x.is_null() && !x.is_object() {
            return Err(format!(
                "{name}: json: cannot unmarshal {} into Go value of type {ty}",
                kind(x)
            ));
        }
        string_fields(x, fields, "").map_err(|s| format!("{name}: {s}"))?;
    }
    Ok(array(v))
}

// Interactions uses a typed envelope even though its content blocks,
// schemas and tool choices are open JSON. Report the offending wire field.
pub(super) fn validate(v: &Value) -> Result<(), String> {
    let check = |obj: &Value, name: &str, ty: &str, parent: &str| {
        let mut x = &obj[name];
        let mut expected = ty;
        if ty == "[]string" && x.is_array() {
            expected = "string";
            let Some(bad) = array(x).iter().find(|t| !t.is_string() && !t.is_null()) else {
                return Ok(());
            };
            x = bad;
        }
        let ok = match expected {
            "bool" => x.is_boolean(),
            "string" => x.is_string(),
            "int" | "int64" => x.is_i64(),
            "float64" => x.is_number(),
            "gateway.ixGenConfig" | IMAGE => x.is_object(),
            _ => x.is_array(),
        };
        if x.is_null() || ok {
            return Ok(());
        }
        let (owner, path) = if parent.is_empty() {
            ("ixRequest", name.to_owned())
        } else {
            ("ixGenConfig", format!("{parent}.{name}"))
        };
        let what = if x.is_number() && matches!(expected, "int" | "int64") {
            format!("number {x}")
        } else {
            kind(x).to_owned()
        };
        Err(format!(
            "json: cannot unmarshal {what} into Go struct field {owner}.{path} of type {expected}"
        ))
    };
    for (field, ty) in [
        ("model", "string"),
        ("stream", "bool"),
        ("previous_interaction_id", "string"),
        ("continuation_token", "string"),
        ("background", "bool"),
        ("tools", "[]json.RawMessage"),
        ("generation_config", "gateway.ixGenConfig"),
        ("response_mime_type", "string"),
        ("response_modalities", "[]string"),
    ] {
        check(v, field, ty, "")?;
    }
    for (field, ty) in [
        ("max_output_tokens", "int"),
        ("temperature", "float64"),
        ("top_p", "float64"),
        ("top_k", "float64"),
        ("seed", "int64"),
        ("stop_sequences", "[]string"),
        ("presence_penalty", "float64"),
        ("frequency_penalty", "float64"),
        ("thinking_level", "string"),
        ("thinking_summaries", "string"),
        ("image_config", IMAGE),
    ] {
        check(&v["generation_config"], field, ty, "generation_config")?;
    }
    string_fields(
        &v["generation_config"]["image_config"],
        &["aspect_ratio", "image_size"],
        ".generation_config.image_config",
    )
}

pub(super) fn generate(v: &Value) -> Result<Value, String> {
    let mut out = json!({});
    let sys = &v["system_instruction"];
    let text = match sys {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        _ => blocks("system_instruction", sys)?
            .iter()
            .filter_map(|x| nonempty(&x["text"]))
            .collect::<Vec<_>>()
            .join("\n\n"),
    };
    if !text.is_empty() {
        out["systemInstruction"] = json!({"parts":[{"text":text}]});
    }
    let tools = tools(array(&v["tools"]))?;
    if !tools.is_empty() {
        out["tools"] = tools.into();
    }
    let g = &v["generation_config"];
    let mut config = json!({});
    for (src, dst) in [
        ("max_output_tokens", "maxOutputTokens"),
        ("temperature", "temperature"),
        ("top_p", "topP"),
        ("top_k", "topK"),
        ("seed", "seed"),
        ("presence_penalty", "presencePenalty"),
        ("frequency_penalty", "frequencyPenalty"),
    ] {
        if !g[src].is_null() {
            config[dst] = g[src].clone();
        }
    }
    if !array(&g["stop_sequences"]).is_empty() {
        config["stopSequences"] = g["stop_sequences"].clone();
    }
    if let Some(level) = nonempty(&g["thinking_level"]) {
        config["thinkingConfig"]["thinkingLevel"] = level.into();
    }
    if string(&g["thinking_summaries"]).eq_ignore_ascii_case("auto") {
        config["thinkingConfig"]["includeThoughts"] = true.into();
    }
    image_config(&g["image_config"], &mut config);
    response_format(v, &mut config)?;
    if config != json!({}) {
        out["generationConfig"] = config;
    }
    if let Some(choice) = choice(g.get("tool_choice").unwrap_or(&v["tool_choice"]))? {
        out["toolConfig"] = json!({"functionCallingConfig":choice});
    }
    let settings = entries(
        &v["safety_settings"],
        "safety_settings",
        SAFETY,
        &["type", "category", "threshold"],
    )?;
    let mut safety = Vec::new();
    for entry in settings {
        let Some(name) = nonempty(&entry["category"]).or_else(|| nonempty(&entry["type"])) else {
            continue;
        };
        let mut cat = name.to_uppercase();
        if !cat.starts_with("HARM_CATEGORY_") {
            cat.insert_str(0, "HARM_CATEGORY_");
        }
        safety.push(json!({"category":cat,"threshold":string(&entry["threshold"]).to_uppercase()}));
    }
    if !safety.is_empty() {
        out["safetySettings"] = safety.into();
    }
    Ok(out)
}

fn tools(input: &[Value]) -> Result<Vec<Value>, String> {
    let mut tools = Vec::new();
    let mut declarations = Vec::new();
    for (i, t) in input.iter().enumerate() {
        if !t.is_object() && !t.is_null() {
            return Err(format!(
                "tools[{i}]: json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                kind(t)
            ));
        }
        match string(&t["type"]) {
            "function" => {
                let Some(name) = nonempty(&t["name"]) else {
                    return Err(format!("tools[{i}]: a function needs a name"));
                };
                let mut item = json!({"name":name});
                copy_text(t, &mut item, &[("description", "description")]);
                if !t["parameters"].is_null() {
                    item["parametersJsonSchema"] = t["parameters"].clone();
                }
                declarations.push(item);
            }
            "google_search" => tools.push(json!({"googleSearch":{}})),
            "url_context" => tools.push(json!({"urlContext":{}})),
            "code_execution" => tools.push(json!({"codeExecution":{}})),
            typ => return Err(format!("tools[{i}]: magpie doesn't serve the {typ:?} tool")),
        }
    }
    if !declarations.is_empty() {
        tools.insert(0, json!({"functionDeclarations":declarations}));
    }
    Ok(tools)
}

fn image_config(source: &Value, config: &mut Value) {
    let mut opts = json!({});
    copy_text(
        source,
        &mut opts,
        &[("aspect_ratio", "aspectRatio"), ("image_size", "imageSize")],
    );
    if opts != json!({}) {
        config["imageConfig"] = opts;
    }
}

fn response_format(v: &Value, config: &mut Value) -> Result<(), String> {
    let mut modes: Vec<_> = array(&v["response_modalities"])
        .iter()
        .map(|m| string(m).to_uppercase())
        .collect();
    match &v["response_format"] {
        Value::Null => (),
        list @ Value::Array(_) => {
            for entry in entries(
                list,
                "response_format",
                FORMAT,
                &["type", "mime_type", "aspect_ratio", "image_size"],
            )? {
                match string(&entry["type"]) {
                    "text" | "" => {
                        copy_text(entry, config, &[("mime_type", "responseMimeType")]);
                        if !entry["schema"].is_null() {
                            config["responseJsonSchema"] = entry["schema"].clone();
                        }
                    }
                    "image" => {
                        if !modes.iter().any(|m| m == "IMAGE") {
                            modes.push("IMAGE".into());
                        }
                        image_config(entry, config);
                    }
                    typ => return Err(format!("response_format: magpie doesn't serve {typ:?}")),
                }
            }
            if !modes.is_empty()
                && !modes.iter().any(|m| m == "TEXT")
                && !config["responseMimeType"].is_null()
            {
                modes.push("TEXT".into());
            }
        }
        schema => {
            config["responseJsonSchema"] = schema.clone();
            config["responseMimeType"] = "application/json".into();
        }
    }
    copy_text(v, config, &[("response_mime_type", "responseMimeType")]);
    if !modes.is_empty() {
        config["responseModalities"] = json!(modes);
    }
    Ok(())
}

fn choice(v: &Value) -> Result<Option<Value>, String> {
    if v.is_null() {
        return Ok(None);
    }
    if let Some(mode) = v.as_str() {
        let upper = mode.to_uppercase();
        return match upper.as_str() {
            "AUTO" | "NONE" | "ANY" | "VALIDATED" => Ok(Some(json!({"mode":upper}))),
            _ => Err(format!("tool_choice: unknown {mode:?}")),
        };
    }
    let a = &v["allowed_tools"];
    let names = &a["tools"];
    if !a.is_object()
        || (!names.is_null() && !names.is_array())
        || array(names).iter().any(|n| !n.is_string() && !n.is_null())
        || !(a["mode"].is_null() || a["mode"].is_string())
    {
        return Err("tool_choice: expected a mode or allowed_tools".into());
    }
    let mut c = json!({"mode":nonempty(&a["mode"]).unwrap_or("ANY").to_uppercase()});
    if !array(names).is_empty() {
        c["allowedFunctionNames"] = names.clone();
    }
    Ok(Some(c))
}
