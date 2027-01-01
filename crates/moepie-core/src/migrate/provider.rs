//! Project a legacy file through the same validation as an ordinary 4a edit.
use super::{Error, Result, attribution::subscriptions, locate::exists};
use crate::providers::{Protocol, ProviderError, ProviderKey, ProviderSet, ProviderSettings};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

type Raw = Box<RawValue>;
type Fields = BTreeMap<String, Raw>;
pub(super) type Links = BTreeMap<String, BTreeMap<String, String>>;

// Decode the envelope before serde can overwrite an earlier guard. Preserve
// the exact raw bytes of nested records for per-entry quarantine.
pub(super) struct Object(Fields);
impl<'de> Deserialize<'de> for Object {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Object;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a legacy object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Object, A::Error> {
                let mut fields = Fields::new();
                while let Some((key, raw)) = map.next_entry::<String, Raw>()? {
                    // Go also folds long s and Kelvin sign onto ASCII.
                    let name = key.to_lowercase().replace('ſ', "s");
                    if fields.insert(name, raw).is_some() {
                        return Err(serde::de::Error::custom("duplicate legacy field"));
                    }
                }
                Ok(Object(fields))
            }
        }
        d.deserialize_map(Visitor)
    }
}
impl Object {
    pub(super) fn get<T: serde::de::DeserializeOwned>(
        &self,
        name: &str,
    ) -> serde_json::Result<Option<T>> {
        self.0
            .get(&name.to_ascii_lowercase())
            .filter(|v| v.get() != "null")
            .map(|v| serde_json::from_str(v.get()))
            .transpose()
    }
}

#[derive(Default, Deserialize)]
#[serde(try_from = "Object")]
pub(super) struct File {
    providers: Option<Vec<Raw>>,
    pub(super) groups: Option<Vec<Raw>>,
    pub(super) group_order: Option<Vec<String>>,
    pub(super) auto_group_skip: Option<Vec<String>>,
    pub(super) no_auto_groups: Option<bool>,
    order: Option<Vec<String>>,
    deleted: Option<Raw>,
}
impl TryFrom<Object> for File {
    type Error = serde_json::Error;
    fn try_from(doc: Object) -> serde_json::Result<Self> {
        Ok(Self {
            providers: doc.get("providers")?,
            groups: doc.get("groups")?,
            group_order: doc.get("groupOrder")?,
            auto_group_skip: doc.get("autoGroupSkip")?,
            no_auto_groups: doc.get("noAutoGroups")?,
            order: doc.get("order")?,
            deleted: doc.get("deleted")?,
        })
    }
}
pub(super) struct Clear {
    pub provider: String,
    pub model: String,
    pub at: jiff::Timestamp,
}

impl Clear {
    // A provider-only mark never hides a call in 0.1.17. Decode each row
    // independently so a bad mark cannot replace the user's current settings.
    fn parse(raw: &RawValue) -> Option<Self> {
        let row: Object = serde_json::from_str(raw.get()).ok()?;
        let provider: String = row.get("provider").ok()?.unwrap_or_default();
        let model: String = row.get("model").ok()?.unwrap_or_default();
        let ms = row.get("at").ok()??;
        if ms <= 0 || (!provider.trim().is_empty() && model.trim().is_empty()) {
            return None;
        }
        Some(Self {
            provider,
            model,
            at: jiff::Timestamp::from_millisecond(ms).ok()?,
        })
    }
}

pub(super) struct Converted {
    pub bytes: Vec<u8>,
    pub links: Links,
    pub paused: BTreeMap<String, Vec<ProviderKey>>,
    pub attribution: super::Attribution,
    pub metadata: Vec<u8>,
    pub disabled: Vec<(usize, Raw)>,
    pub notes: Vec<String>,
    pub clears: Vec<Clear>,
    pub providers: usize,
    pub keys: usize,
}

