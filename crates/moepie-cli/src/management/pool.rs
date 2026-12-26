//! Account-model and concurrency selectors also apply to provider API keys.
//! Subscription pool changes require the T2 login store and Agent reseating.
use super::{failure, invalid, providers, safe};
use moepie_core::providers::ProviderSettings;
use std::io;

pub(super) fn subscription() -> io::Error {
    failure(
        1,
        "Subscription account pools, caps and weights are not available in this release.",
    )
}
fn limit(word: &str) -> io::Result<Option<u32>> {
    match word.trim().to_ascii_lowercase().as_str() {
        "default" | "provider" | "inherit" => Ok(None),
        "off" | "none" | "no" | "-" | "unlimited" => Ok(Some(0)),
        n => n.parse().map(Some).map_err(|_| invalid()),
    }
}
pub(super) fn run(p: &mut ProviderSettings, verb: &str, args: &[String]) -> io::Result<String> {
    if p.account_only {
        return Err(subscription());
    }
    let models = matches!(verb, "account-models" | "account-model");
    let mut selected = None;
    if let Some((name, values)) = args.split_first() {
        let id = p.key_ref(name).map_err(providers::error)?.id.clone();
        if !values.is_empty() {
            if models {
                let clear = matches!(values,[s] if s=="all"||s=="-");
                p.set_key_models(&id, if clear { &[] } else { values })
                    .map_err(providers::error)?;
            } else if let [v] = values {
                p.set_key_concurrency(&id, limit(v)?)
                    .map_err(providers::error)?;
            } else {
                return Err(invalid());
            }
        }
        selected = Some(id);
    }
    let mut out = String::new();
    for key in &p.keys {
        if selected.as_ref().is_some_and(|id| id != &key.id) {
            continue;
        }
        let label = safe(key.label.as_deref().unwrap_or_default());
        let value = if models {
            key.models
                .as_ref()
                .filter(|v| !v.is_empty())
                .map(|v| safe(&v.join(", ")))
                .unwrap_or_else(|| "all models".into())
        } else {
            match key.max_concurrency {
                Some(0) => "unlimited".into(),
                Some(n) => format!("{n} at once"),
                None => "provider default".into(),
            }
        };
        out.push_str(&format!("{label}\t•••• · {}\t{value}\n", key.id));
    }
    if out.is_empty() {
        out.push_str("No provider keys yet.\n");
    }
    Ok(out)
}
