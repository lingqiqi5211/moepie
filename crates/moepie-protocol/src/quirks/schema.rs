//! Only descend through JSON Schema keywords. Values inside default, examples,
//! const and enum are user data, even when they look exactly like schemas.
mod infer;
use super::vendor::{Rules, Vendor};
use crate::{Protocol, chat::span, messages::Fields, wire};
use serde_json::{Value, json, value::RawValue};
use std::{collections::HashSet, ops::Range};

#[derive(Clone, Copy, PartialEq)]
enum Action {
    NullEscape,
    Classes,
    Union,
    Object,
    Kimi,
    Shape,
    Gemini,
}
use Action::*;
fn actions(r: Rules<'_>) -> Vec<Action> {
    use Vendor as V;
    let name = r
        .model
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    [
        (r.vendor == V::DeepSeek, NullEscape),
        (r.vendor == V::Xai || name.starts_with("grok"), Classes),
        (
            matches!(r.vendor, V::Cline | V::Kilo | V::OpenRouter),
            Union,
        ),
        (r.vendor == V::Xai, Object),
        (r.vendor == V::Kimi, Kimi),
        (name.starts_with("gemini"), Shape),
        (name.starts_with("gemini"), Gemini),
    ]
    .into_iter()
    .filter_map(|(yes, a)| yes.then_some(a))
    .collect()
}

pub(super) fn apply(r: Rules<'_>, wire: Protocol, body: Vec<u8>) -> Vec<u8> {
    // The native Gemini API accepts JSON Schema directly. Vertex's shape
    // restrictions apply to Gemini models behind the other wire formats.
    if wire == Protocol::Gemini || memchr::memmem::find(&body, b"tools").is_none() {
        return body;
    }
    let rules = actions(r);
    if rules.is_empty() {
        return body;
    }
    let Ok(root) = serde_json::from_slice::<Fields>(&body) else {
        return body;
    };
    let mut edits = vec![];
    for raw in declarations(&root, "tools") {
        let mut stack = vec![(raw, 0)];
        while let Some((tool, depth)) = stack.pop() {
            let Ok(t) = serde_json::from_str::<Fields>(tool.get()) else {
                continue;
            };
            if depth < 64 && crate::messages::field(&t, "type") == "namespace" {
                stack.extend(
                    declarations(&t, "tools")
                        .into_iter()
                        .map(|d| (d, depth + 1)),
                );
            }
            let mut roots = vec![t.get("parameters"), t.get("input_schema")];
            let function = t
                .get("function")
                .and_then(|f| serde_json::from_str::<Fields>(f.get()).ok());
            roots.push(function.as_ref().and_then(|f| f.get("parameters")));
            let declarations =
                ["functionDeclarations", "function_declarations"].map(|key| declarations(&t, key));
            let defs: Vec<Fields> = declarations
                .iter()
                .flatten()
                .filter_map(|v| serde_json::from_str(v.get()).ok())
                .collect();
            for d in &defs {
                roots.extend([
                    d.get("parameters"),
                    d.get("parametersJsonSchema"),
                    d.get("parameters_json_schema"),
                ]);
            }
            for raw in roots.into_iter().flatten() {
                let Ok(old @ Value::Object(_)) = serde_json::from_str::<Value>(raw.get()) else {
                    continue;
                };
                let mut schema = old.clone();
                if matches!(wire, Protocol::Chat | Protocol::Responses) && rules.contains(&Object) {
                    schema = crate::request::schema::schema(&old);
                }
                transform(&mut schema, &old, &rules);
                if schema != old {
                    patch(&body, raw, &old, &schema, &mut edits);
                }
            }
        }
    }
    if edits.is_empty() {
        body
    } else {
        wire::apply(&body, edits)
    }
}
fn transform(schema: &mut Value, old: &Value, rules: &[Action]) {
    for &action in rules {
        let snapshot = matches!(action, Kimi | Gemini).then(|| schema.clone());
        let root = snapshot.as_ref().unwrap_or(old);
        let mut targets = HashSet::new();
        if action == Kimi {
            walk(schema, action, &mut |s| {
                if let Some(path) = infer::target(root, s) {
                    targets.insert(path);
                }
            });
        }
        // Mark only nodes reached via the schema walker. A malicious
        // reference to a default or enum member cannot edit it.
        let referenced: HashSet<_> = targets
            .iter()
            .filter_map(|p| schema.pointer(p).map(std::ptr::from_ref))
            .collect();
        let top = std::ptr::from_ref(&*schema);
        let mut budget = 16384;
        walk(schema, action, &mut |s| {
            let ptr = std::ptr::from_ref(s);
            match action {
                NullEscape | Classes => {
                    if let Some(Value::String(p)) = s.get_mut("pattern") {
                        *p = pattern(p, action);
                    }
                }
                Union if s.get("anyOf").is_none() => {
                    if let Some(v) = s.as_object_mut().unwrap().remove("oneOf") {
                        s["anyOf"] = v;
                    }
                }
                Object if s["required"].is_null() => {
                    s.as_object_mut().unwrap().remove("required");
                }
                Kimi | Gemini if s.get("type").is_none() => {
                    if let Some(t) = infer::missing(
                        root,
                        s,
                        if action == Gemini {
                            infer::Mode::Gemini { top: ptr == top }
                        } else {
                            infer::Mode::Kimi {
                                referenced: referenced.contains(&ptr),
                            }
                        },
                        &mut budget,
                    ) {
                        s["type"] = t;
                    }
                }
                _ => (),
            }
        });
    }
}
fn declarations<'a>(f: &Fields<'a>, key: &str) -> Vec<&'a RawValue> {
    f.get(key)
        .and_then(|v| serde_json::from_str(v.get()).ok())
        .unwrap_or_default()
}

