//! Project a legacy file through the same validation as an ordinary 4a edit.
use super::{Error, Result, locate::exists};
use crate::providers::{ProviderSet, ProviderSettings};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

type Raw = Box<RawValue>;
type Fields = BTreeMap<String, Raw>;
pub(super) type Links = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Default, Deserialize)]
#[serde(default)]
struct File {
    providers: Option<Vec<Raw>>,
    order: Option<Vec<String>>,
    deleted: Option<Raw>,
}
#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settings {
    usage_cleared: Option<Vec<Clear>>,
    port: Option<i64>,
    lang: Option<String>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
pub(super) struct Clear {
    pub provider: String,
    pub model: String,
    pub at: i64,
}

pub(super) struct Converted {
    pub bytes: Vec<u8>,
    pub links: Links,
    pub attribution: super::Attribution,
    pub metadata: Vec<u8>,
    pub disabled: Vec<(usize, Raw)>,
    pub notes: Vec<String>,
    pub clears: Vec<Clear>,
    pub providers: usize,
    pub keys: usize,
}

fn read<T: serde::de::DeserializeOwned + Default>(
    root: &Path,
    name: &str,
    notes: &mut Vec<String>,
) -> Result<T> {
    let file = root.join(name);
    let backup = root.join(format!("{name}.bak"));
    if !exists(&file)? && !exists(&backup)? {
        return Ok(T::default());
    }
    for path in [&file, &backup] {
        if let Ok(bytes) = fs::read(path) {
            let data = bytes
                .strip_prefix(b"\xef\xbb\xbf")
                .unwrap_or(&bytes)
                .trim_ascii();
            let valid = if name == "caller-keys.json" {
                data.starts_with(b"[") || data == b"null"
            } else {
                data.starts_with(b"{")
            };
            if valid && let Ok(v) = serde_json::from_slice(data) {
                if path == &backup {
                    notes.push(format!("Using {name}.bak. Original left in place."));
                }
                return Ok(v);
            }
        }
    }
    Err(Error::Config)
}

pub(super) fn convert(root: &Path) -> Result<Converted> {
    let mut notes = Vec::new();
    let file: File = read(root, "providers.json", &mut notes)?;
    let settings: Settings = read(root, "settings.json", &mut notes)?;
    let mut clears = settings.usage_cleared.unwrap_or_default();
    clears.retain(|mark| mark.at > 0);
    if clears.iter().any(|mark| {
        (!mark.provider.trim().is_empty() && mark.model.trim().is_empty())
            || jiff::Timestamp::from_millisecond(mark.at).is_err()
    }) {
        return Err(Error::Config);
    }
    let _: Option<Vec<Fields>> = read(root, "caller-keys.json", &mut notes)?;
    let mut set = ProviderSet {
        version: ProviderSet::VERSION,
        providers: vec![],
    };
    let mut links = Links::new();
    let mut disabled = Vec::new();
    let mut used = BTreeSet::new();
    for (index, raw) in file.providers.unwrap_or_default().into_iter().enumerate() {
        let parsed = serde_json::from_str::<Value>(raw.get()).map_err(|_| Error::Config)?;
        let id = parsed["id"].as_str().unwrap_or_default();
        if let Some((provider, map, ignored)) = convert_one(&raw, &parsed)
            && used.insert(provider.id.clone())
        {
            if ignored {
                notes.push(format!(
                    "Provider #{index}: dropped Vertex API keys (project credentials only)."
                ));
            }
            links.insert(provider.id.clone(), map);
            set.providers.push(provider);
        } else {
            // Never use a label, URL, key fingerprint or an input field name in diagnostics.
            let why = if unsafe_address(&parsed) {
                "unsafe address"
            } else {
                "invalid protocol, credential, duplicate ID or configuration"
            };
            notes.push(format!(
                "Provider #{index} disabled ({why}). Private original in disabled/{index}.json."
            ));
            let mut draft = ProviderSettings::new(id);
            draft.enabled = false;
            draft.account_only = true;
            if validate(&draft).is_some() && used.insert(id.into()) {
                set.providers.push(draft);
            }
            disabled.push((index, raw));
        }
    }
    let bytes = serde_json::to_vec(&set).map_err(|_| Error::Config)?;
    ProviderSet::parse(&bytes).map_err(|_| Error::Config)?;
    #[derive(serde::Serialize)]
    struct History {
        order: Option<Vec<String>>,
        deleted: Option<Raw>,
    }
    let attribution = super::Attribution::build(&set, file.deleted.as_deref())?;
    let metadata = serde_json::to_vec(&History {
        order: file.order,
        deleted: file.deleted,
    })
    .map_err(|_| Error::Config)?;
    Ok(Converted {
        bytes,
        links,
        attribution,
        metadata,
        disabled,
        notes,
        clears,
        providers: set.providers.len(),
        keys: set.providers.iter().map(|p| p.keys.len()).sum(),
    })
}

fn unsafe_address(p: &Value) -> bool {
    [
        "chat",
        "anthropic",
        "gemini",
        "responses",
        "decide",
        "modelsURL",
        "balanceURL",
        "proxy",
    ]
    .iter()
    .any(|field| {
        p[*field]
            .as_str()
            .is_some_and(|s| s.contains('?') || s.to_ascii_lowercase().contains("{workspaceid}"))
    })
}

fn validate(p: &ProviderSettings) -> Option<ProviderSettings> {
    let bytes = serde_json::to_vec(&ProviderSet {
        version: ProviderSet::VERSION,
        providers: vec![p.clone()],
    })
    .ok()?;
    ProviderSet::parse(&bytes).ok()?.providers.pop()
}

