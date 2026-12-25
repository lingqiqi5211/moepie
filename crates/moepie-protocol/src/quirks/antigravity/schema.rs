//! Antigravity's `parameters` is a restricted OpenAPI object. Unlike the
//! JSON Schema accepted by Gemini, even nested refs and unions must go.
use crate::{array, string};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

type Fields = Map<String, Value>;

pub fn parameters(root: &Value) -> Value {
    if !root.is_object() {
        return root.clone();
    }
    Walker {
        root,
        expanding: HashSet::new(),
        left: 16384,
    }
    .walk(root, 0, "")
}

struct Walker<'a> {
    root: &'a Value,
    expanding: HashSet<String>,
    left: usize,
}

fn shaped(v: &Value) -> bool {
    !v["properties"].is_null()
        || !v["items"].is_null()
        || match &v["type"] {
            Value::String(t) => t != "null",
            Value::Array(ts) => ts.iter().any(|t| t != "null"),
            _ => false,
        }
}

fn kind(v: &Value) -> &str {
    let types = array(&v["type"]);
    v["type"]
        .as_str()
        .or_else(|| {
            types
                .iter()
                .find(|t| {
                    **t == "array" && !v["items"].is_null()
                        || **t == "object" && !v["properties"].is_null()
                })
                .and_then(Value::as_str)
        })
        .or_else(|| {
            types
                .iter()
                .filter_map(Value::as_str)
                .find(|t| *t != "null")
        })
        .unwrap_or_else(|| {
            if !v["properties"].is_null() {
                "object"
            } else if !v["items"].is_null() {
                "array"
            } else {
                ""
            }
        })
}

fn tuple(items: &Value) -> Option<&Value> {
    let mut members = array(items)
        .iter()
        .filter(|s| s.as_object().is_some_and(|o| !o.is_empty()));
    let one = members.next()?;
    members.all(|v| v == one).then_some(one)
}

fn names(v: &Value) -> Vec<Value> {
    array(&v["required"])
        .iter()
        .filter(|v| v.is_string())
        .cloned()
        .collect()
}
fn require(obj: &mut Value, mut names: Vec<Value>) {
    let mut seen = HashSet::new();
    names.retain(|s| seen.insert(s.clone()));
    if !names.is_empty() {
        obj["required"] = Value::Array(names);
    }
}

