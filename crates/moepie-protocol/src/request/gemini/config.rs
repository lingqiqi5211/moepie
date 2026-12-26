use crate::{ir::*, string};
use serde_json::{Value, json};

pub fn draws(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    [
        "image",
        "imagine",
        "dall-e",
        "flux",
        "seedream",
        "cogview",
        "stable-diffusion",
        "sdxl",
        "wanx",
        "kolors",
        "hidream",
        "banana",
        "sensenova-u1",
    ]
    .iter()
    .any(|s| lower.contains(s))
}

// Schema keywords have meaning only at schema positions. A property called
// `example`, `type` or `nullable` is user data and keeps its spelling.
pub(super) fn schema(v: &Value) -> Value {
    let mut out = v.clone();
    let Some(fields) = out.as_object_mut() else {
        return out;
    };
    fields.remove("propertyOrdering");
    fields.remove("example");
    if fields.remove("nullable") == Some(Value::Bool(true)) {
        fields.insert("x-nullable".into(), true.into());
    }
    for (key, s) in fields {
        match key.as_str() {
            "type" => match s {
                Value::String(t) => t.make_ascii_lowercase(),
                Value::Array(ts) => {
                    for t in ts {
                        if let Value::String(t) = t {
                            t.make_ascii_lowercase();
                        }
                    }
                }
                _ => (),
            },
            "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" => {
                if let Some(map) = s.as_object_mut() {
                    for item in map.values_mut() {
                        *item = schema(item);
                    }
                }
            }
            "items"
            | "additionalProperties"
            | "anyOf"
            | "oneOf"
            | "allOf"
            | "not"
            | "prefixItems"
            | "if"
            | "then"
            | "else"
            | "contains" => {
                if let Some(a) = s.as_array_mut() {
                    for item in a {
                        *item = schema(item);
                    }
                } else {
                    *s = schema(s);
                }
            }
            _ => (),
        }
    }
    out
}

pub(super) fn parse(req: &mut Request, gc: &Value) -> Option<()> {
    req.max_tokens = gc["maxOutputTokens"].as_u64();
    req.temperature = gc["temperature"].as_f64();
    req.top_p = gc["topP"].as_f64();
    if !gc["stopSequences"].is_null() {
        req.stop_sequences = serde_json::from_value(gc["stopSequences"].clone()).ok()?;
    }
    if let Some(tc) = gc.get("thinkingConfig").filter(|v| v.is_object()) {
        req.effort = if !string(&tc["thinkingLevel"]).is_empty() {
            super::super::effort(&tc["thinkingLevel"])
        } else {
            match tc["thinkingBudget"].as_i64() {
                None | Some(0) => None,
                Some(..0) => Some("medium".into()),
                Some(1..=4096) => Some("low".into()),
                Some(4097..=12000) => Some("medium".into()),
                Some(12001..=24000) => Some("high".into()),
                _ => Some("xhigh".into()),
            }
        };
        if req.effort.is_some() {
            req.thinking = Some(true);
        }
    }
    if string(&gc["responseMimeType"]).starts_with("application/json") {
        let mut ask = "Respond with a single JSON value and nothing else".to_string();
        req.format = Some(
            if let Some(sc) = gc
                .get("responseJsonSchema")
                .or_else(|| gc.get("responseSchema"))
            {
                let sc = schema(sc);
                ask.push_str(&format!(", matching this JSON schema:\n{sc}"));
                json!({"type":"json_schema","name":"response","schema":sc})
            } else {
                json!({"type":"json_object"})
            },
        );
        ask.push('.');
        req.instruction(&Value::String(ask), false);
    }
    for (k, v) in gc.as_object()? {
        if !v.is_null()
            && !matches!(
                k.as_str(),
                "maxOutputTokens"
                    | "temperature"
                    | "topP"
                    | "stopSequences"
                    | "responseMimeType"
                    | "responseSchema"
                    | "responseJsonSchema"
                    | "thinkingConfig"
                    | "candidateCount"
            )
        {
            req.generation.insert(k.clone(), v.clone());
        }
    }
    Some(())
}

pub(crate) fn generation(model: &str) -> u32 {
    model
        .split('/')
        .filter_map(|s| s.strip_prefix("gemini-"))
        .find_map(|s| {
            s[..s.bytes().take_while(u8::is_ascii_digit).count()]
                .parse()
                .ok()
        })
        .unwrap_or_default()
}

fn tokens(level: Option<&str>) -> u32 {
    match level {
        Some("low") => 4096,
        Some("high") => 24000,
        Some("xhigh" | "max") => 32000,
        _ => 10000,
    }
}

