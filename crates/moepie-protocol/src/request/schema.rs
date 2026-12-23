//! Anthropic permits unions within a property, but needs one object at the
//! tool root. Collect properties from every arm, keeping conflicts as nested
//! alternatives. A local reference may refer back to the same definition.
use crate::array;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn resolve<'a>(root: &'a Value, branch: &'a Value) -> Option<&'a Value> {
    if let Some(name) = branch["$ref"].as_str() {
        let path = name.strip_prefix('#')?;
        if !path.starts_with("/$defs/") && !path.starts_with("/definitions/") {
            return None;
        }
        return root.pointer(path);
    }
    Some(branch)
}

pub(super) fn schema(value: &Value) -> Value {
    if !["oneOf", "anyOf", "allOf"]
        .iter()
        .any(|k| value.get(k).is_some())
    {
        return value.clone();
    }
    fold(value, value, 0, &mut 4096)
}

fn fold(root: &Value, value: &Value, depth: usize, remaining: &mut usize) -> Value {
    let mut out = value.clone();
    let Some(obj) = out.as_object_mut() else {
        return out;
    };
    for key in ["oneOf", "anyOf", "allOf"] {
        obj.remove(key);
    }
    let mut props = value["properties"].as_object().cloned().unwrap_or_default();
    let mut required = array(&value["required"]).to_vec();
    let mut common: Option<Vec<Value>> = None;
    let mut alternatives = BTreeMap::<String, Vec<Value>>::new();
    for key in ["allOf", "anyOf", "oneOf"] {
        for branch in array(&value[key]) {
            if *remaining == 0 {
                break;
            }
            *remaining -= 1;
            let Some(b) = resolve(root, branch) else {
                continue;
            };
            let nested;
            let b = if depth < 8
                && ["oneOf", "anyOf", "allOf"]
                    .iter()
                    .any(|k| b.get(k).is_some())
            {
                nested = fold(root, b, depth + 1, remaining);
                &nested
            } else {
                b
            };
            if b["type"] != "object" && b.get("properties").is_none() {
                continue;
            }
            if let Some(p) = b["properties"].as_object() {
                for (name, def) in p {
                    if props.contains_key(name) {
                        continue;
                    }
                    if key == "allOf" {
                        props.insert(name.clone(), def.clone());
                    } else {
                        let options = alternatives.entry(name.clone()).or_default();
                        if !options.contains(def) {
                            options.push(def.clone());
                        }
                    }
                }
            }
            let names = array(&b["required"]);
            if key == "allOf" {
                required.extend_from_slice(names);
            } else if let Some(shared) = common.as_mut() {
                shared.retain(|n| names.contains(n));
            } else {
                common = Some(names.to_vec());
            }
        }
    }
    for (name, mut defs) in alternatives {
        props.insert(
            name,
            if defs.len() == 1 {
                defs.pop().unwrap()
            } else {
                json!({"anyOf":defs})
            },
        );
    }
    required.extend(common.unwrap_or_default());
    let mut seen = std::collections::HashSet::new();
    required.retain(|k| seen.insert(k.clone()));
    if !required.is_empty() {
        out["required"] = Value::Array(required);
    }
    out["properties"] = Value::Object(props);
    out["type"] = "object".into();
    out
}
