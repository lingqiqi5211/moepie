//! Provider settings and the read-only input format for `serve --config`.

mod addresses;
#[doc(hidden)]
pub mod client_shapes;
pub(crate) mod config;
mod diagnostics;
mod icon;
pub mod import;
pub use import::provider_slug;
mod keys;
mod local;
mod plans;
mod presets;
pub(crate) mod remote;
mod request;
mod settings;
mod tls;
pub use tls::ProviderTls;
pub(crate) mod store;

pub mod probe;
pub mod vertex;
pub use keys::split_keys;
pub use local::address_of;
pub use presets::{Preset, PresetChoice, PresetKind, PresetRegion, Presets, presets};
pub use request::Conversation;

/// A proxy decoding this path once or twice could change its segment boundaries.
#[doc(hidden)]
pub fn encoded_separator(path: &str) -> bool {
    path.as_bytes()
        .windows(3)
        .any(|part| matches!(part, b"%2f" | b"%2F" | b"%5c" | b"%5C" | b"%25"))
}
pub use settings::*;
pub use store::ProviderFile;

use std::{collections::HashSet, path::Path, sync::Arc};

use serde::Deserialize;
use thiserror::Error;
use url::{Host, Url};

use crate::fs_store;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot read the gateway configuration")]
    Read,
    // serde errors can quote a value, including a credential.
    #[error("invalid gateway configuration at line {line}, column {column}")]
    Syntax { line: usize, column: usize },
    #[error("invalid or duplicate provider id at provider {0}")]
    Id(usize),
    #[error("invalid or missing API base URL at provider {0} (use HTTPS or loopback HTTP)")]
    Endpoint(usize),
    #[error("invalid key at provider {0}")]
    Key(usize),
    #[error("invalid or duplicate model at provider {0}")]
    Models(usize),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    providers: Vec<ProviderConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderConfig {
    id: String,
    name: Option<String>,
    chat: Option<String>,
    responses: Option<String>,
    anthropic: Option<String>,
    gemini: Option<String>,
    key: Option<String>,
    models: Vec<String>,
}

// Deliberately not Debug or Serialize. Only selected fields are public on the wire.
pub struct Provider {
    pub id: String,
    pub name: String,
    /// The caller may invoke a group without knowing its underlying member.
    pub hide_identity: bool,
    pub chat: Option<Url>,
    pub responses: Option<Url>,
    pub anthropic: Option<Url>,
    pub gemini: Option<Url>,
    pub signatures: Option<Arc<fs_store::Signatures>>,
    key: Option<String>,
}

impl Provider {
    pub fn key(&self) -> Option<&str> {
        self.key.as_deref()
    }
}

pub struct Model {
    pub id: String,
    pub upstream: String,
    pub provider: Arc<Provider>,
}

/// Explicit --config input. No lookup or routing state lives here.
pub struct GatewayConfig {
    pub providers: ProviderSet,
    pub signatures: Option<Arc<fs_store::Signatures>>,
}
impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            providers: ProviderSet {
                version: 1,
                providers: Vec::new(),
            },
            signatures: None,
        }
    }
}
impl GatewayConfig {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let bytes = fs_store::read(path)
            .map_err(|_| ConfigError::Read)?
            .ok_or(ConfigError::Read)?;
        let dir = path
            .parent()
            .map(|p| Arc::new(fs_store::Signatures::new(p)));
        Self::parse_with_store(&bytes, dir)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, ConfigError> {
        Self::parse_with_store(bytes, None)
    }

    fn parse_with_store(
        bytes: &[u8],
        signatures: Option<Arc<fs_store::Signatures>>,
    ) -> Result<Self, ConfigError> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let config: Config = serde_json::from_slice(bytes).map_err(|e| ConfigError::Syntax {
            line: e.line(),
            column: e.column(),
        })?;
        let mut providers = Vec::new();
        let mut ids = HashSet::new();
        for (i, p) in config.providers.into_iter().enumerate() {
            let n = i + 1;
            if !valid_name(&p.id) || p.id.contains('/') || !ids.insert(p.id.clone()) {
                return Err(ConfigError::Id(n));
            }
            let mut settings = ProviderSettings::new(p.id);
            if let Some(name) = p.name.filter(|s| !s.trim().is_empty()) {
                settings.name = name;
            }
            settings.endpoints = Endpoints {
                chat: p.chat,
                responses: p.responses,
                anthropic: p.anthropic,
                gemini: p.gemini,
            };
            Provider::selected(&settings, None, None)
                .filter(Provider::encrypted)
                .ok_or(ConfigError::Endpoint(n))?;
            if let Some(key) = p.key.filter(|s| !s.is_empty()) {
                if !key.bytes().all(|b| b.is_ascii_graphic()) {
                    return Err(ConfigError::Key(n));
                }
                settings
                    .add_keys(&[&key], None)
                    .map_err(|_| ConfigError::Key(n))?;
                settings.keys[0].id = "default".into();
            } else {
                settings.anonymous = true;
            }
            let mut seen = HashSet::new();
            if p.models.iter().any(|m| !valid_name(m) || !seen.insert(m)) {
                return Err(ConfigError::Models(n));
            }
            settings.models = p.models;
            providers.push(settings);
        }
        Ok(Self {
            providers: ProviderSet {
                version: 1,
                providers,
            },
            signatures,
        })
    }
}

