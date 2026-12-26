use super::{duration, invalid, providers::error, secret, tokens};
use moepie_core::{
    providers::{JsonFields, ProviderSettings as Provider, presets},
    routes::Strategy,
};
use serde_json::{Value, json};
use std::io;

pub(super) fn put(map: &mut JsonFields, k: &str, v: Value) -> io::Result<()> {
    map.insert(
        k.into(),
        serde_json::value::to_raw_value(&v).map_err(|_| invalid())?,
    );
    Ok(())
}
pub(super) fn get(map: &JsonFields, k: &str) -> Option<Value> {
    serde_json::from_str(map.get(k)?.get()).ok()
}
pub(super) fn key(p: &mut Provider, raw: &str) -> io::Result<()> {
    if p.is_vertex() {
        return Err(crate::failure(
            1,
            "Vertex AI uses Google credentials. Use project= and credentials= to configure it.",
        ));
    }
    if p.account_only {
        return Err(invalid());
    }
    let value = secret(raw)?;
    if let Some(id) = p.keys.first().map(|k| k.id.clone()) {
        p.replace_key(&id, &value).map_err(error)?;
    } else {
        p.add_key(&value, None).map_err(error)?;
    }
    Ok(())
}
pub(super) fn routing(v: &str) -> io::Result<String> {
    if v.contains('/') && moepie_core::routes::groups::valid_routing(v.trim()) {
        return Ok(v.trim().into());
    }
    let value = v.trim().to_ascii_lowercase();
    Ok(match value.as_str() {
        "smart" | "default" | "auto" => "",
        "ordered" | "in-order" => "order",
        "in-turn" | "round-robin" => "rotate",
        "least-used" => "usage",
        "weekly-pace" => "pace",
        "weighted" | "by-weight" | "weighted-round-robin" | "wrr" => "weight",
        "free-first" | "freest" | "no-cost" => "free",
        "fastest" | "speed" | "speed-first" => "fast",
        "until-used-up" | "use-up" | "sticky" => "drain",
        "cheapest" | "cheapest-first" | "price" | "cost" => "cheap",
        "manual" | "pick" | "picked" | "pinned" => "manual",
        v if Strategy::builtin(v).is_some() => v,
        _ => return Err(invalid()),
    }
    .into())
}
fn flag(v: &str, yes: &[&str], no: &[&str]) -> io::Result<bool> {
    let s = v.to_ascii_lowercase();
    match s.as_str() {
        "yes" => Ok(true),
        "no" => Ok(false),
        s if yes.contains(&s) => Ok(true),
        s if no.contains(&s) => Ok(false),
        _ => Err(invalid()),
    }
}
fn patience(v: &str) -> io::Result<i32> {
    match v.trim().to_lowercase().as_str() {
        "off" | "no" | "none" | "0" => Ok(-1),
        "default" | "" => Ok(0),
        s => {
            let n = match s.parse::<u32>() {
                Ok(n) => n,
                Err(_) => duration(s)?.as_secs_f64().ceil() as u32,
            };
            if n > 240 {
                return Err(invalid());
            }
            Ok(if n == 0 { -1 } else { n as i32 })
        }
    }
}
fn option(p: &mut Provider, k: &str, v: &str) -> io::Result<()> {
    let simple = || flag(v, &["on"], &["off"]);
    match k {
        "codex" | "prompt" => {
            let on = if k == "prompt" && v.eq_ignore_ascii_case("as-written") {
                true
            } else {
                flag(v, &["on", "as-sent"], &["off", "default"])?
            };
            put(
                &mut p.transport,
                if k == "prompt" {
                    "promptAsWritten"
                } else {
                    "codexAsSent"
                },
                json!(on),
            )?;
        }
        "additional-tools" => {
            let state = if v.eq_ignore_ascii_case("default") {
                None
            } else {
                Some(simple()?)
            };
            put(
                &mut p.transport,
                "additionalTools",
                json!(state == Some(true)),
            )?;
            put(
                &mut p.transport,
                "additionalToolsOff",
                json!(state == Some(false)),
            )?;
        }
        "patience" => p.options.patience_seconds = patience(v)?,
        "user-agent" | "ua" => {
            p.options.pass_user_agent =
                flag(v, &["agent", "pass", "on"], &["magpie", "default", "off"])?;
            if p.options.pass_user_agent && p.account_only {
                return Err(invalid());
            }
        }
        "compaction" => {
            p.options.native_compaction = flag(v, &["native", "on"], &["magpie", "default", "off"])?
        }
        "free" => put(&mut p.billing, "countFree", json!(simple()?))?,
        "search" | "unmasked" if matches!(v, "yes" | "no") => put(
            &mut p.transport,
            if k == "search" {
                "searches"
            } else {
                "unredacted"
            },
            json!(v == "yes"),
        )?,
        "routing" | "strategy" => {
            let strategy = routing(v)?;
            if matches!(strategy.as_str(), "cheap" | "manual") {
                return Err(invalid());
            }
            put(&mut p.routing, "routing", strategy.into())?;
        }
        _ => return Err(invalid()),
    }
    Ok(())
}
fn metadata(p: &mut Provider, k: &str, v: &str) -> io::Result<()> {
    let (name, value) = match k {
        "catalog" => return put(&mut p.discovery, "catalog", json!(v)),
        "models.url" => return put(&mut p.discovery, "modelsURL", json!(v)),
        "family" | "tag" => return put(&mut p.discovery, "family", json!(v.trim())),
        "website" => return put(&mut p.display, k, json!(v)),
        "keys" => return put(&mut p.display, "keysUrl", json!(v)),
        "balance" => ("balanceURL", v.to_owned()),
        "balance.path" => ("balancePath", v.to_owned()),
        "balance.method" => (
            "balanceMethod",
            match v.trim().to_ascii_uppercase().as_str() {
                "" | "GET" => String::new(),
                "POST" => "POST".into(),
                _ => return Err(invalid()),
            },
        ),
        "balance.token" => ("balanceToken", secret(v)?),
        "access.key" => ("accessKeyID", secret(v)?),
        "access.secret" => ("secretAccessKey", secret(v)?),
        _ => return option(p, k, v),
    };
    put(&mut p.accounts, name, json!(value))
}
fn context(p: &mut Provider, id: &str, v: &str) -> io::Result<()> {
    let mut map = get(&p.discovery, "contexts").unwrap_or_else(|| json!({}));
    let obj = map.as_object_mut().ok_or_else(invalid)?;
    let n = if v.trim().is_empty() {
        0
    } else {
        u32::try_from(tokens(v)?).map_err(|_| invalid())?
    };
    if n == 0 {
        obj.remove(id);
    } else {
        obj.insert(id.into(), json!(n));
    }
    put(&mut p.discovery, "contexts", map)
}
fn vertex(p: &mut Provider, k: &str, v: &str) -> io::Result<()> {
    if !p.is_vertex() {
        return Err(invalid());
    }
    let mut doc = get(&p.discovery, "vertex").unwrap_or_else(|| json!({}));
    let v = v.trim();
    doc[k] = if k == "credentials" && !v.is_empty() && !v.starts_with('~') {
        json!(std::path::absolute(v).map_err(|_| invalid())?)
    } else {
        json!(v)
    };
    put(&mut p.discovery, "vertex", doc)
}
fn endpoint(p: &mut Provider, k: &str, v: &str) -> io::Result<()> {
    if p.is_vertex() {
        return Err(invalid());
    }
    let value = (!v.is_empty()).then(|| v.to_owned());
    match k {
        "url" | "chat" | "openai" => p.endpoints.chat = value,
        "responses" => p.endpoints.responses = value,
        "anthropic" => p.endpoints.anthropic = value,
        "gemini" => p.endpoints.gemini = value,
        "decide" => p.decide = value,
        "address" if v.trim().is_empty() => {
            let local = presets()
                .get(p.preset.as_deref().ok_or_else(invalid)?)
                .ok_or_else(invalid)?
                .at_address("")
                .map_err(error)?;
            p.endpoints = local.endpoints;
            p.decide = local.decide;
        }
        "address"
            if p.endpoints.chat.is_none()
                && p.endpoints.responses.is_none()
                && p.endpoints.anthropic.is_none()
                && p.decide.is_none() =>
        {
            return Err(invalid());
        }
        "address" => p.at_address(v).map_err(error)?,
        "region" | "plan" => {
            let row = Provider::from_preset(
                p.preset.as_deref().ok_or_else(invalid)?,
                Some(&v.to_lowercase()),
            )
            .map_err(error)?;
            p.endpoints = row.endpoints;
            p.decide = row.decide;
            if let Some(value) = get(&row.display, "keysUrl") {
                put(&mut p.display, "keysUrl", value)?;
            }
        }
        _ => return Err(invalid()),
    }
    Ok(())
}
pub(super) fn apply<'a>(p: &mut Provider, args: &'a [String]) -> io::Result<Option<&'a str>> {
    let mut icon = None;
    let mut workspace = "";
    for word in args {
        let (field, v) = word.split_once('=').ok_or_else(invalid)?;
        match field.to_ascii_lowercase().as_str() {
            "id" => p.id = v.trim().to_lowercase(),
            "name" => p.name = v.into(),
            "icon" => icon = Some(v),
            "key" => key(p, v)?,
            "url" | "chat" | "openai" | "responses" | "anthropic" | "gemini" | "decide"
            | "address" | "plan" | "region" => endpoint(p, &field.to_ascii_lowercase(), v)?,
            "workspace" => workspace = v.trim(),
            k @ ("project" | "location" | "credentials" | "impersonate") => vertex(p, k, v)?,
            "models" => {
                p.models = v
                    .split([',', ' '])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            }
            "context" => context(p, "*", v)?,
            k if k.starts_with("context.") && k.len() > 8 => context(p, &field[8..], v)?,
            k if k.starts_with("header.") && k.len() > 7 => {
                let name = &field[7..];
                p.headers.retain(|h, _| !h.eq_ignore_ascii_case(name));
                if !v.trim().is_empty() {
                    p.headers.insert(name.into(), v.into());
                }
            }
            k => metadata(p, k, v)?,
        }
    }
    if p.options.native_compaction && p.endpoints.responses.is_none() && !p.account_only {
        return Err(invalid());
    }
    if !workspace.is_empty() {
        let base = p
            .decide
            .as_ref()
            .filter(|s| s.contains("{WorkspaceId}"))
            .ok_or_else(invalid)?;
        p.decide = Some(base.replace("{WorkspaceId}", workspace));
    }
    Ok(icon)
}