pub(super) fn read<T: serde::de::DeserializeOwned + Default>(
    root: &Path,
    name: &'static str,
    notes: &mut Vec<String>,
) -> Result<T> {
    let file = root.join(name);
    let backup = root.join(format!("{name}.bak"));
    // 0.1.x replaces these files whole. One that is gone was removed on
    // purpose, so a backup must not bring its contents back.
    if !exists(&file)? {
        return Ok(T::default());
    }
    for path in [&file, &backup] {
        if !exists(path)? {
            continue;
        }
        // Failing to read is not damage. Never fall back to older data for it.
        let bytes = fs::read(path)?;
        let data = bytes
            .strip_prefix(b"\xef\xbb\xbf")
            .unwrap_or(&bytes)
            .trim_ascii();
        let valid = if matches!(name, "caller-keys.json" | "oidc-rules.json") {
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
    Err(Error::Config(name))
}

const KIRO_ROUTE: [&str; 6] = [
    "chat",
    "responses",
    "anthropic",
    "gemini",
    "decide",
    "preset",
];

fn normalized(raw: &RawValue) -> Result<Value> {
    let broken = |_| Error::Config("providers.json");
    let mut provider: Value = serde_json::from_str(raw.get()).map_err(broken)?;
    if let Some(fields) = provider.as_object_mut()
        && fields.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case("id")
                && value
                    .as_str()
                    .is_some_and(|id| id.trim().eq_ignore_ascii_case("kiro"))
        })
    {
        // Go accepted these keys in any case. Classify the subscription and
        // its custom endpoints from the same values in both migration steps.
        let record: Object = serde_json::from_str(raw.get()).map_err(broken)?;
        for key in ["id", "key", "keys", "name", "off"]
            .into_iter()
            .chain(KIRO_ROUTE)
        {
            if let Some(value) = record.get::<Value>(key).map_err(broken)? {
                fields.insert(key.into(), value);
            }
        }
    }
    clean(&mut provider);
    Ok(provider)
}

fn kiro_subscription_key(p: &Value) -> Option<&str> {
    let key = p["key"].as_str()?;
    (p["id"] == "kiro"
        && !key.is_empty()
        && KIRO_ROUTE.into_iter().all(|k| p[k].is_null() || p[k] == ""))
    .then_some(key)
}

pub(super) fn retired_kiro_key(root: &Path, notes: &mut Vec<String>) -> Result<Option<String>> {
    let file: File = read(root, "providers.json", notes)?;
    for raw in file.providers.into_iter().flatten() {
        let provider = normalized(&raw)?;
        if provider["id"] == "kiro" {
            return Ok(kiro_subscription_key(&provider).map(str::to_owned));
        }
    }
    Ok(None)
}

pub(super) fn convert(root: &Path) -> Result<Converted> {
    let mut notes = Vec::new();
    let file: File = read(root, "providers.json", &mut notes)?;
    let settings: super::policy::Settings = read(root, "settings.json", &mut notes)?;
    let mut clears = Vec::new();
    for (index, raw) in settings.usage_cleared.iter().enumerate() {
        if let Some(mark) = Clear::parse(raw) {
            clears.push(mark);
        } else {
            notes.push(format!(
                "usageCleared #{index} skipped (invalid model or timestamp)."
            ));
        }
    }
    let _: Option<Vec<Raw>> = read(root, "caller-keys.json", &mut notes)?;
    let mut set = ProviderSet {
        version: ProviderSet::VERSION,
        providers: vec![],
    };
    let mut links = Links::new();
    let mut paused = BTreeMap::new();
    let mut disabled = Vec::new();
    let mut used = BTreeSet::new();
    let mut own = BTreeSet::new();
    for (index, raw) in file.providers.unwrap_or_default().into_iter().enumerate() {
        let mut parsed = normalized(&raw)?;
        // The retired Kiro adapter used this key as a subscription seat.
        // Its original provider record remains in the 0.1.x generation.
        if kiro_subscription_key(&parsed).is_some() {
            parsed["key"] = Value::Null;
        }
        let id = parsed["id"].as_str().unwrap_or_default();
        if has_address(&parsed) {
            own.insert(id.to_owned());
        }
        if let Some(one) = convert_one(&raw, &parsed)
            && used.insert(one.provider.id.clone())
        {
            for note in one.notes {
                notes.push(format!("Provider #{index}: {note}."));
            }
            if !one.paused.is_empty() {
                paused.insert(one.provider.id.clone(), one.paused);
            }
            links.insert(one.provider.id.clone(), one.map);
            set.providers.push(one.provider);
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
            if let Some(draft) = isolated(id, &raw)
                && used.insert(id.into())
            {
                set.providers.push(draft);
            }
            disabled.push((index, raw));
        }
    }
    let bytes = serde_json::to_vec(&set).map_err(|_| Error::Config("providers.json"))?;
    ProviderSet::parse(&bytes).map_err(|_| Error::Config("providers.json"))?;
    #[derive(serde::Serialize)]
    struct History {
        order: Option<Vec<String>>,
        deleted: Option<Raw>,
    }
    let subscriptions = subscriptions(root, &own);
    let attribution = super::Attribution::build(&set, file.deleted.as_deref(), &subscriptions)?;
    let metadata = serde_json::to_vec(&History {
        order: file.order,
        deleted: file.deleted,
    })
    .map_err(|_| Error::Config("providers.json"))?;
    Ok(Converted {
        bytes,
        links,
        paused,
        attribution,
        metadata,
        disabled,
        notes,
        clears,
        providers: set.providers.len(),
        keys: set.providers.iter().map(|p| p.keys.len()).sum(),
    })
}

