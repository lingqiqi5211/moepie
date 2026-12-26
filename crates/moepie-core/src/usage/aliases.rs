//! Presentation names for reports. These do not rewrite catalog or ledger IDs.
use super::UsageNames;
use crate::catalog::{Preferences, same_model};
use crate::gateway_settings::GatewaySettings;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

struct ReportNames {
    settings: Arc<GatewaySettings>,
    aliases: Aliases,
}

impl super::UsageView {
    /// Compare wire names even on raw exports. Report aliases remain a
    /// presentation choice and never participate in the comparison.
    pub fn reporting_names(
        settings: &Arc<GatewaySettings>,
        summaries: bool,
    ) -> Arc<dyn UsageNames> {
        let aliases = if summaries {
            Aliases::new(&settings.preferences.usage_aliases)
        } else {
            Aliases::default()
        };
        Arc::new(ReportNames {
            settings: settings.clone(),
            aliases,
        })
    }
}

impl UsageNames for ReportNames {
    fn alias<'a>(&'a self, model: &'a str) -> &'a str {
        self.aliases.alias(model)
    }
    fn wire_name<'a>(&'a self, provider: &str, model: &'a str, _: &str) -> Cow<'a, str> {
        self.settings.preferences.upstream(provider, model).into()
    }
    fn listed(&self, provider: &str, model: &str) -> Option<&str> {
        self.settings
            .preferences
            .model_ids
            .get(&format!("{provider}/{model}"))
            .map(|id| id.trim())
    }
}

#[derive(Default)]
pub struct Aliases {
    direct: BTreeMap<String, (String, String)>,
    resolved: BTreeMap<String, Option<String>>,
}

fn checked(name: &str) -> Result<&str, &'static str> {
    let name = name.trim();
    if name.starts_with('-')
        || name.chars().count() > 80
        || !same_model(name).bytes().any(|b| b.is_ascii_alphanumeric())
    {
        return Err("Expected a model ID of at most 80 characters");
    }
    Ok(name)
}

impl Preferences {
    pub fn set_usage_alias(&mut self, from: &str, to: Option<&str>) -> Result<(), &'static str> {
        let from = checked(from)?;
        let key = same_model(from);
        let mut next = self.usage_aliases.clone();
        next.retain(|k, _| same_model(k) != key);
        if let Some(to) = to {
            let to = checked(to)?;
            let aliases = Aliases::new(&next);
            let mut seen = HashSet::new();
            let mut id = same_model(to).into_owned();
            while seen.insert(id.clone()) {
                if id == key {
                    return Err("A usage alias cannot refer back to itself");
                }
                let Some((_, value)) = aliases.direct.get(&id) else {
                    break;
                };
                id = same_model(value).into_owned();
            }
            next.insert(from.into(), to.into());
        }
        self.usage_aliases = next;
        Ok(())
    }
}

impl Aliases {
    /// Sorted keys make duplicate spellings in hand-edited files deterministic.
    pub fn new(raw: &BTreeMap<String, String>) -> Self {
        let mut index = Self::default();
        for (from, to) in raw {
            let key = same_model(from);
            if !key.is_empty() && !to.trim().is_empty() && key != same_model(to) {
                index
                    .direct
                    .entry(key.into_owned())
                    .or_insert_with(|| (from.trim().into(), to.trim().into()));
            }
        }
        for first in index.direct.keys() {
            let mut path = Vec::new();
            let mut current = first.clone();
            // A temporary None also cuts cycles, including a path into one.
            let last = loop {
                if let Some(done) = index.resolved.get(&current) {
                    break done.clone();
                }
                let (_, to) = &index.direct[&current];
                index.resolved.insert(current.clone(), None);
                path.push(current);
                current = same_model(to).into_owned();
                if !index.direct.contains_key(&current) {
                    break Some(to.clone());
                }
            };
            for id in path {
                index.resolved.insert(id, last.clone());
            }
        }
        index
    }
    pub fn checked_mapping(&self, name: &str) -> Result<Option<(&str, &str)>, &'static str> {
        checked(name)?;
        Ok(self
            .direct
            .get(same_model(name).as_ref())
            .map(|(a, b)| (a.as_str(), b.as_str())))
    }
}
impl UsageNames for Aliases {
    fn alias<'a>(&'a self, model: &'a str) -> &'a str {
        self.resolved
            .get(same_model(model).as_ref())
            .and_then(Option::as_deref)
            .unwrap_or(model)
    }
}