fn walk(s: &mut Value, a: Action, visit: &mut impl FnMut(&mut Value)) {
    if let Some(list) = s.as_array_mut() {
        for v in list {
            walk(v, a, visit);
        }
        return;
    }
    if !s.is_object() {
        return;
    }
    // Inserting a type may move other members in the same map. Visit
    // Kimi descendants first, while the target addresses are stable.
    if a != Kimi {
        visit(s);
    }
    let child = |v: &mut Value, visit: &mut _| {
        if a == Shape {
            if *v == false {
                return false;
            }
            if *v == true {
                *v = json!({});
            }
        }
        walk(v, a, visit);
        true
    };
    let obj = s.as_object_mut().unwrap();
    // retain may move siblings. Keep addresses stable while marking Kimi targets.
    let mut remove = vec![];
    for (k, v) in obj.iter_mut() {
        match k.as_str() {
            "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas" => {
                if let Some(m) = v.as_object_mut() {
                    if a == Shape {
                        m.retain(|_, v| child(v, visit));
                    } else {
                        for sub in m.values_mut() {
                            walk(sub, a, visit);
                        }
                    }
                }
            }
            "oneOf" | "anyOf" | "allOf" | "prefixItems" => {
                if let Some(list) = v.as_array_mut() {
                    list.retain_mut(|v| child(v, visit));
                }
            }
            "additionalProperties" | "unevaluatedItems" | "unevaluatedProperties" => {
                walk(v, a, visit)
            }
            "not" | "if" if matches!(a, Shape | Gemini) => (),
            "items" | "contains" | "propertyNames" | "not" | "if" | "then" | "else"
            | "contentSchema" => {
                if !child(v, visit) {
                    remove.push(k.clone());
                }
            }
            key if a == Shape && key.starts_with("x-") => remove.push(k.clone()),
            _ => (),
        }
    }
    for k in remove {
        obj.remove(&k);
    }
    if a == Kimi {
        visit(s);
    }
}

fn pattern(s: &str, kind: Action) -> String {
    let mut out = String::new();
    let mut class = false;
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(next) = chars.next()
        {
            if kind == NullEscape && next == '0' && !chars.peek().is_some_and(char::is_ascii_digit)
            {
                out.push_str(r"\u0000");
            } else {
                out.push(c);
                out.push(next);
            }
            continue;
        }
        if kind == Classes {
            match c {
                '[' if class => out.push('\\'),
                '[' => class = true,
                ']' => class = false,
                '&' | '-' | '~' if class && chars.next_if_eq(&c).is_some() => {
                    out.push(c);
                    out.push('\\');
                }
                _ => (),
            }
        }
        out.push(c);
    }
    out
}

// Changes to leaves, keyword spelling and inferred types preserve even the
// whitespace in their parent. Only a structural edit rebuilds a container.
fn patch(
    body: &[u8],
    raw: &RawValue,
    old: &Value,
    new: &Value,
    edits: &mut Vec<(Range<usize>, Vec<u8>)>,
) {
    if old == new {
        return;
    }
    let range = span(body, raw);
    if let (Some(a), Some(b), Ok(fields)) = (
        old.as_object(),
        new.as_object(),
        serde_json::from_str::<Fields>(raw.get()),
    ) {
        let rename = a.contains_key("oneOf")
            && !b.contains_key("oneOf")
            && b.contains_key("anyOf")
            && !a.contains_key("anyOf");
        let inserted = !a.contains_key("type") && b.contains_key("type");
        let key = |k: &str| {
            if rename && k == "oneOf" {
                "anyOf".to_string()
            } else {
                k.to_owned()
            }
        };
        if a.len() + usize::from(inserted) == b.len() && a.keys().all(|k| b.contains_key(&key(k))) {
            if rename {
                let end = span(body, fields["oneOf"]).start;
                let start = end.saturating_sub(128);
                let prefix = std::str::from_utf8(&body[start..end])
                    .unwrap_or_default()
                    .trim_end()
                    .trim_end_matches(':')
                    .trim_end();
                if let Some(before) = prefix.strip_suffix("\"oneOf\"") {
                    edits.push((
                        start + before.len()..start + prefix.len(),
                        b"\"anyOf\"".to_vec(),
                    ));
                } else {
                    edits.push((range, serde_json::to_vec(new).unwrap()));
                    return;
                }
            }
            if inserted {
                let at = range.start + 1;
                edits.push((
                    at..at,
                    format!(
                        "\"type\":{}{}",
                        b["type"],
                        if a.is_empty() { "" } else { "," }
                    )
                    .into_bytes(),
                ));
            }
            for (k, v) in a {
                patch(body, fields[k], v, &b[&key(k)], edits);
            }
            return;
        }
        let mut out = vec![b'{'];
        for (i, (k, v)) in b.iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            serde_json::to_writer(&mut out, k).unwrap();
            out.push(b':');
            if a.get(k) == Some(v) {
                out.extend_from_slice(fields[k].get().as_bytes());
            } else {
                serde_json::to_writer(&mut out, v).unwrap();
            }
        }
        out.push(b'}');
        edits.push((range, out));
        return;
    }
    if let (Some(a), Some(b)) = (old.as_array(), new.as_array())
        && a.len() == b.len()
        && let Ok(items) = serde_json::from_str::<Vec<&RawValue>>(raw.get())
    {
        for ((x, y), v) in a.iter().zip(b).zip(items) {
            patch(body, v, x, y, edits);
        }
        return;
    }
    edits.push((range, serde_json::to_vec(new).unwrap()));
}
