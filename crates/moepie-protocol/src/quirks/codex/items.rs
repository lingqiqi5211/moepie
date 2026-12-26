//! Account preparation for a translated request. Native relays only need
//! `declare_search` after preparing their history.
use super::{Account, List, Object, Target, edit, get, ids::shorten_call, kind, null, put, text};
use serde_json::{
    json,
    value::{RawValue, to_raw_value},
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

impl Target<'_> {
    /// `prompt` is the base prompt selected for the routed body model.
    pub fn account_body(self, body: Vec<u8>, prompt: &str) -> Vec<u8> {
        if self.account != Account::Codex {
            return body;
        }
        edit(body, |root| {
            let mut input = match get::<String>(root, "input") {
                Some(s) => vec![message("user", &s)],
                None => get::<List>(root, "input").unwrap_or_default(),
            };
            history(&mut input);
            instructions(root, &mut input, prompt);
            settings(root);
            search(root, &mut input, false);
            put(root, "input", input);
            true
        })
    }

    /// For native turns the caller supplies the Responses Lite header flag.
    pub fn declare_search(self, body: Vec<u8>, lite: bool) -> Vec<u8> {
        if self.account != Account::Codex
            || memchr::memmem::find(&body, b"web_search_call").is_none()
        {
            return body;
        }
        edit(body, |root| {
            let Some(mut items) = get(root, "input") else {
                return false;
            };
            if !search(root, &mut items, lite) {
                return false;
            }
            put(root, "input", items);
            true
        })
    }
}

pub(super) fn message(role: &str, s: &str) -> Box<RawValue> {
    to_raw_value(&json!({"type":"message","role":role,"content":[{"type":"input_text","text":s}]}))
        .unwrap()
}

fn settings(root: &mut Object) {
    for k in [
        "max_output_tokens",
        "max_completion_tokens",
        "temperature",
        "top_p",
        "previous_response_id",
        "user",
        "safety_identifier",
        "prompt_cache_options",
    ] {
        root.remove(k);
    }
    if !matches!(
        text(root, "service_tier").as_str(),
        "priority" | "ultrafast"
    ) {
        root.remove("service_tier");
    }
    put(root, "store", false);
    put(root, "stream", true);
    put(root, "tool_choice", "auto");
    root.entry("parallel_tool_calls".into())
        .or_insert_with(|| to_raw_value(&true).unwrap());
    root.entry("text".into())
        .or_insert_with(|| to_raw_value(&json!({"verbosity":"medium"})).unwrap());
    if let Some(mut r) = get::<Object>(root, "reasoning") {
        match text(&r, "effort").as_str() {
            "none" => {
                root.remove("include");
                return;
            }
            "ultra" => put(&mut r, "effort", "max"),
            _ => (),
        }
        if !r.contains_key("summary") {
            put(&mut r, "summary", "auto");
        }
        put(root, "reasoning", r);
    }
    let mut include = get::<List>(root, "include").unwrap_or_default();
    const SEAL: &str = "reasoning.encrypted_content";
    if !include
        .iter()
        .any(|v| serde_json::from_str::<String>(v.get()).is_ok_and(|s| s == SEAL))
    {
        include.push(to_raw_value(SEAL).unwrap());
        put(root, "include", include);
    }
}

