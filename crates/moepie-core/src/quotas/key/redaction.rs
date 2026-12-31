use super::{Card, identity::legacy_mask, source::setting};
use crate::providers::ProviderSettings;
use serde_json::Value;

struct Secrets(Vec<String>);
impl Secrets {
    fn new(p: &ProviderSettings) -> Self {
        let mut values: Vec<_> = p
            .keys
            .iter()
            .flat_map(|key| [key.secret().to_owned(), legacy_mask(key.secret())])
            .collect();
        values.extend(
            ["balanceToken", "accessKeyID", "secretAccessKey"]
                .into_iter()
                .filter_map(|name| setting(p, name)),
        );
        values.extend(
            p.headers
                .iter()
                .filter(|(name, _)| {
                    ["authorization", "cookie", "x-api-key"]
                        .into_iter()
                        .any(|known| name.eq_ignore_ascii_case(known))
                })
                .map(|(_, value)| value.clone()),
        );
        values.retain(|s| !s.is_empty());
        Self(values)
    }
    fn scrub(&self, value: &mut String) {
        if self.contains(value) {
            value.clear();
        }
    }
    fn contains(&self, value: &str) -> bool {
        self.0
            .iter()
            .any(|secret| value == secret || secret.len() >= 4 && value.contains(secret))
    }
}

pub fn public_label(p: &ProviderSettings, label: &str) -> bool {
    !Secrets::new(p).contains(label)
        && (label.is_empty() || !label.chars().all(|c| c == '•'))
        && !label.split_once('…').is_some_and(|(before, after)| {
            before
                .split_whitespace()
                .next_back()
                .is_some_and(|s| s.chars().count() == 4)
                && after
                    .split_whitespace()
                    .next()
                    .is_some_and(|s| s.chars().count() == 4)
        })
}

pub fn scrub_card(p: &ProviderSettings, card: &mut Card) {
    let secrets = Secrets::new(p);
    for value in [
        &mut card.name,
        &mut card.icon,
        &mut card.user,
        &mut card.plan,
        &mut card.access_sku,
        &mut card.balance,
        &mut card.renew,
        &mut card.see_at,
        &mut card.alias,
        &mut card.seat,
        &mut card.shared_balance,
        &mut card.error,
    ] {
        secrets.scrub(value);
    }
    for w in &mut card.windows {
        for value in [
            &mut w.name,
            &mut w.display,
            &mut w.unit,
            &mut w.model,
            &mut w.family,
            &mut w.pool,
        ] {
            secrets.scrub(value);
        }
    }
    for part in card.balance_parts.iter_mut().chain(&mut card.balance_split) {
        for value in [&mut part.label, &mut part.text, &mut part.error] {
            secrets.scrub(value);
        }
    }
}

pub fn scrub_value(p: &ProviderSettings, row: &mut Value) {
    let secrets = Secrets::new(p);
    if let Some(lines) = row["lines"].as_array_mut() {
        for line in lines {
            if let Value::String(name) = &mut line["name"] {
                secrets.scrub(name);
            }
        }
    }
}