fn has_address(p: &Value) -> bool {
    p["preset"] == "google-vertex"
        || ["chat", "responses", "anthropic", "gemini", "decide"]
            .iter()
            .any(|field| p[*field].as_str().is_some_and(|s| !s.is_empty()))
}

/// Broken rename metadata must not reach the other providers.
fn attributable(p: &ProviderSettings) -> bool {
    let set = ProviderSet {
        version: ProviderSet::VERSION,
        providers: vec![p.clone()],
    };
    super::Attribution::build(&set, None, &BTreeSet::new()).is_ok()
}

/// Stands in, switched off, for a record that cannot be used. Calls made under
/// its earlier IDs stay with it.
fn isolated(id: &str, raw: &RawValue) -> Option<ProviderSettings> {
    let mut draft = ProviderSettings::new(id);
    draft.enabled = false;
    draft.account_only = true;
    let mut fields: Fields = serde_json::from_str(raw.get()).unwrap_or_default();
    for field in ["was", "gave"] {
        if let Some(v) = fields.remove(field).filter(|r| r.get() != "null") {
            draft.history.insert(field.into(), v);
            if !attributable(&draft) {
                draft.history.remove(field);
            }
        }
    }
    validate(&draft).ok()?;
    Some(draft)
}

/// How 0.1.x names an account or a key in its settings.
fn account_key(id: &str) -> String {
    id.trim().to_lowercase()
}