fn project(p: &Value, fields: &str) -> Value {
    Value::Object(
        fields
            .split_whitespace()
            .filter_map(|field| {
                let v = &p[field];
                (!v.is_null() && v != "").then(|| (field.to_owned(), v.clone()))
            })
            .collect(),
    )
}

fn convert_one(
    raw: &RawValue,
    p: &Value,
) -> Option<(ProviderSettings, BTreeMap<String, String>, bool)> {
    if unsafe_address(p)
        || p.get("protocol").is_some_and(|v| {
            !matches!(
                v.as_str(),
                Some("" | "chat" | "responses" | "anthropic" | "gemini")
            ) && !v.is_null()
        })
    {
        return None;
    }
    let mut doc = project(
        p,
        "id preset decide baseAPI proxy authHeader headers models",
    );
    doc["name"] = p
        .get("name")
        .filter(|v| !v.is_null())
        .unwrap_or(&p["id"])
        .clone();
    if doc["models"].is_null() {
        doc["models"] = json!([]);
    }
    doc["enabled"] = json!(!optional_off(p)?);
    doc["endpoints"] = project(p, "chat responses anthropic gemini");
    let vertex = p["preset"] == "google-vertex";
    doc["accountOnly"] = json!(!vertex && doc["endpoints"] == json!({}) && doc["decide"].is_null());
    let mut options = project(p, "passUserAgent nativeCompaction pinUpstream");
    for field in ["firstToken", "patience"] {
        if !p[field].is_null() {
            options[format!("{field}Seconds")] = p[field].clone();
        }
    }
    doc["options"] = options;
    let mut map = BTreeMap::new();
    let mut input = Vec::new();
    if !p["key"].is_null() && p["key"] != "" {
        input.push(json!({"key":p["key"],"name":p["keyName"],"weight":p["keyWeight"],"protocol":p["keyProtocol"],"plan":p["keyPlan"]}));
    }
    if !p["keys"].is_null() {
        input.extend(
            p["keys"]
                .as_array()?
                .iter()
                .filter(|v| !v.is_null())
                .cloned(),
        );
    }
    let ignored = vertex && !input.is_empty();
    if !vertex {
        let mut keys = Vec::new();
        for k in input {
            let secret = k["key"].as_str()?;
            if secret.is_empty() {
                continue;
            }
            let fingerprint = format!("{:x}", Sha256::digest(secret.as_bytes()))[..10].to_owned();
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce).ok()?;
            let id = format!("{:032x}", u128::from_le_bytes(nonce));
            if map.insert(fingerprint.clone(), id.clone()).is_some() {
                return None;
            }
            let mut key = project(&k, "offUntil protocol weight plan");
            key["id"] = json!(id);
            key["label"] = k["name"].clone();
            key["secret"] = json!(secret);
            key["enabled"] = json!(!optional_off(&k)?);
            for (from, to) in [
                ("accountModels", "models"),
                ("accountProxies", "proxy"),
                ("accountConcurrency", "maxConcurrency"),
            ] {
                if let Some(val) = p[from].get(&fingerprint) {
                    key[to] = if val.is_null() && to == "models" {
                        json!([])
                    } else {
                        val.clone()
                    };
                }
            }
            keys.push(key);
        }
        doc["keys"] = Value::Array(keys);
    }
    let mut out: ProviderSettings = serde_json::from_slice(&serde_json::to_vec(&doc).ok()?).ok()?;
    let mut fields: Fields = serde_json::from_str(raw.get()).ok()?;
    if let Some(extra) = fields.remove("extraBody").filter(|r| r.get() != "null") {
        out.extra_body = serde_json::from_str(extra.get()).ok()?;
    }
    for (dest, names) in [
        (
            &mut out.discovery,
            "vertex modelsURL noModels bestInFamily pickedFrom delisted refreshEvery autoInclude unlisted hiddenDrawers contexts family catalog",
        ),
        (
            &mut out.routing,
            "fallback routing sink affinity maxConcurrency maxAccounts queueLimit queueWait maxRPM quotaRest quotaResetAt restCap limitRestOff",
        ),
        (
            &mut out.billing,
            "priceRate countFree rateWindows budgets accountCaps accountWindowCaps capStop capCareful",
        ),
        (
            &mut out.accounts,
            "accessKeyID secretAccessKey balanceURL balancePath balanceMethod balanceToken zhipuTeam accountNames accountWeights accountModes keepLogin keepLoginAs switchOnly defaultMode hidden quiet tucked",
        ),
        (
            &mut out.transport,
            "searches codexAsSent promptAsWritten additionalTools additionalToolsOff unredacted insecureTLS",
        ),
        (
            &mut out.display,
            "icon iconFrom website keysUrl thisDevice syncLocal",
        ),
        (&mut out.history, "was gave"),
    ] {
        for field in names.split_whitespace() {
            if let Some(v) = fields.remove(field).filter(|r| r.get() != "null") {
                dest.insert(field.into(), v);
            }
        }
    }
    for field in ["accountModels", "accountProxies", "accountConcurrency"] {
        if let Some(v) = fields.remove(field).filter(|r| r.get() != "null") {
            let mut entries: Fields = serde_json::from_str(v.get()).ok()?;
            entries.retain(|id, _| !map.contains_key(id));
            if !entries.is_empty() {
                out.accounts.insert(
                    field.into(),
                    serde_json::value::to_raw_value(&entries).ok()?,
                );
            }
        }
    }
    let out = validate(&out)?;
    // Broken rename metadata belongs to this provider only.
    super::Attribution::build(
        &ProviderSet {
            version: ProviderSet::VERSION,
            providers: vec![out.clone()],
        },
        None,
    )
    .ok()?;
    Some((out, map, ignored))
}
fn optional_off(p: &Value) -> Option<bool> {
    if p["off"].is_null() {
        Some(false)
    } else {
        p["off"].as_bool()
    }
}
