use super::*;
use serde_json::{Value, json};

#[derive(Default, serde::Deserialize)]
#[serde(try_from = "provider::Object")]
pub(in crate::migrate) struct Settings {
    pub(in crate::migrate) usage_cleared: Option<Vec<provider::Clear>>,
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
            usage_cleared: old.get("usageCleared").map_err(|_| Error::Config)?,
            lan_key: old
                .get("lanKey")
                .map_err(|_| Error::Config)?
                .unwrap_or_default(),
            lan_key_id: old
                .get("lanKeyId")
                .map_err(|_| Error::Config)?
                .unwrap_or_default(),
            gateway,
            notes,
        })
    }
}

fn project(old: &provider::Object, notes: &mut Vec<String>) -> Result<GatewaySettings> {
    let field = |name: &str| old.get::<Value>(name).map_err(|_| Error::Config);
    // New private settings and a top-level object called preferences have
    // no meaning in the old file. Null leaves a fresh Go field at its default.
    let mut doc = json!(GatewaySettings::default());
    for (name, target) in doc.as_object_mut().ok_or(Error::Config)? {
        match name.as_str() {
            "preferences" => {
                for (key, value) in target.as_object_mut().ok_or(Error::Config)? {
                    if let Some(saved) = field(key)? {
                        *value = saved;
                    }
                }
            }
            "providerOffUntil" | "zenFree" => (),
            "port" => {
                let p = old
                    .get::<i64>(name)
                    .map_err(|_| Error::Config)?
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
    let mut settings: GatewaySettings = serde_json::from_value(doc).map_err(|_| Error::Config)?;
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