/// Native Gemini keeps the caller's spelling and includeThoughts preference.
/// Preserve opaque fields outside the updated generation configuration.
pub fn with_effort(body: Vec<u8>, model: &str, level: &str, above_high: bool) -> Vec<u8> {
    use serde_json::value::{RawValue, to_raw_value};
    use std::collections::BTreeMap;
    type Fields = BTreeMap<String, Box<RawValue>>;
    let m = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    if m.starts_with("gemini-1") || m.starts_with("gemini-2.0") {
        return body;
    }
    let Ok(mut top) = serde_json::from_slice::<Fields>(&body) else {
        return body;
    };
    let key = |map: &Fields, camel: &'static str, snake: &'static str| {
        if !map.contains_key(camel) && map.contains_key(snake) {
            snake
        } else {
            camel
        }
    };
    let gc = key(&top, "generationConfig", "generation_config");
    let mut config: Fields = top
        .get(gc)
        .and_then(|v| serde_json::from_str(v.get()).ok())
        .unwrap_or_default();
    let tc = key(&config, "thinkingConfig", "thinking_config");
    let old: Value = config
        .get(tc)
        .and_then(|v| serde_json::from_str(v.get()).ok())
        .unwrap_or_default();
    let pro = m.starts_with("gemini-2.5-pro");
    let flash = m.starts_with("gemini-2.5-flash");
    let mut next = if pro || flash {
        let n = if level == "none" {
            if pro { 128 } else { 0 }
        } else {
            tokens(Some(if level == "minimal" { "low" } else { level })).min(if flash {
                24576
            } else {
                32768
            })
        };
        json!({"thinkingBudget":n})
    } else if m.starts_with("gemini-") {
        json!({"thinkingLevel":match level {"none"=>"low","max"|"xhigh" if !above_high=>"high",_=>level}})
    } else if level == "none" {
        json!({"thinkingBudget":0})
    } else {
        json!({"thinkingLevel":level})
    };
    if (level != "none" || next.get("thinkingLevel").is_some())
        && let Some(include) = old
            .get("includeThoughts")
            .or_else(|| old.get("include_thoughts"))
    {
        next["includeThoughts"] = include.clone();
    }
    config.insert(tc.into(), to_raw_value(&next).unwrap());
    top.insert(gc.into(), to_raw_value(&config).unwrap());
    serde_json::to_vec(&top).unwrap_or(body)
}
fn thinking(req: &Request, model: &str) -> Option<Value> {
    let model = model.to_ascii_lowercase();
    if (req.effort.is_none() && req.thinking != Some(true))
        || model.starts_with("gpt-oss")
        || model.contains("claude") && !model.contains("thinking")
    {
        return None;
    }
    let level = req.effort.as_deref();
    let version = generation(&model);
    if version >= 3 || model.starts_with("gemini-pro-agent") {
        let mut tc = json!({"includeThoughts":true});
        if let Some(e) = level {
            tc["thinkingLevel"] = match e {
                "low" => "low",
                // Explicit Antigravity tiers are applied by code_assist::build.
                "none" | "minimal" if !draws(&model) => "low",
                "medium" if version > 3 || model.contains("flash") => "medium",
                _ => "high",
            }
            .into();
        }
        return Some(tc);
    }
    let id = model.strip_prefix("models/").unwrap_or(&model);
    if req.thinking == Some(false)
        && (id.starts_with("gemini-2.5-pro") || id.starts_with("gemini-2.5-flash"))
    {
        return Some(json!({"thinkingBudget":if id.starts_with("gemini-2.5-pro"){128}else{0}}));
    }
    let budget = tokens(level);
    Some(json!({"thinkingBudget":budget,"includeThoughts":true}))
}

pub(super) fn encode(req: &Request, model: &str) -> Value {
    let mut gc = Value::Object(req.generation.clone());
    if let Some(n) = req.max_tokens.filter(|n| *n > 0) {
        gc["maxOutputTokens"] = n.into();
    }
    if let Some(x) = req.temperature {
        gc["temperature"] = x.into();
    }
    if let Some(x) = req.top_p {
        gc["topP"] = x.into();
    }
    if !req.stop_sequences.is_empty() {
        gc["stopSequences"] = json!(req.stop_sequences);
    }
    if let Some(tc) = thinking(req, model) {
        gc["thinkingConfig"] = tc;
    }
    if let Some(format) = &req.format {
        gc["responseMimeType"] = "application/json".into();
        if let Some(schema) = format.get("schema") {
            gc["responseJsonSchema"] = schema.clone();
        }
    }
    if draws(model) {
        gc["responseModalities"] = json!(["TEXT", "IMAGE"]);
    }
    gc
}
