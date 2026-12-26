use super::*;
use serde_json::{Value, json};

/// Go's decoder also recognizes case variants. A second spelling of a guard
/// must never turn an explicit restriction into its default.
pub(super) fn field<'a>(old: &'a provider::Settings, name: &str) -> Result<Option<&'a Value>> {
    let mut found = old
        .other
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case(name));
    let value = found.next().map(|(_, v)| v);
    if found.next().is_some() {
        return Err(Error::Config);
    }
    Ok(value)
}

pub(super) fn project(
    old: &provider::Settings,
    notes: &mut Vec<String>,
) -> Result<GatewaySettings> {
    // Project only legacy top-level keys. New private settings and an arbitrary
    // object called "preferences" have no meaning in the old file.
    let mut doc = json!(GatewaySettings::default());
    let fields = doc.as_object_mut().ok_or(Error::Config)?;
    for (name, target) in fields {
        match name.as_str() {
            "preferences" => {
                for (key, value) in target.as_object_mut().ok_or(Error::Config)? {
                    if let Some(saved) = field(old, key)?.filter(|x| !x.is_null()) {
                        *value = saved.clone();
                    }
                }
            }
            "providerOffUntil" | "zenFree" => (),
            "port" => {
                let p = old.port.unwrap_or_default();
                if (1024..=65535).contains(&p) {
                    *target = json!(p)
                } else if p != 0 {
                    notes.push("Invalid port. Using the legacy default.".into())
                }
            }
            _ => {
                if let Some(v) = field(old, name)? {
                    if name == "allowIPs"
                        && serde_json::from_value::<Vec<String>>(v.clone()).is_err()
                    {
                        // A nonempty list of invalid entries permits no addresses.
                        *target = json!(["invalid"]);
                        notes.push("Invalid allowIPs. External access denied.".into());
                    } else if !v.is_null() {
                        *target = v.clone()
                    }
                }
            }
        }
    }
    let mut settings: GatewaySettings = serde_json::from_value(doc).map_err(|_| Error::Config)?;
    settings.classify_timeout = settings.classify_timeout.clamp(0, 60);
    settings.group_first_token = settings.group_first_token.max(0);
    settings.group_patience = settings.group_patience.clamp(-1, 240);
    if field(old, "redact")?.is_some_and(|v| v != false && !v.is_null()) {
        notes.push("Privacy settings preserved. This gateway has no redaction engine yet.".into());
    }
    Ok(settings)
}
