use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::providers::{JsonFields, Protocol, ProviderSettings};

/// The catalog's slice of settings. Model maps use `provider/local-id` keys.
/// Agent maps distinguish a missing key (inherit) from an empty selection.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub default_model_limit: Option<i32>,
    pub visible: BTreeMap<String, Vec<String>>,
    pub hidden_models: BTreeMap<String, Vec<String>>,
    pub disabled_models: Vec<String>,
    pub picked_models: BTreeMap<String, Vec<String>>,
    pub own_models_hidden: Vec<String>,
    pub ordered_models: BTreeMap<String, Vec<String>>,
    pub agent_efforts: BTreeMap<String, String>,
    pub fast_picks: BTreeMap<String, Vec<String>>,
    pub ultra_picks: BTreeMap<String, Vec<String>>,
    pub model_names: BTreeMap<String, String>,
    pub model_efforts: BTreeMap<String, Vec<String>>,
    pub model_reasonless: BTreeMap<String, bool>,
    pub model_images: BTreeMap<String, bool>,
    pub model_prices: JsonFields,
    pub model_outputs: BTreeMap<String, u32>,
    pub model_compacts: BTreeMap<String, u32>,
    pub model_wires: BTreeMap<String, String>,
    #[serde(rename = "modelIDs")]
    pub model_ids: BTreeMap<String, String>,
    #[serde(rename = "modelAPIs")]
    pub model_apis: BTreeMap<String, Protocol>,
    pub model_same_as: BTreeMap<String, String>,
    pub model_kinds: BTreeMap<String, String>,
    pub plain_names: bool,
    pub plain_own_names: bool,
    #[serde(rename = "idNames")]
    pub id_names: bool,
    pub provider_first: bool,
    pub agent_suffix: BTreeMap<String, String>,
    #[serde(rename = "bareModelIDs")]
    pub bare_model_ids: bool,
    pub compact_at: u32,
    pub full_context: bool,
}

impl Preferences {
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
    pub catalog: String,
    #[serde(rename = "modelsURL")]
    pub models_url: String,
    pub no_models: bool,
    pub best_in_family: bool,
    pub picked_from: Option<Vec<String>>,
    pub delisted: Vec<String>,
    pub refresh_every: String,
    pub unlisted: bool,
    pub auto_include: Vec<String>,
    pub hidden_drawers: Vec<String>,
    pub contexts: BTreeMap<String, u32>,
    pub family: String,
}

impl Discovery {
    pub fn read(provider: &ProviderSettings) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(&serde_json::to_vec(&provider.discovery)?)
    }
}
