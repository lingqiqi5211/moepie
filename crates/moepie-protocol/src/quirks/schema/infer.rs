//! Infer a missing type from a local definition. References are never fetched.
use serde_json::{Value, json};
use std::collections::BTreeSet;
const TYPES: [&str; 7] = [
    "string", "number", "integer", "boolean", "object", "array", "null",
];
type Types = BTreeSet<&'static str>;
fn path(reference: &str) -> Option<String> {
    let mut path = String::new();
    let mut parts = reference.split('/');
    if parts.next() != Some("#") {
        return None;
    }
    for token in parts {
        let token = token.replace("~1", "/").replace("~0", "~");
        let bytes = token.as_bytes();
        let mut decoded = vec![];
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%'
                && let Some(hex) = token.get(i + 1..i + 3)
                && let Ok(n) = u8::from_str_radix(hex, 16)
            {
                decoded.push(n);
                i += 3;
            } else {
                decoded.push(bytes[i]);
                i += 1;
            }
        }
        path.push('/');
        path.push_str(
            &String::from_utf8(decoded)
                .ok()?
                .replace('~', "~0")
                .replace('/', "~1"),
        );
    }
    Some(path)
}
pub(super) fn target<'a>(root: &'a Value, mut s: &'a Value) -> Option<String> {
    for _ in 0..18 {
        let p = path(s["$ref"].as_str()?)?;
        s = root.pointer(&p)?;
        if !s["$ref"].is_string() {
            return Some(p);
        }
    }
    None
}
fn keyword(v: &Value) -> Option<&'static str> {
    let has = |keys: &[&str]| keys.iter().any(|k| v.get(k).is_some());
    if has(&[
        "properties",
        "required",
        "additionalProperties",
        "patternProperties",
        "minProperties",
        "maxProperties",
        "propertyNames",
        "dependentRequired",
        "dependentSchemas",
        "unevaluatedProperties",
    ]) {
        Some("object")
    } else if has(&[
        "items",
        "prefixItems",
        "minItems",
        "maxItems",
        "uniqueItems",
        "contains",
        "unevaluatedItems",
    ]) {
        Some("array")
    } else if has(&[
        "minLength",
        "maxLength",
        "pattern",
        "format",
        "contentEncoding",
        "contentMediaType",
    ]) {
        Some("string")
    } else if has(&[
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
    ]) {
        Some("number")
    } else {
        None
    }
}
fn literal(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Object(_) => "object",
        Value::Array(_) => "array",
        Value::Bool(_) => "boolean",
        Value::String(_) => "string",
        Value::Number(n) if n.is_f64() => "number",
        Value::Number(_) => "integer",
    }
}
fn values(v: &Value) -> Option<Types> {
    if let Some(c) = v.get("const") {
        return Some(Types::from([literal(c)]));
    }
    Some(v["enum"].as_array()?.iter().map(literal).collect())
}
fn possible(root: &Value, v: &Value, depth: u8, budget: &mut usize) -> Types {
    if depth > 16 || *budget == 0 || !v.is_object() {
        return Types::new();
    }
    *budget -= 1;
    if let Some(t) = v.get("type") {
        return TYPES
            .into_iter()
            .filter(|k| t == k || crate::array(t).iter().any(|x| x == k))
            .collect();
    }
    if let Some(r) = v["$ref"].as_str() {
        return path(r)
            .and_then(|p| root.pointer(&p))
            .map(|s| possible(root, s, depth + 1, budget))
            .unwrap_or_default();
    }
    if let Some(t) = values(v) {
        return t;
    }
    for k in ["oneOf", "anyOf", "allOf"] {
        let mut ts = Types::new();
        for b in crate::array(&v[k]) {
            if *budget == 0 {
                return Types::new();
            }
            let bt = possible(root, b, depth + 1, budget);
            if bt.is_empty() && k != "allOf" {
                return Types::new();
            }
            ts.extend(bt);
        }
        if !ts.is_empty() {
            return ts;
        }
    }
    keyword(v).into_iter().collect()
}
pub(super) enum Mode {
    Gemini { top: bool },
    Kimi { referenced: bool },
}
pub(super) fn missing(root: &Value, v: &Value, mode: Mode, budget: &mut usize) -> Option<Value> {
    let gemini = matches!(mode, Mode::Gemini { .. });
    let hint = keyword(v);
    let structural = matches!(hint, Some("object" | "array"));
    if !gemini && v.get("$ref").is_some() {
        return None;
    }
    if gemini && structural {
        return Some(json!(hint));
    }
    if let Some(mut ts) = values(v) {
        if ts.contains("number") {
            ts.remove("integer");
        }
        let null = ts.remove("null");
        if ts.len() != 1 || ts.contains("object") || ts.contains("array") {
            return None;
        }
        if structural {
            return Some(json!(hint));
        }
        let t = ts.first()?;
        return Some(if null && !gemini {
            json!([t, "null"])
        } else {
            json!(t)
        });
    }
    if !gemini
        && (matches!(mode, Mode::Kimi { referenced: false })
            || v.get("anyOf").is_some()
            || v.as_object()?.is_empty())
    {
        return None;
    }
    if structural {
        return Some(json!(hint));
    }
    let mut ts = possible(root, v, 0, budget);
    if ts.contains("number") {
        ts.remove("integer");
    }
    if gemini {
        ts.remove("null");
    }
    if ts.len() == 1 {
        return Some(json!(ts.first()?));
    }
    if !gemini {
        return Some(if ts.is_empty() {
            json!(TYPES)
        } else {
            json!(
                TYPES
                    .into_iter()
                    .filter(|k| ts.contains(k))
                    .collect::<Vec<_>>()
            )
        });
    }
    if !ts.is_empty() {
        return None;
    }
    if matches!(mode, Mode::Gemini { top: true }) {
        return Some(json!("object"));
    }
    if ["$ref", "anyOf", "oneOf", "allOf"]
        .iter()
        .any(|k| v.get(k).is_some())
    {
        return None;
    }
    Some(json!(if v["default"].is_null() {
        "string"
    } else {
        literal(&v["default"])
    }))
}
