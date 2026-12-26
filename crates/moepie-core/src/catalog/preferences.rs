use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::providers::{JsonFields, Protocol, ProviderSettings};

// A present null selection in a Go settings file means an empty list.
// Dropping the key instead would expose every model through inheritance.
fn null_lists<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<String, Vec<String>>, D::Error> {
    let lists: BTreeMap<String, Option<Vec<String>>> = super::null_default(d)?;
    Ok(lists
        .into_iter()
        .map(|(k, v)| (k, v.unwrap_or_default()))
        .collect())
}

/// The catalog's slice of settings. Model maps use `provider/local-id` keys.
/// Agent maps distinguish a missing key (inherit) from an empty selection.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub default_model_limit: Option<i32>,
    #[serde(deserialize_with = "null_lists")]
    pub visible: BTreeMap<String, Vec<String>>,
    #[serde(deserialize_with = "null_lists")]
    pub hidden_models: BTreeMap<String, Vec<String>>,
    #[serde(deserialize_with = "super::null_default")]
    pub disabled_models: Vec<String>,
    #[serde(deserialize_with = "null_lists")]
    pub picked_models: BTreeMap<String, Vec<String>>,
    #[serde(deserialize_with = "super::null_default")]
    pub own_models_hidden: Vec<String>,
    #[serde(deserialize_with = "null_lists")]
    pub ordered_models: BTreeMap<String, Vec<String>>,
    #[serde(deserialize_with = "super::null_default")]
    pub agent_efforts: BTreeMap<String, String>,
    #[serde(deserialize_with = "null_lists")]
    pub fast_picks: BTreeMap<String, Vec<String>>,
    #[serde(deserialize_with = "null_lists")]
    pub ultra_picks: BTreeMap<String, Vec<String>>,
    #[serde(deserialize_with = "super::null_default")]
    pub model_names: BTreeMap<String, String>,
    /// Report labels use bare model IDs and survive provider renames.
    #[serde(deserialize_with = "super::null_default")]
    pub usage_aliases: BTreeMap<String, String>,
    #[serde(deserialize_with = "null_lists")]
    pub model_efforts: BTreeMap<String, Vec<String>>,
    #[serde(deserialize_with = "super::null_default")]
    pub model_reasonless: BTreeMap<String, bool>,
    #[serde(deserialize_with = "super::null_default")]
    pub model_images: BTreeMap<String, bool>,
    #[serde(deserialize_with = "super::null_default")]
    pub model_prices: JsonFields,
    #[serde(deserialize_with = "super::null_default")]
    pub model_outputs: BTreeMap<String, u32>,
    #[serde(deserialize_with = "super::null_default")]
    pub model_compacts: BTreeMap<String, u32>,
    #[serde(deserialize_with = "super::null_default")]
    pub model_wires: BTreeMap<String, String>,
    #[serde(rename = "modelIDs")]
    #[serde(deserialize_with = "super::null_default")]
    pub model_ids: BTreeMap<String, String>,
    #[serde(rename = "modelAPIs")]
    #[serde(deserialize_with = "super::null_default")]
    pub model_apis: BTreeMap<String, Protocol>,
    #[serde(deserialize_with = "super::null_default")]
    pub model_same_as: BTreeMap<String, String>,
    #[serde(deserialize_with = "super::null_default")]
    pub model_kinds: BTreeMap<String, String>,
    #[serde(deserialize_with = "super::null_default")]
    pub plain_names: bool,
    #[serde(deserialize_with = "super::null_default")]
    pub plain_own_names: bool,
    #[serde(rename = "idNames")]
    #[serde(deserialize_with = "super::null_default")]
    pub id_names: bool,
    #[serde(deserialize_with = "super::null_default")]
    pub provider_first: bool,
    #[serde(deserialize_with = "super::null_default")]
    pub agent_suffix: BTreeMap<String, String>,
    #[serde(rename = "bareModelIDs")]
    #[serde(deserialize_with = "super::null_default")]
    pub bare_model_ids: bool,
    #[serde(deserialize_with = "super::null_default")]
    pub compact_at: u32,
    #[serde(deserialize_with = "super::null_default")]
    pub full_context: bool,
}

