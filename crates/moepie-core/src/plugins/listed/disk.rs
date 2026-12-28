//! The 0.1.x listing is a display cache. It is never an authority for the
//! current host's account bindings or an input to request authentication.
use super::rpc::{Account, Method, Model, Provider, Switch};
use crate::fs_store;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::{io, path::Path, time::SystemTime};

fn invalid() -> io::Error {
    io::Error::other("invalid plugin listing")
}

// Go omits optional zeroes and writes nil slices/maps as null. Keep the
// private wire schema strict and apply defaults only to the on-disk form.
fn fields<T: Serialize + Default>() -> io::Result<Map<String, Value>> {
    match serde_json::to_value(T::default())? {
        Value::Object(fields) => Ok(fields),
        _ => Err(invalid()),
    }
}
fn normalize<'a>(
    value: &'a mut Value,
    schema: &Map<String, Value>,
) -> io::Result<&'a mut Map<String, Value>> {
    let row = value.as_object_mut().ok_or_else(invalid)?;
    row.retain(|key, _| schema.contains_key(key));
    for (key, default) in schema {
        if row.get(key).is_none_or(Value::is_null) {
            row.insert(key.clone(), default.clone());
        }
    }
    Ok(row)
}
fn array<'a>(row: &'a mut Map<String, Value>, key: &str) -> io::Result<&'a mut Vec<Value>> {
    row.get_mut(key)
        .and_then(Value::as_array_mut)
        .ok_or_else(invalid)
}
fn public_url(value: &mut Value) {
    let safe = value
        .as_str()
        .and_then(|s| url::Url::parse(s).ok())
        .is_some_and(|u| {
            matches!(u.scheme(), "http" | "https")
                && u.username().is_empty()
                && u.password().is_none()
                && u.query().is_none()
                && u.fragment().is_none()
        });
    if !safe {
        *value = json!("");
    }
}

fn decode(bytes: &[u8]) -> io::Result<Vec<Provider>> {
    let mut entries: Vec<Value> = serde_json::from_slice(bytes)?;
    let (provider, account, method, option, model) = (
        fields::<Provider>()?,
        fields::<Account>()?,
        fields::<Method>()?,
        fields::<Switch>()?,
        fields::<Model>()?,
    );
    for entry in &mut entries {
        let row = normalize(entry, &provider)?;
        public_url(row.get_mut("api").ok_or_else(invalid)?);
        let icon = row.get_mut("icon").ok_or_else(invalid)?;
        if !icon.as_str().is_some_and(|s| s.starts_with("data:image/")) {
            public_url(icon);
        }
        for item in array(row, "accounts")? {
            normalize(item, &account)?.insert("binding".into(), json!(""));
        }
        for item in array(row, "methods")? {
            normalize(item, &method)?;
        }
        for item in array(row, "options")? {
            normalize(item, &option)?;
        }
        for item in array(row, "models")? {
            let image = item["imageSaid"] == true;
            let outputs = item["outputsSaid"] == true;
            normalize(item, &model)?;
            if !image {
                item["image"] = Value::Null;
            }
            if outputs && item["outputs"].is_null() {
                item["outputs"] = json!([]);
            }
            public_url(&mut item["url"]);
        }
    }
    let rows: Vec<Provider> = serde_json::from_value(Value::Array(entries))?;
    for p in &rows {
        if p.id.is_empty()
            || p.spec.is_empty()
            || p.models.iter().any(|m| m.id.is_empty())
            || p.accounts
                .iter()
                .any(|a| a.key.split('#').next() != Some(p.id.as_str()))
        {
            return Err(invalid());
        }
    }
    Ok(rows)
}

pub(super) fn read(file: &Path, after: Option<SystemTime>) -> Option<(SystemTime, Vec<Provider>)> {
    let stamp = std::fs::metadata(file).ok()?.modified().ok()?;
    if after.is_some_and(|old| old >= stamp) {
        return None;
    }
    let bytes = fs_store::read(file).ok()??;
    let rows = decode(&bytes).ok()?;
    Some((stamp, rows))
}

pub(super) fn encode(rows: &[Provider]) -> io::Result<Vec<u8>> {
    let mut output = Vec::with_capacity(rows.len());
    for p in rows {
        let mut item = serde_json::to_value(p)?;
        let first = p.accounts.first();
        item["signedIn"] = json!(first.is_some());
        item["accountId"] = json!(first.map_or("", |a| &a.account_id));
        item["authType"] = json!(first.map_or("", |a| &a.kind));
        let row = item.as_object_mut().ok_or_else(invalid)?;
        for a in array(row, "accounts")? {
            let fields = a.as_object_mut().ok_or_else(invalid)?;
            fields.remove("binding");
            fields.remove("public");
        }
        for model in array(row, "models")? {
            model["imageSaid"] = json!(!model["image"].is_null());
            if model["image"].is_null() {
                model["image"] = json!(false);
            }
            model["outputsSaid"] = json!(!model["outputs"].is_null());
        }
        output.push(item);
    }
    Ok(serde_json::to_vec(&output)?)
}

pub(super) fn save(file: &Path, rows: &[Provider]) -> io::Result<SystemTime> {
    fs_store::write_atomic(file, &encode(rows)?, fs_store::Access::Private)?;
    std::fs::metadata(file)?.modified()
}