pub fn instructions_after_input(model: &str) -> bool {
    let model = model.rsplit('/').next().unwrap().to_ascii_lowercase();
    let Some(version) = model.strip_prefix("gpt-") else {
        return false;
    };
    let number = version.split('-').next().unwrap();
    let (major, minor) = number.split_once('.').unwrap_or((number, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|v| v.is_ascii_digit());
    digits(major)
        && digits(minor)
        && (
            major.parse::<u64>().unwrap_or(u64::MAX),
            minor.parse::<u64>().unwrap_or(u64::MAX),
        ) >= (6, 2)
}

fn instructions(root: &mut Object, input: &mut List, base: &str) {
    let own = text(root, "instructions");
    if text(root, "prompt_cache_key").is_empty()
        && let Some(key) = conversation_key(&own, input)
    {
        put(root, "prompt_cache_key", key);
    }
    let mut prompt = base;
    if !own.trim().is_empty() {
        if base.is_empty() || own.trim().split('\n').next() == base.trim().split('\n').next() {
            prompt = &own;
        } else {
            input.insert(0, message("developer", &own));
        }
    }
    if !prompt.is_empty() && instructions_after_input(&text(root, "model")) {
        input.insert(0, message("developer", prompt));
        root.remove("instructions");
    } else if !prompt.is_empty() {
        put(root, "instructions", prompt);
    }
}

// The key is computed before inserting base instructions or declaring search.
// encoding/json sorts object keys, keeps Number tokens, and escapes HTML.
fn conversation_key(own: &str, input: &List) -> Option<String> {
    let mut hash = Sha256::new();
    hash.update(own);
    for item in input {
        hash.update(go_json(item, 0));
        if serde_json::from_str::<crate::messages::Fields>(item.get())
            .is_ok_and(|m| crate::messages::field(&m, "role") == "user")
        {
            let s = format!("{:x}", hash.finalize());
            return Some(format!(
                "{}-{}-{}-{}-{}",
                &s[..8],
                &s[8..12],
                &s[12..16],
                &s[16..20],
                &s[20..32]
            ));
        }
    }
    None
}

/// JSON string spelling shared with the legacy model-list validator.
#[doc(hidden)]
pub fn quote(s: &str) -> String {
    serde_json::to_string(s)
        .unwrap()
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn go_json(value: &RawValue, depth: u8) -> String {
    let s = value.get();
    if depth >= 128 {
        return s.into();
    }
    match s.as_bytes()[0] {
        b'{' => {
            let Ok(m) = serde_json::from_str::<std::collections::BTreeMap<String, &RawValue>>(s)
            else {
                return s.into();
            };
            let fields = m
                .into_iter()
                .map(|(k, v)| format!("{}:{}", quote(&k), go_json(v, depth + 1)))
                .collect::<Vec<_>>();
            format!("{{{}}}", fields.join(","))
        }
        b'[' => {
            let Ok(a) = serde_json::from_str::<Vec<&RawValue>>(s) else {
                return s.into();
            };
            let parts = a
                .into_iter()
                .map(|v| go_json(v, depth + 1))
                .collect::<Vec<_>>();
            format!("[{}]", parts.join(","))
        }
        b'"' => serde_json::from_str::<String>(s).map_or_else(|_| s.into(), |v| quote(&v)),
        _ => s.into(),
    }
}

fn history(input: &mut List) {
    let mut calls = HashMap::new();
    for raw in input.iter_mut() {
        let Ok(mut item) = serde_json::from_str::<Object>(raw.get()) else {
            continue;
        };
        let typ = kind(&item);
        let output = match typ.as_str() {
            "function_call" => Some("function_call_output"),
            "local_shell_call" => Some("local_shell_call_output"),
            "custom_tool_call" => Some("custom_tool_call_output"),
            "tool_search_call"
            | "tool_search_output"
            | "function_call_output"
            | "local_shell_call_output"
            | "custom_tool_call_output" => None,
            _ => continue,
        };
        if shorten_call(&mut item) {
            *raw = to_raw_value(&item).unwrap();
        }
        if let Some(t) = output {
            calls.insert(text(&item, "call_id").trim().to_owned(), t);
        }
    }
    input.retain_mut(|raw| {
        let Ok(mut item) = serde_json::from_str::<Object>(raw.get()) else {
            return true;
        };
        let typ = kind(&item);
        if typ == "item_reference" {
            return false;
        }
        if matches!(
            typ.as_str(),
            "function_call_output" | "custom_tool_call_output"
        ) && (null(&item, "call_id")
            || get::<String>(&item, "call_id").is_some_and(|s| s.is_empty()))
        {
            return true;
        }
        item.remove("id");
        let message = null(&item, "type") || typ == "message";
        if message || typ == "reasoning" {
            item.remove("status");
        }
        if message && text(&item, "role") == "system" {
            put(&mut item, "role", "developer");
        }
        if matches!(
            typ.as_str(),
            "function_call_output" | "custom_tool_call_output" | "local_shell_call_output"
        ) {
            let id = text(&item, "call_id");
            let expected = calls.get(id.trim()).copied();
            if expected != Some(typ.as_str())
                && !(typ == "function_call_output" && expected == Some("local_shell_call_output"))
            {
                *raw = orphan(&item, id.trim());
                return true;
            }
        }
        *raw = to_raw_value(&item).unwrap();
        true
    });
}

fn orphan(item: &Object, id: &str) -> Box<RawValue> {
    let name = get::<String>(item, "name")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "tool".into());
    let id = if id.is_empty() { "unknown" } else { id };
    let mut output = get::<String>(item, "output").unwrap_or_else(|| {
        item.get("output")
            .map_or_else(|| "null".into(), |v| go_json(v, 0))
    });
    if output.len() > 16000 {
        output.truncate(output.floor_char_boundary(16000));
        output.push_str("\n...[truncated]");
    }
    to_raw_value(&json!({"type":"message","role":"assistant","content":format!("[Previous {name} result; call_id={id}]: {output}")})).unwrap()
}

fn declares(tools: &List) -> bool {
    const NAMESPACE: &str = "web";
    const FUNCTION: &str = "run";
    tools.iter().any(|raw| {
        let Ok(t) = serde_json::from_str::<Object>(raw.get()) else {
            return false;
        };
        match kind(&t).as_str() {
            "function" => text(&t, "name").split_once('.') == Some((NAMESPACE, FUNCTION)),
            "namespace" if text(&t, "name") == NAMESPACE => {
                get::<List>(&t, "tools").is_some_and(|list| {
                    list.iter().any(|v| {
                        serde_json::from_str::<Object>(v.get())
                            .is_ok_and(|f| kind(&f) == "function" && text(&f, "name") == FUNCTION)
                    })
                })
            }
            typ => typ.starts_with("web_search"),
        }
    })
}

fn search(root: &mut Object, input: &mut List, lite: bool) -> bool {
    let mut searched = false;
    let mut offered = false;
    let mut additional = None;
    for (i, raw) in input.iter().enumerate() {
        let Ok(item) = serde_json::from_str::<Object>(raw.get()) else {
            continue;
        };
        match kind(&item).as_str() {
            "web_search_call" => searched = true,
            "additional_tools" => {
                let list = get::<List>(&item, "tools").unwrap_or_default();
                if declares(&list) {
                    return false;
                }
                offered |= !list.is_empty();
                additional.get_or_insert((i, item, list));
            }
            _ => (),
        }
    }
    if !searched {
        return false;
    }
    let mut tools = match get::<List>(root, "tools") {
        Some(list) => list,
        None if null(root, "tools") => vec![],
        None => return false,
    };
    if declares(&tools) {
        return false;
    }
    offered |= !tools.is_empty();
    let cached = to_raw_value(&json!({"type":"web_search","external_web_access":false})).unwrap();
    if let Some((i, mut item, mut list)) = additional {
        list.push(cached);
        put(&mut item, "tools", list);
        input[i] = to_raw_value(&item).unwrap();
    } else if lite
        || get::<Object>(root, "reasoning").is_some_and(|r| text(&r, "context") == "all_turns")
    {
        input.insert(
            0,
            to_raw_value(&json!({"type":"additional_tools","role":"developer","tools":[cached]}))
                .unwrap(),
        );
    } else {
        tools.push(cached);
        put(root, "tools", tools);
    }
    if !offered
        && (null(root, "tool_choice")
            || matches!(
                get::<String>(root, "tool_choice").as_deref(),
                Some("" | "auto" | "none")
            ))
    {
        put(root, "tool_choice", "none");
    }
    true
}
