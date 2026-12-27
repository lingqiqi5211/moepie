use super::*;
use crate::providers::config::check_proxy;
use serde_json::{Value, json};

const INVALID: Error = Error::Config("settings.json");

#[derive(Default, serde::Deserialize)]
#[serde(try_from = "provider::Object")]
pub(in crate::migrate) struct Settings {
    // An invalid switch suspends discovery without blocking the gateway import.
    pub(in crate::migrate) no_account_discovery: Option<Value>,
    pub(in crate::migrate) usage_cleared: Vec<Box<RawValue>>,
    pub(super) gateway: GatewaySettings,
    pub(super) lan_key: String,
    pub(super) lan_key_id: String,
    pub(super) notes: Vec<String>,
}

// Decode every consumed setting before selecting primary vs backup. The
// ledger, gateway, and caller import must all see the same generation.
impl TryFrom<provider::Object> for Settings {
    type Error = Error;
    fn try_from(old: provider::Object) -> Result<Self> {
        let mut notes = vec![];
        let gateway = project(&old, &mut notes)?;
        Ok(Self {
            no_account_discovery: old.get("noAccountDiscovery").map_err(|_| INVALID)?,
            usage_cleared: old
                .get("usageCleared")
                .map_err(|_| INVALID)?
                .unwrap_or_default(),
            lan_key: old.get("lanKey").map_err(|_| INVALID)?.unwrap_or_default(),
            lan_key_id: old
                .get("lanKeyId")
                .map_err(|_| INVALID)?
                .unwrap_or_default(),
            gateway,
            notes,
        })
    }
}

fn project(old: &provider::Object, notes: &mut Vec<String>) -> Result<GatewaySettings> {
    let field = |name: &str| old.get::<Value>(name).map_err(|_| INVALID);
    // New private settings and a top-level object called preferences have
    // no meaning in the old file. Null leaves a fresh Go field at its default.
    let mut doc = json!(GatewaySettings::default());
    for (name, target) in doc.as_object_mut().ok_or(INVALID)? {
        match name.as_str() {
            "preferences" => {
                for (key, value) in target.as_object_mut().ok_or(INVALID)? {
                    if let Some(saved) = field(key)? {
                        *value = saved;
                    }
                }
            }
            "providerOffUntil" | "zenFree" => (),
            "port" => {
                let p = old
                    .get::<i64>(name)
                    .map_err(|_| INVALID)?
                    .unwrap_or_default();
                if (1024..=65535).contains(&p) {
                    *target = json!(p)
                } else if p != 0 {
                    notes.push("Invalid port. Using the legacy default.".into())
                }
            }
            _ => {
                if let Some(saved) = field(name)? {
                    *target = saved;
                }
            }
        }
    }
    let mut settings: GatewaySettings = serde_json::from_value(doc).map_err(|_| INVALID)?;
    if check_proxy(Some(settings.proxy.trim())).is_err() {
        notes.push(
            "Invalid global proxy retained. Requests using it will fail until it is corrected."
                .into(),
        );
    }
    settings.classify_timeout = settings.classify_timeout.clamp(0, 60);
    settings.group_first_token = settings.group_first_token.max(0);
    settings.group_patience = settings.group_patience.clamp(-1, 240);
    if field("redact")?.is_some_and(|v| v != false)
        || field("redactPersonal")?.is_some_and(|v| v != false)
        || field("redactWords")?.is_some_and(|v| v.as_array().is_none_or(|words| !words.is_empty()))
    {
        notes.push("Privacy settings preserved. This gateway has no redaction engine yet.".into());
    }
    Ok(settings)
}
