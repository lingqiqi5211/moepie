//! Private gateway configuration. The public discovery file carries only the port
//! from this projection. Durations use seconds, including explicit zero values.
use crate::{catalog::Preferences, routes::groups};
mod inputs;
mod store;
pub use inputs::{Inputs, Problem, Version};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, time::Duration};
pub use store::{Document, Error, GatewayFile};

/// Require all access controls even if the writer uses their default values.
/// In particular a missing or misspelled allowlist cannot open the listener.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GatewaySettings {
    pub port: u16,
    pub lan: bool,
    #[serde(rename = "allowIPs")]
    pub allow_ips: Vec<String>,
    pub cors_origins: Vec<String>,
    pub proxy: String,
    pub retry_after_cap: Option<u64>,
    pub refusal_retries: Option<u32>,
    #[serde(default)]
    pub classify_timeout: i32,
    #[serde(default)]
    pub member_model: bool,
    #[serde(default)]
    pub no_loop_guard: bool,
    /// Explicitly use `claude -p` for subscription model requests.
    #[serde(default)]
    pub claude_print_mode: bool,
    /// Positive values override the machine's default Claude process budget.
    #[serde(default)]
    pub claude_runs_most: i64,
    #[serde(default)]
    pub busy_load: u32,
    #[serde(default)]
    pub group_first_token: i32,
    #[serde(default)]
    pub group_patience: i32,
    #[serde(default)]
    pub group_sink: bool,
    #[serde(default)]
    pub fallback: Vec<String>,
    /// Optional override for OpenCode Zen free-model routing; `None` uses the default switch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zen_free: Option<bool>,
    /// Temporary stops overlay enabled providers. Never enable a disabled record.
    #[serde(default, with = "deadlines")]
    pub provider_off_until: BTreeMap<String, Timestamp>,
    pub preferences: Preferences,
    #[serde(skip)]
    pub quota_reads_asked: bool,
}

mod deadlines {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        values: &BTreeMap<String, Timestamp>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_map(values.iter().map(|(id, at)| (id, at.to_string())))
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        input: D,
    ) -> Result<BTreeMap<String, Timestamp>, D::Error> {
        BTreeMap::<String, String>::deserialize(input)?
            .into_iter()
            .map(|(id, at)| {
                let stamp = at.parse::<Timestamp>().map_err(|_| {
                    <D::Error as serde::de::Error>::custom("invalid provider deadline")
                })?;
                Ok((id, stamp))
            })
            .collect()
    }
}

impl GatewaySettings {
    /// Read only the public discovery field, without opening any writable stores.
    pub fn discovery(root: &std::path::Path) -> std::io::Result<Self> {
        let Some(bytes) = crate::fs_store::read(&root.join("settings.json"))? else {
            return Ok(Self::default());
        };
        #[derive(Deserialize)]
        struct Public {
            #[serde(default)]
            port: u16,
        }
        let public: Public =
            serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))?;
        Ok(Self {
            port: public.port,
            ..Self::default()
        })
    }
    /// A display hint only. Read the one legacy field without opening a writable
    /// gateway store. Ambiguous or malformed input always leaves amounts in USD.
    pub fn display_cny(root: &std::path::Path) -> bool {
        use serde::de::{Deserializer, IgnoredAny, MapAccess, Visitor};
        struct Currency;
        impl<'de> Visitor<'de> for Currency {
            type Value = bool;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("settings object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
                let mut cny = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key.eq_ignore_ascii_case("currency") {
                        cny = Some(map.next_value::<String>()? == "cny" && cny.is_none());
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(cny.unwrap_or(false))
            }
        }
        let Ok(Some(bytes)) = crate::fs_store::read(&root.join("settings.json")) else {
            return false;
        };
        let mut json = serde_json::Deserializer::from_slice(
            bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
        );
        matches!(json.deserialize_map(Currency), Ok(true)) && json.end().is_ok()
    }

    fn legacy_quota_reads_asked(root: &std::path::Path) -> bool {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct LegacyUsage {
            quota_reads: Option<String>,
        }
        crate::fs_store::read(&root.join("settings.json"))
            .ok()
            .flatten()
            .and_then(|bytes| {
                serde_json::from_slice::<LegacyUsage>(
                    bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
                )
                .ok()
            })
            .and_then(|settings| settings.quota_reads)
            .is_some_and(|mode| mode == "asked")
    }

    pub fn listen_port(&self) -> u16 {
        if self.port == 0 { 3425 } else { self.port }
    }

    pub fn classify_wait(&self) -> Duration {
        let seconds = if self.classify_timeout <= 0 {
            8
        } else {
            self.classify_timeout.min(60)
        };
        Duration::from_secs(seconds as u64)
    }

    pub fn group_defaults(&self) -> groups::Defaults {
        groups::Defaults {
            first_token: self.group_first_token,
            patience: self.group_patience,
            sink: self.group_sink,
            fallback: self.fallback.clone(),
        }
    }
}