impl Provider {
    /// Reply metadata for a host-signed request. Only the account adapter
    /// may choose its destination. No endpoint or secret is inherited.
    pub fn account(p: &ProviderSettings, signatures: Option<Arc<fs_store::Signatures>>) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            hide_identity: false,
            chat: None,
            responses: None,
            anthropic: None,
            gemini: None,
            signatures,
            key: None,
        }
    }

    pub fn selected(
        p: &ProviderSettings,
        key: Option<&ProviderKey>,
        signatures: Option<Arc<fs_store::Signatures>>,
    ) -> Option<Self> {
        let e = key.map_or_else(|| p.endpoints.clone(), |k| p.endpoints_for(k));
        let resolve = |base: Option<String>, path: &[&str]| match base {
            Some(s) => endpoint(&s, path).map(Some),
            None => Some(None),
        };
        let chat = resolve(e.chat, &["chat", "completions"])?;
        let responses = resolve(e.responses, &["responses"])?;
        let anthropic = resolve(
            e.anthropic.map(|s| {
                let base = s.trim().trim_end_matches('/');
                base.strip_suffix("/v1/messages")
                    .or_else(|| base.strip_suffix("/v1"))
                    .unwrap_or(base)
                    .to_owned()
            }),
            &["v1", "messages"],
        )?;
        let gemini = resolve(e.gemini.map(gemini_base), &["models"])?;
        if chat.is_none() && responses.is_none() && anthropic.is_none() && gemini.is_none() {
            return None;
        }
        Some(Self {
            name: p.name.clone(),
            hide_identity: false,
            id: p.id.clone(),
            key: key
                .map(ProviderKey::secret)
                .or_else(|| p.anonymous_fallback())
                .map(Into::into),
            chat,
            responses,
            anthropic,
            gemini,
            signatures,
        })
    }
    /// A fixed catalog permits plain HTTP to this machine only. Saved
    /// providers may use it anywhere, as model servers on a LAN do.
    fn encrypted(&self) -> bool {
        [&self.chat, &self.responses, &self.anthropic, &self.gemini]
            .into_iter()
            .flatten()
            .all(|url| {
                url.scheme() == "https"
                    || match url.host() {
                        Some(Host::Domain(name)) => name == "localhost",
                        Some(Host::Ipv4(ip)) => ip.is_loopback(),
                        Some(Host::Ipv6(ip)) => ip.is_loopback(),
                        None => false,
                    }
            })
    }
}

fn gemini_base(input: String) -> String {
    let mut base = input.trim().trim_end_matches('/').to_owned();
    if !base.contains("://") && !base.is_empty() {
        base.insert_str(0, "https://");
    }
    let Ok(url) = Url::parse(&base) else {
        return base;
    };
    let path = url.path();
    if let Some((prefix, tail)) = path.rsplit_once("/models")
        && (tail.is_empty() || tail.strip_prefix('/').is_some_and(|p| !p.contains('/')))
    {
        let mut base = url.clone();
        base.set_path(if prefix.is_empty() { "/v1beta" } else { prefix });
        base.set_query(None);
        base.set_fragment(None);
        return base.into();
    }
    if path == "/" && url.query().is_none() && url.fragment().is_none() {
        base.push_str("/v1beta");
    }
    base
}

fn valid_name(id: &str) -> bool {
    !id.chars().any(|c| c.is_control() || c.is_whitespace())
        && id
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

fn endpoint(base: &str, path: &[&str]) -> Option<Url> {
    let mut url = Url::parse(base).ok()?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    url.path_segments_mut().ok()?.pop_if_empty().extend(path);
    Some(url)
}