impl<'a> Walker<'a> {
    fn lookup(&self, r: &str) -> Option<&'a Value> {
        let name = r.rsplit('/').next()?;
        r.strip_prefix('#')
            .and_then(|path| self.root.pointer(path))
            .filter(|v| !v.is_null())
            .or_else(|| self.root["definitions"].get(name))
            .or_else(|| self.root["$defs"].get(name))
    }
    fn resolve<'b>(&'b self, v: &'b Value) -> Option<&'b Value> {
        match v["$ref"].as_str() {
            Some(r) => self.lookup(r),
            None => Some(v),
        }
        .filter(|v| v.is_object())
    }
    fn reference(&mut self, r: &str, depth: usize, path: &str) -> Value {
        let Some(target) = self.lookup(r).filter(|t| t.is_object() || t.is_boolean()) else {
            return json!({"type":"object"});
        };
        let pointer = r.strip_prefix('#');
        let ancestor = pointer.is_some_and(|p| {
            path == p
                || path
                    .strip_prefix(p)
                    .is_some_and(|tail| tail.starts_with('/'))
        });
        if ancestor || !self.expanding.insert(r.to_owned()) {
            let ty = kind(target);
            return json!({"type":if ty.is_empty(){"object"}else{ty}});
        }
        let value = self.walk(target, depth + 1, pointer.unwrap_or(path));
        self.expanding.remove(r);
        value
    }
    fn walk(&mut self, v: &Value, depth: usize, path: &str) -> Value {
        if depth > 32 || self.left == 0 {
            return json!({"type":"object"});
        }
        self.left -= 1;
        if !v.is_object() {
            return match v {
                Value::Bool(true) => json!({}),
                Value::Bool(false) => Value::Null,
                Value::Array(a) => {
                    Value::Array(a.iter().map(|v| self.walk(v, depth + 1, path)).collect())
                }
                _ => v.clone(),
            };
        }
        if let Some(r) = v["$ref"].as_str() {
            self.reference(r, depth, path)
        } else if v["allOf"].is_array() {
            let merged = self.all(v, depth, path);
            self.walk(&merged, depth + 1, path)
        } else if v["anyOf"].is_array() || v["oneOf"].is_array() {
            if shaped(v) {
                let merged = self.union(v);
                self.walk(&merged, depth + 1, path)
            } else {
                self.pick(v, depth, path)
            }
        } else {
            self.fields(v, depth, path)
        }
    }

    fn all(&mut self, v: &Value, depth: usize, path: &str) -> Value {
        let mut out = v.clone();
        out.as_object_mut().unwrap().remove("allOf");
        let mut required = names(v);
        for b in array(&v["allOf"]) {
            if let Some(s) = self.resolve(b) {
                required.extend(names(s));
            }
            let Value::Object(branch) = self.walk(b, depth + 1, &format!("{path}/allOf")) else {
                continue;
            };
            for (k, val) in branch {
                if k == "properties" {
                    let mut props = out[&k].as_object().cloned().unwrap_or_default();
                    props.extend(val.as_object().cloned().unwrap_or_default());
                    out[&k] = Value::Object(props);
                } else if k != "required" && out.get(&k).is_none() {
                    out[&k] = val;
                }
            }
        }
        require(&mut out, required);
        out
    }

    fn union(&self, v: &Value) -> Value {
        let mut out = v.clone();
        let object = kind(v) == "object"
            || !v["properties"].is_null()
            || array(&v["type"]).iter().any(|s| s == "object");
        let mut props = v["properties"].as_object().cloned().unwrap_or_default();
        let mut common: Option<Vec<Value>> = None;
        for key in ["anyOf", "oneOf"] {
            out.as_object_mut().unwrap().remove(key);
            for branch in array(&v[key]).iter().filter_map(|b| self.resolve(b)) {
                if branch["type"] == "null" {
                    out["nullable"] = true.into();
                    continue;
                }
                if !object {
                    continue;
                }
                if let Some(fields) = branch["properties"].as_object() {
                    for (k, p) in fields {
                        props.entry(k).or_insert_with(|| p.clone());
                    }
                }
                let req = names(branch);
                if let Some(c) = &mut common {
                    c.retain(|k| req.contains(k));
                } else {
                    common = Some(req);
                }
            }
        }
        if !props.is_empty() {
            out["properties"] = Value::Object(props);
        }
        let mut required = names(v);
        required.extend(common.unwrap_or_default());
        require(&mut out, required);
        out
    }

    fn pick(&mut self, v: &Value, depth: usize, path: &str) -> Value {
        let key = if v["anyOf"].is_array() {
            "anyOf"
        } else {
            "oneOf"
        };
        let branches = array(&v[key]);
        let mut out = branches
            .iter()
            .find(|b| b.is_object() && b["type"] != "null")
            .map(|b| self.walk(b, depth + 1, &format!("{path}/{key}")))
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        if out["description"].is_null() && v["description"].is_string() {
            out["description"] = v["description"].clone();
        }
        if branches.iter().any(|b| b["type"] == "null") {
            out["nullable"] = true.into();
        }
        if out["type"].is_null() {
            out["type"] = "string".into();
        }
        out
    }

    fn fields(&mut self, v: &Value, depth: usize, path: &str) -> Value {
        let mut out = json!({});
        let ty = kind(v);
        if !ty.is_empty() {
            out["type"] = ty.into();
        }
        for key in [
            "description",
            "nullable",
            "pattern",
            "minimum",
            "maximum",
            "minLength",
            "maxLength",
            "minItems",
            "maxItems",
            "minProperties",
            "maxProperties",
            "propertyOrdering",
        ] {
            if let Some(val) = v.get(key) {
                out[key] = val.clone();
            }
        }
        for (key, bound) in [
            ("exclusiveMinimum", "minimum"),
            ("exclusiveMaximum", "maximum"),
        ] {
            if v[key].is_number() && v[bound].is_null() {
                out[bound] = v[key].clone();
            }
        }
        if array(&v["type"]).iter().any(|s| s == "null") {
            out["nullable"] = true.into();
        }
        if !string(&v["const"]).trim().is_empty() {
            out["enum"] = json!([v["const"]]);
        } else if let Some(values) = v["enum"]
            .as_array()
            .filter(|a| a.iter().all(Value::is_string))
        {
            let items: Vec<_> = values
                .iter()
                .filter(|s| !string(s).trim().is_empty())
                .cloned()
                .collect();
            if !items.is_empty() {
                out["enum"] = items.into();
            }
        }
        if ty == "object" {
            if let Some(props) = v["properties"].as_object() {
                let mut fields = Fields::new();
                for (name, s) in props {
                    if name.is_empty() {
                        continue;
                    }
                    let segment = name.replace('~', "~0").replace('/', "~1");
                    let item = self.walk(s, depth + 1, &format!("{path}/properties/{segment}"));
                    if !item.is_null() {
                        fields.insert(name.clone(), item);
                    }
                }
                out["properties"] = Value::Object(fields);
            }
            let mut req = names(v);
            req.retain(|n| out["properties"].get(string(n)).is_some());
            if !req.is_empty() {
                out["required"] = req.into();
            }
        } else if !ty.is_empty() {
            super::super::body::remove(
                &mut out,
                &["minProperties", "maxProperties", "propertyOrdering"],
            );
        }
        if ty == "array" {
            let path = format!("{path}/items");
            let items = self.walk(&v["items"], depth + 1, &path);
            if v.get("items").is_some() && items.is_null() {
                out["maxItems"] = 0.into();
                out["items"] = json!({});
            } else if items.is_array() || items.is_null() {
                out["items"] = tuple(&items)
                    .cloned()
                    .or_else(|| tuple(&v["prefixItems"]).map(|p| self.walk(p, depth + 1, &path)))
                    .unwrap_or_else(|| json!({}));
            } else {
                out["items"] = items;
            }
        } else if !ty.is_empty() {
            super::super::body::remove(&mut out, &["minItems", "maxItems"]);
        }
        out
    }
}