/// 0.1.x tidies hand-edited values on every load, so such a provider works
/// there. Do the same before the strict checks could switch it off.
fn clean(p: &mut Value) {
    let trim = |v: &mut Value| {
        if let Some(s) = v.as_str() {
            *v = json!(s.trim());
        }
    };
    let list = |v: &mut Value| {
        if let Some(items) = v.as_array_mut() {
            items.iter_mut().for_each(trim);
            let mut seen = BTreeSet::new();
            items.retain(|m| m != "" && m.as_str().is_none_or(|m| seen.insert(m.to_owned())));
        }
    };
    let Some(p) = p.as_object_mut() else { return };
    for (field, v) in p {
        match field.as_str() {
            "id" => {
                if let Some(s) = v.as_str() {
                    *v = json!(s.trim().to_lowercase());
                }
            }
            "name" => {
                if let Some(s) = v.as_str() {
                    *v = json!(crate::termsafe::line(s));
                }
            }
            "key" | "proxy" => trim(v),
            "models" => list(v),
            "firstToken" | "patience" => {
                if let Some(n) = v.as_i64() {
                    *v = json!(if field == "patience" {
                        n.clamp(-1, 240)
                    } else {
                        n.clamp(0, 600)
                    });
                }
            }
            "authHeader" if !matches!(v.as_str(), Some("x-api-key" | "bearer")) => *v = json!(""),
            "accountModels" | "accountProxies" | "accountConcurrency" => {
                let Some(entries) = v.as_object_mut() else {
                    continue;
                };
                *entries = std::mem::take(entries)
                    .into_iter()
                    .map(|(id, v)| (account_key(&id), v))
                    .collect();
                for v in entries.values_mut() {
                    match field.as_str() {
                        "accountModels" => list(v),
                        "accountProxies" => trim(v),
                        _ => *v = v.as_i64().map_or(v.take(), |n| json!(n.clamp(0, 1000))),
                    }
                }
                // Nothing chosen means the provider's own setting, not "none".
                entries
                    .retain(|id, v| !id.is_empty() && !v.is_null() && v != "" && *v != json!([]));
            }
            _ => (),
        }
    }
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

fn validate(p: &ProviderSettings) -> std::result::Result<ProviderSettings, ProviderError> {
    let bytes = serde_json::to_vec(&ProviderSet {
        version: ProviderSet::VERSION,
        providers: vec![p.clone()],
    })
    .map_err(|_| ProviderError::Invalid)?;
    ProviderSet::parse(&bytes)?
        .providers
        .pop()
        .ok_or(ProviderError::Invalid)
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

struct One {
    provider: ProviderSettings,
    map: BTreeMap<String, String>,
    paused: Vec<ProviderKey>,
    notes: Vec<&'static str>,
}
fn convert_one(raw: &RawValue, p: &Value) -> Option<One> {
    if unsafe_address(p)
        || !p["protocol"].is_null()
            && !p["protocol"]
                .as_str()
                .is_some_and(|s| s.is_empty() || Protocol::deserialize(&p["protocol"]).is_ok())
    {
        return None;
    }
    let vertex = p["preset"] == "google-vertex";
    let mut doc = basics(p, vertex)?;
    let listed = listed_keys(p)?;
    let mut map = BTreeMap::new();
    let mut notes = Vec::new();
    if vertex {
        if !listed.is_empty() {
            notes.push("dropped Vertex API keys (project credentials only)");
        }
    } else {
        let mut aliases = BTreeMap::<String, Vec<String>>::new();
        for item in &listed {
            if let Some(raw) = item["key"].as_str().filter(|s| *s != s.trim()) {
                aliases
                    .entry(ProviderKey::fingerprint(raw.trim()))
                    .or_default()
                    .push(ProviderKey::fingerprint(raw));
            }
        }
        let (unique, repeated) = unique_keys(listed)?;
        if repeated {
            notes.push("dropped repeated API keys");
        }
        doc["keys"] = Value::Array(convert_keys(p, unique, &mut map, &aliases, &mut notes)?);
    }
    let mut out: ProviderSettings = serde_json::from_slice(&serde_json::to_vec(&doc).ok()?).ok()?;
    let mut fields: Fields = serde_json::from_str(raw.get()).ok()?;
    keep_extra_body(&mut out, &mut fields);
    keep_later_settings(&mut out, &mut fields);
    keep_account_settings(&mut out, p, &map)?;
    let (provider, paused) = match validate(&out) {
        Ok(provider) => (provider, Vec::new()),
        // check_keys returns LastKey only after checking every credential.
        // Resume validation of the provider without activating any of them.
        Err(error) if matches!(error.kind(), ProviderError::LastKey) => {
            let paused = std::mem::take(&mut out.keys);
            notes.push("all keys paused, kept privately in paused-keys.json");
            (validate(&out).ok()?, paused)
        }
        Err(_) => return None,
    };
    attributable(&provider).then_some(One {
        provider,
        map,
        paused,
        notes,
    })
}

/// Everything version 1 has a place for, except the keys.
fn basics(p: &Value, vertex: bool) -> Option<Value> {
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
    doc["accountOnly"] = json!(!vertex && doc["endpoints"] == json!({}) && doc["decide"].is_null());
    let mut options = project(p, "passUserAgent nativeCompaction pinUpstream");
    for field in ["firstToken", "patience"] {
        if !p[field].is_null() {
            options[format!("{field}Seconds")] = p[field].clone();
        }
    }
    doc["options"] = options;
    Some(doc)
}

/// The single key of the oldest format, then the list.
fn listed_keys(p: &Value) -> Option<Vec<Value>> {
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
    Some(input)
}

/// Each key once with whether it is on, and whether any was repeated.
fn unique_keys(input: Vec<Value>) -> Option<(Vec<(Value, bool)>, bool)> {
    let mut repeated = false;
    let mut unique: Vec<(Value, bool)> = Vec::new();
    let mut places = BTreeMap::new();
    for k in input {
        let secret = match k.as_object()?.get("key") {
            None | Some(Value::Null) => continue,
            Some(v) => v.as_str()?.trim().to_owned(),
        };
        if secret.is_empty() {
            continue;
        }
        let on = !optional_off(&k)?;
        // One listed twice is one key, used where it is first on.
        if let Some(&at) = places.get(&secret) {
            repeated = true;
            let old: &mut (Value, bool) = &mut unique[at];
            if old.1 || !on {
                continue;
            }
            old.0 = Value::Null;
        }
        places.insert(secret, unique.len());
        unique.push((k, on));
    }
    unique.retain(|(k, _)| !k.is_null());
    // Requests go to the first key, which is always one that is on.
    if let Some(first) = unique.iter().position(|(_, on)| *on) {
        unique[..=first].rotate_right(1);
    }
    Some((unique, repeated))
}

/// Give every key an ID and record which old fingerprints it replaces.
fn convert_keys(
    p: &Value,
    unique: Vec<(Value, bool)>,
    map: &mut BTreeMap<String, String>,
    aliases: &BTreeMap<String, Vec<String>>,
    notes: &mut Vec<&'static str>,
) -> Option<Vec<Value>> {
    let mut keys = Vec::new();
    let mut clamped = false;
    for (k, on) in unique {
        let secret = k["key"].as_str()?.trim();
        let canonical = ProviderKey::fingerprint(secret);
        let ids = std::iter::once(&canonical).chain(aliases.get(&canonical).into_iter().flatten());
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).ok()?;
        let id = format!("{:032x}", u128::from_le_bytes(nonce));
        for old in ids.clone() {
            if map
                .insert(old.clone(), id.clone())
                .is_some_and(|prior| prior != id)
            {
                return None;
            }
        }
        let mut key = project(&k, "protocol weight plan");
        if let Some(n) = k["weight"].as_i64() {
            clamped |= n > 1000;
            key["weight"] = json!(if n < 0 { 1 } else { n.min(1000) });
        }
        if !on && k["offUntil"] != "" {
            key["offUntil"] = k["offUntil"].clone();
        }
        key["id"] = json!(id);
        key["label"] = k["name"].clone();
        key["secret"] = json!(secret);
        key["enabled"] = json!(on);
        for (from, to) in [
            ("accountModels", "models"),
            ("accountProxies", "proxy"),
            ("accountConcurrency", "maxConcurrency"),
        ] {
            if let Some(val) = ids.clone().find_map(|id| p[from].get(id)) {
                key[to] = val.clone();
            }
        }
        keys.push(key);
    }
    if clamped {
        notes.push("limited key weights above 1000 to 1000");
    }
    Some(keys)
}

fn keep_extra_body(out: &mut ProviderSettings, fields: &mut Fields) {
    // Anything but an object counted as none before.
    let extra: Fields = fields
        .remove("extraBody")
        .and_then(|raw| serde_json::from_str(raw.get()).ok())
        .unwrap_or_default();
    for (name, value) in extra {
        let mut draft = ProviderSettings::new("draft");
        draft.account_only = true;
        draft.extra_body.clone_from(&out.extra_body);
        let (name, force) = match name.trim().strip_prefix('!') {
            Some(rest) => (rest.trim(), "!"),
            None => (name.trim(), ""),
        };
        draft.extra_body.insert(format!("{force}{name}"), value);
        // Unusable names were ignored before as well.
        if let Ok(draft) = validate(&draft) {
            out.extra_body = draft.extra_body;
        }
    }
}

/// Settings later parts of 0.2 will read stay as they were written.
fn keep_later_settings(out: &mut ProviderSettings, fields: &mut Fields) {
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
}

/// Per-key settings of accounts that are not among the converted keys.
fn keep_account_settings(
    out: &mut ProviderSettings,
    p: &Value,
    map: &BTreeMap<String, String>,
) -> Option<()> {
    for field in ["accountModels", "accountProxies", "accountConcurrency"] {
        if !p[field].is_null() {
            let entries: BTreeMap<_, _> = p[field]
                .as_object()?
                .iter()
                .filter(|(id, _)| !map.contains_key(*id))
                .collect();
            if !entries.is_empty() {
                out.accounts.insert(
                    field.into(),
                    serde_json::value::to_raw_value(&entries).ok()?,
                );
            }
        }
    }
    Some(())
}
fn optional_off(p: &Value) -> Option<bool> {
    if p["off"].is_null() {
        Some(false)
    } else {
        p["off"].as_bool()
    }
}
