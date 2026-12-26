//! Built-in data only. No discovery, network access or partner feed.

use std::{collections::BTreeMap, sync::LazyLock};

use serde::Deserialize;

use super::{Endpoints, ProviderError};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PresetKind {
    Vendor,
    Relay,
    Local,
    Remote,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub kind: PresetKind,
    pub chat: Option<String>,
    pub responses: Option<String>,
    pub anthropic: Option<String>,
    pub decide: Option<String>,
    pub catalog: Option<String>,
    pub website: Option<String>,
    pub keys_url: Option<String>,
    #[serde(default)]
    pub no_key: bool,
    pub key_hint: Option<String>,
    pub note: Option<String>,
    pub short: Option<String>,
    #[serde(default)]
    pub regions: Vec<PresetRegion>,
    pub region_label: Option<String>,
    #[serde(default)]
    pub key_plans: bool,
    #[serde(default)]
    pub header_hints: Vec<String>,
    pub only: Option<String>,
    pub models: Option<Vec<String>>,
    #[serde(default)]
    pub no_list: bool,
    pub endpoint: Option<String>,
    pub endpoint_hint: Option<String>,
    pub endpoint_needed: Option<String>,
    #[serde(default)]
    pub hosts: bool,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PresetRegion {
    pub id: String,
    pub name: String,
    pub chat: Option<String>,
    pub responses: Option<String>,
    pub anthropic: Option<String>,
    pub decide: Option<String>,
    #[serde(default)]
    pub lists: bool,
    pub keys_url: Option<String>,
    pub website: Option<String>,
    pub catalog: Option<String>,
    pub models: Option<Vec<String>>,
    pub embeddings: Option<Vec<String>>,
    pub drawers: Option<Vec<String>>,
    pub videos: Option<Vec<String>>,
    pub images: Option<BTreeMap<String, bool>>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Rules {
    use_chat_for_decision: Vec<String>,
    use_preset_for_decision: Vec<String>,
    project_credentials: Vec<String>,
    anonymous: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Presets {
    pub presets: Vec<Preset>,
    pub aliases: BTreeMap<String, (String, String)>,
    #[serde(default)]
    rules: Rules,
    #[serde(default)]
    pub(super) addresses: super::addresses::AddressRules,
}

pub fn presets() -> &'static Presets {
    static BUILTINS: LazyLock<Presets> = LazyLock::new(|| {
        toml::from_str(include_str!("../../../../configs/presets.toml"))
            .expect("invalid embedded preset data")
    });
    &BUILTINS
}

/// The endpoints and metadata selected together by the picker. A resource
/// placeholder is a hint for the editor and must never become a live URL.
pub struct PresetChoice<'a> {
    pub preset: &'a Preset,
    pub region: Option<&'a PresetRegion>,
    pub endpoints: Endpoints,
    pub decide: Option<&'a str>,
    pub catalog: Option<&'a str>,
    pub website: Option<&'a str>,
    pub keys_url: Option<&'a str>,
}

impl Presets {
    pub fn get(&self, id: &str) -> Option<&Preset> {
        let id = self.aliases.get(id).map_or(id, |(name, _)| name.as_str());
        self.presets.iter().find(|p| p.id == id)
    }

    /// An explicit region takes priority over a former ID's implicit region.
    pub fn select(
        &self,
        id: &str,
        region: Option<&str>,
    ) -> Result<PresetChoice<'_>, ProviderError> {
        let p = self.get(id).ok_or(ProviderError::Preset)?;
        let region = region.or_else(|| {
            self.aliases
                .get(id)
                .map(|(_, r)| r.as_str())
                .filter(|r| !r.is_empty())
        });
        let r = region
            .map(|id| {
                p.regions
                    .iter()
                    .find(|r| r.id == id)
                    .ok_or(ProviderError::Preset)
            })
            .transpose()?;
        Ok(PresetChoice {
            preset: p,
            region: r,
            endpoints: Endpoints {
                chat: r.map_or(&p.chat, |r| &r.chat).clone(),
                responses: r.map_or(&p.responses, |r| &r.responses).clone(),
                anthropic: r.map_or(&p.anthropic, |r| &r.anthropic).clone(),
                gemini: None,
            },
            decide: r.and_then(|r| r.decide.as_deref()).or(p.decide.as_deref()),
            catalog: r
                .and_then(|r| r.catalog.as_deref())
                .or(p.catalog.as_deref()),
            website: r
                .and_then(|r| r.website.as_deref())
                .or(p.website.as_deref()),
            keys_url: r
                .and_then(|r| r.keys_url.as_deref())
                .or(p.keys_url.as_deref()),
        })
    }

    pub fn icon_for_catalog(&self, id: &str) -> Option<&str> {
        self.presets
            .iter()
            .find(|p| {
                p.catalog.as_deref() == Some(id)
                    || p.regions.iter().any(|r| r.catalog.as_deref() == Some(id))
            })
            .map(|p| p.icon.as_str())
    }

    pub fn anonymous_key(&self, id: &str) -> Option<&str> {
        self.rules.anonymous.get(id).map(String::as_str)
    }

    /// A value anyone may send is no secret to take out of a message.
    pub fn is_anonymous_key(&self, key: &str) -> bool {
        self.rules.anonymous.values().any(|v| v == key)
    }

    pub fn project_credentials(&self, id: &str) -> bool {
        self.rules.project_credentials.iter().any(|name| name == id)
    }

    pub fn default_decision<'a>(&'a self, id: &str, chat: &'a str) -> Option<&'a str> {
        if self
            .rules
            .use_chat_for_decision
            .iter()
            .any(|name| name == id)
        {
            Some(chat)
        } else if self
            .rules
            .use_preset_for_decision
            .iter()
            .any(|name| name == id)
        {
            self.get(id)?.decide.as_deref()
        } else {
            None
        }
    }
}