impl Preferences {
    /// Move catalog preferences after the host has validated a provider rename.
    /// Provider visibility and group references have separate owners.
    pub fn rename_provider(&mut self, from: &str, to: &str) {
        if from.is_empty() || to.is_empty() || from == to {
            return;
        }
        let prefix = format!("{from}/");
        let rename = |id: &str| id.strip_prefix(&prefix).map(|tail| format!("{to}/{tail}"));
        macro_rules! move_maps {
            ($($field:ident),+) => { $( {
                let map = &mut self.$field;
                let changes: Vec<_> = map.keys().filter_map(|key| rename(key).map(|next| (key.clone(), next))).collect();
                for (old, new) in changes {
                    if let Some(v) = map.remove(&old) { map.insert(new, v); }
                }
            } )+ };
        }
        move_maps!(
            model_names,
            model_efforts,
            model_reasonless,
            model_images,
            model_prices,
            model_outputs,
            model_compacts,
            model_wires,
            model_ids,
            model_apis,
            model_same_as,
            model_kinds
        );
        for lists in [
            &mut self.hidden_models,
            &mut self.picked_models,
            &mut self.ordered_models,
            &mut self.fast_picks,
            &mut self.ultra_picks,
        ] {
            for id in lists.values_mut().flatten() {
                if let Some(new) = rename(id) {
                    *id = new;
                }
            }
        }
    }

    /// Reset only the capability fields. Context belongs to the provider.
    pub fn reset_spec(
        &mut self,
        provider: &mut ProviderSettings,
        model: &str,
    ) -> Result<Vec<&'static str>, serde_json::Error> {
        let mut d = Discovery::read(provider)?;
        let key = format!("{}/{model}", provider.id);
        let mut removed = vec![];
        if d.contexts.remove(model).is_some() {
            provider.discovery.insert(
                "contexts".into(),
                serde_json::value::to_raw_value(&d.contexts)?,
            );
            removed.push("context");
        }
        if self.model_outputs.remove(&key).is_some() {
            removed.push("output");
        }
        if self.model_images.remove(&key).is_some() {
            removed.push("vision");
        }
        let narrowed = self.model_efforts.remove(&key).is_some();
        if self.model_reasonless.remove(&key) == Some(true) || narrowed {
            removed.push("reasoning");
        }
        Ok(removed)
    }

    pub fn model_limit(&self) -> usize {
        self.default_model_limit
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(24)
    }
}

/// Read-only projection. Write changes back to individual provider fields so
/// unknown fields owned by other batches survive round trips.
#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Discovery {
    pub vertex: Option<crate::providers::vertex::Vertex>,
    #[serde(deserialize_with = "super::null_default")]
    pub catalog: String,
    #[serde(rename = "modelsURL")]
    #[serde(deserialize_with = "super::null_default")]
    pub models_url: String,
    #[serde(deserialize_with = "super::null_default")]
    pub no_models: bool,
    #[serde(deserialize_with = "super::null_default")]
    pub best_in_family: bool,
    pub picked_from: Option<Vec<String>>,
    #[serde(deserialize_with = "super::null_default")]
    pub delisted: Vec<String>,
    #[serde(deserialize_with = "super::null_default")]
    pub refresh_every: String,
    #[serde(deserialize_with = "super::null_default")]
    pub unlisted: bool,
    #[serde(deserialize_with = "super::null_default")]
    pub auto_include: Vec<String>,
    #[serde(deserialize_with = "super::null_default")]
    pub hidden_drawers: Vec<String>,
    #[serde(deserialize_with = "super::null_default")]
    pub contexts: BTreeMap<String, u32>,
    #[serde(deserialize_with = "super::null_default")]
    pub family: String,
}

impl Discovery {
    pub fn read(provider: &ProviderSettings) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(&serde_json::to_vec(&provider.discovery)?)
    }
}
