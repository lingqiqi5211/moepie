//! Interpret recorded shell arguments only when the original Bash schema is
//! simple enough to represent them. This module never executes a command.
use serde_json::{Value, value::RawValue};
use std::collections::{BTreeMap, HashSet};

const ROOT: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "description",
    "title",
    "$schema",
    "$id",
    "$comment",
];
const FIELD: &[&str] = &[
    "type",
    "description",
    "title",
    "default",
    "examples",
    "$comment",
];

#[derive(Clone)]
pub(super) struct Schema {
    fields: HashSet<&'static str>,
    required: HashSet<&'static str>,
}

fn known_field(name: &str) -> Option<&'static str> {
    match name {
        "command" => Some("command"),
        "description" => Some("description"),
        "workdir" => Some("workdir"),
        "timeout" => Some("timeout"),
        "background" => Some("background"),
        "run_in_background" => Some("run_in_background"),
        _ => None,
    }
}

impl Schema {
    pub(super) fn read(schema: &Value) -> Option<Self> {
        if schema["type"] != "object" || !simple(schema, ROOT) {
            return None;
        }
        let mut fields = HashSet::new();
        for (name, field) in schema["properties"].as_object()? {
            let Some(canonical) = known_field(name.as_str()) else {
                continue;
            };
            let ty = match canonical {
                "command" | "description" | "workdir" => "string",
                "timeout" if field["type"] == "number" => "number",
                "timeout" => "integer",
                "background" | "run_in_background" => "boolean",
                _ => unreachable!(),
            };
            if !simple(field, FIELD) || field["type"] != ty {
                return None;
            }
            fields.insert(canonical);
        }
        if !fields.contains("command") {
            return None;
        }
        let mut required = HashSet::new();
        if !schema["required"].is_null() {
            for field in schema["required"].as_array()? {
                let name = known_field(field.as_str()?)?;
                if name == "workdir" || !fields.contains(name) {
                    return None;
                }
                required.insert(name);
            }
        }
        Some(Self { fields, required })
    }

    pub(super) fn restore(&self, raw: String) -> String {
        // Decode escaped keys but keep values raw, including large numbers.
        // A cut in the middle of JSON must preserve the original prefix.
        let Ok(input) = serde_json::from_str::<BTreeMap<String, &RawValue>>(&raw) else {
            return raw;
        };
        let mut out = BTreeMap::new();
        for key in ["command", "workdir", "timeout", "background"] {
            if self.fields.contains(key)
                && let Some(&value) = input.get(key)
            {
                out.insert(key, value);
            }
        }
        let command;
        if !self.fields.contains("workdir")
            && let Some(value) = with_directory(&input)
        {
            command = value;
            out.insert("command", command.as_ref());
        }
        if self.fields.contains("run_in_background")
            && let Some(&value) = input.get("background")
        {
            out.insert("run_in_background", value);
        }
        for (key, value) in [
            ("description", r#""Run a shell command""#),
            ("timeout", "120000"),
            ("background", "false"),
            ("run_in_background", "false"),
        ] {
            if self.required.contains(key) {
                out.entry(key)
                    .or_insert_with(|| serde_json::from_str(value).expect("constant JSON"));
            }
        }
        serde_json::to_string(&out).expect("raw JSON values")
    }
}

/// Remove Bash-only parameters from a historical call before sending to Zen.
pub(super) fn upstream(raw: &str) -> String {
    let Ok(input) = serde_json::from_str::<BTreeMap<String, &RawValue>>(raw) else {
        return raw.to_owned();
    };
    let mut out = BTreeMap::new();
    for key in ["command", "workdir", "timeout", "background"] {
        if let Some(&value) = input.get(key) {
            out.insert(key, value);
        }
    }
    if let Some(&value) = input.get("run_in_background") {
        out.insert("background", value);
    }
    serde_json::to_string(&out).expect("raw JSON values")
}

fn simple(value: &Value, keys: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|m| m.keys().all(|k| keys.contains(&k.as_str())))
}

fn with_directory(input: &BTreeMap<String, &RawValue>) -> Option<Box<RawValue>> {
    let read = |key: &str| serde_json::from_str::<String>(input.get(key)?.get()).ok();
    let dir = read("workdir")
        .filter(|s| !s.is_empty())?
        .replace('\'', "'\"'\"'");
    let command = read("command")?;
    serde_json::value::to_raw_value(&format!("cd -- '{dir}' && {command}")).ok()
}
