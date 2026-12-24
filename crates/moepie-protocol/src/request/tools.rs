use crate::{
    Protocol, array,
    ir::{Choice, Request, Tool, ToolAlias, ToolKind},
    string,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub(super) fn name(f: &Value, parent: &str) -> Option<String> {
    let name = f["name"].as_str().filter(|s| !s.is_empty())?;
    let ns = f["namespace"].as_str().unwrap_or(parent);
    if ns.is_empty() {
        return Some(name.into());
    }
    // 0.1.17 provider.FlatName uses the original pair for its stable suffix.
    let mut flat = format!("{ns}__{name}");
    if flat.len() > 64 {
        let hash = Sha256::new()
            .chain_update(ns)
            .chain_update([0])
            .chain_update(name)
            .finalize();
        flat.truncate(flat.floor_char_boundary(55));
        flat.push_str(&format!(
            "_{:02x}{:02x}{:02x}{:02x}",
            hash[0], hash[1], hash[2], hash[3]
        ));
    }
    Some(flat)
}

fn custom_tool(f: &Value, name: String) -> Tool {
    let mut description = string(&f["description"]).trim().to_owned();
    if !description.is_empty() {
        description.push_str("\n\n");
    }
    description.push_str("Put the tool's whole free-form input, as it is to be run, in the `input` string. It is passed on as written.");
    let format = &f["format"];
    let grammar = string(&format["definition"]).trim();
    if format["type"] == "grammar" && !grammar.is_empty() {
        let syntax = format["syntax"].as_str().unwrap_or("the");
        description.push_str(&format!(
            "\n\nThe input follows this {syntax} grammar\n{grammar}"
        ));
    }
    Tool {
        name,
        description,
        schema: Some(
            json!({"type":"object","properties":{"input":{"type":"string"}},"required":["input"],"additionalProperties":false}),
        ),
        strict: None,
        cache: super::cache(f),
    }
}

// Chat nests both the definition and the chosen name under their kind.
// Responses and some Chat providers put the same fields at the top level.
pub(super) fn definition(tool: &Value) -> &Value {
    if tool["type"] == "custom" && tool["custom"].is_object() {
        &tool["custom"]
    } else if tool["function"].is_object() {
        &tool["function"]
    } else {
        tool
    }
}

// The client has already performed these lookups. Give Chat ordinary
// call/result pairs and offer the discovered functions on the next turn.
pub(super) fn search_history(v: &mut Value) -> Option<()> {
    let Some(input) = v.get_mut("input").and_then(Value::as_array_mut) else {
        return Some(());
    };
    let mut found = Vec::new();
    for item in input {
        match string(&item["type"]) {
            "tool_search_call" => {
                item["type"] = "function_call".into();
                item["name"] = "tool_search".into();
            }
            "tool_search_output" => {
                let mut names = Vec::new();
                for tool in array(&item["tools"]) {
                    if tool["type"] == "function" {
                        names.push(name(tool, "")?);
                    } else if tool["type"] == "namespace" {
                        for def in array(&tool["tools"])
                            .iter()
                            .filter(|d| d["type"] == "function")
                        {
                            names.push(name(def, tool["name"].as_str()?)?);
                        }
                    }
                }
                item["type"] = "function_call_output".into();
                item["output"] = if names.is_empty() {
                    "No tools matched the search.".into()
                } else {
                    format!(
                        "These tools are now available to call: {}",
                        names.join(", ")
                    )
                    .into()
                };
                if let Some(more) = item["tools"].as_array_mut() {
                    found.append(more);
                }
            }
            _ => {}
        }
    }
    if !found.is_empty() {
        if v["tools"].is_null() {
            v["tools"] = json!([]);
        }
        v["tools"].as_array_mut()?.append(&mut found);
    }
    Some(())
}

// A tool can be declared partway through the history. The first definition
// wins, including an earlier declaration at the top level of the request.
pub(crate) fn lift(v: &mut Value, source: Protocol) -> Option<bool> {
    let chat = source == Protocol::Chat;
    let field = if chat { "messages" } else { "input" };
    let embedded = |item: &Value| {
        if chat {
            item["tools"].is_array()
        } else {
            item["type"] == "additional_tools"
        }
    };
    if !array(&v[field]).iter().any(embedded) {
        return Some(false);
    }
    let mut tools = if v["tools"].is_null() {
        Vec::new()
    } else {
        std::mem::take(v["tools"].as_array_mut()?)
    };
    let key = |tool: &Value| {
        definition(tool)["name"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| format!("#{}", string(&tool["type"])))
    };
    let mut seen: HashSet<_> = tools.iter().map(key).collect();
    let mut add = |def: Value| {
        // Responses namespaces can recur with different members. Deduplicate
        // after expanding them below, not by the namespace alone.
        if def.is_object() && (!chat || seen.insert(key(&def))) {
            tools.push(def);
        }
    };
    v[field].as_array_mut()?.retain_mut(|item| {
        if !chat && item["namespace"] == "functions" {
            item.as_object_mut().unwrap().remove("namespace");
        }
        if !embedded(item) {
            return true;
        }
        let Some(Value::Array(more)) = item.as_object_mut().and_then(|map| map.remove("tools"))
        else {
            return true;
        };
        for mut tool in more {
            if !chat && tool["type"] == "namespace" && tool["name"] == "functions" {
                if let Some(group) = tool["tools"].as_array_mut() {
                    group.drain(..).for_each(&mut add);
                }
            } else {
                add(tool);
            }
        }
        chat && !(matches!(string(&item["role"]), "system" | "developer")
            && (item["content"].is_null()
                || item["content"] == ""
                || item["content"].as_array().is_some_and(Vec::is_empty)))
    });
    v["tools"] = Value::Array(tools);
    Some(true)
}

pub(super) fn parse(req: &mut Request, v: &Value, source: Protocol) -> Option<()> {
    if !v["tools"].is_null() && !v["tools"].is_array() {
        return None;
    }
    let mut offered = HashSet::new();
    for tool in array(&v["tools"]) {
        let (parent, definitions) = if tool["type"] == "namespace" {
            (tool["name"].as_str()?, array(&tool["tools"]))
        } else {
            ("", std::slice::from_ref(tool))
        };
        for def in definitions {
            if crate::gemini::native_tool(req, def, false) {
                continue;
            }
            let kind = match string(&def["type"]) {
                "" | "function" => ToolKind::Function,
                "custom" => ToolKind::Custom,
                "tool_search" if def["execution"] == "client" => ToolKind::ClientSearch,
                _ => continue,
            };
            let f = definition(def);
            let (flat, original) = if kind == ToolKind::ClientSearch {
                ("tool_search".to_owned(), "tool_search")
            } else {
                (name(f, parent)?, f["name"].as_str()?)
            };
            if !offered.insert(flat.clone()) {
                continue;
            }
            let namespace = f["namespace"].as_str().unwrap_or(parent);
            // Flat Chat declarations historically receive a function call.
            // Only nested Chat custom tools need their free-form input back.
            let flat_chat_custom =
                source == Protocol::Chat && kind == ToolKind::Custom && !def["custom"].is_object();
            if !flat_chat_custom && (kind != ToolKind::Function || !namespace.is_empty()) {
                let alias = ToolAlias {
                    namespace: namespace.into(),
                    name: original.into(),
                    kind,
                };
                req.aliases.insert(flat.clone(), alias);
            }
            if kind == ToolKind::Custom {
                req.tools.push(custom_tool(f, flat));
                continue;
            }
            req.tools.push(Tool {
                name: flat,
                description: string(&f["description"]).into(),
                schema: f
                    .get("parameters")
                    .or_else(|| f.get("input_schema"))
                    .or_else(|| f.get("inputSchema"))
                    .cloned(),
                strict: f["strict"].as_bool(),
                cache: super::cache(def),
            });
        }
    }
    let choice = &v["tool_choice"];
    let mode = match string(&choice["type"]) {
        "allowed_tools" => {
            let allowed: HashSet<_> = choice["tools"]
                .as_array()?
                .iter()
                .filter(|t| matches!(string(&t["type"]), "function" | "custom"))
                .filter_map(|t| name(definition(t), ""))
                .collect();
            req.tools.retain(|t| allowed.contains(&t.name));
            req.aliases.retain(|name, _| allowed.contains(name));
            match choice["mode"].as_str()? {
                s @ ("auto" | "required") => s,
                _ => return None,
            }
        }
        "function" | "custom" => {
            req.choice = Some(Choice::Named(name(definition(choice), "")?));
            return Some(());
        }
        _ => string(choice),
    };
    req.choice = match mode {
        "auto" => Some(Choice::Auto),
        "none" => Some(Choice::None),
        "required" => Some(Choice::Required),
        _ => None,
    };
    Some(())
}

pub(super) fn write(req: &Request, dest: Protocol, out: &mut Value) {
    let chat = dest == Protocol::Chat;
    if !req.tools.is_empty() {
        out["tools"] = Value::Array(
            req.tools
                .iter()
                .map(|t| {
                    let mut f = json!({"name":t.name,"description":t.description});
                    if let Some(schema) = &t.schema {
                        f["parameters"] = schema.clone();
                    }
                    if let Some(strict) = t.strict {
                        f["strict"] = strict.into();
                    }
                    if chat {
                        json!({"type":"function", "function":f})
                    } else {
                        f["type"] = "function".into();
                        f["strict"] = t.strict.unwrap_or(false).into();
                        f
                    }
                })
                .collect(),
        );
        if let Some(parallel) = req.parallel {
            out["parallel_tool_calls"] = parallel.into();
        }
    }
    if let Some(choice) = &req.choice
        && !req.tools.is_empty()
    {
        out["tool_choice"] = match choice {
            Choice::Named(name) if chat => json!({"type":"function","function":{"name":name}}),
            Choice::Named(name) => json!({"type":"function","name":name}),
            Choice::Auto => "auto".into(),
            Choice::None => "none".into(),
            Choice::Required => "required".into(),
        };
    }
}
