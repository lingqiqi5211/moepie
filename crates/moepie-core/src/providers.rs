//! Provider settings and the separate read-only catalog for `serve --config`.

mod addresses;
pub(crate) mod config;
mod diagnostics;
mod keys;
mod local;
mod plans;
mod presets;
pub(crate) mod remote;
mod request;
mod settings;
pub(crate) mod store;

pub mod vertex;
pub use keys::split_keys;
pub use local::address_of;
pub use presets::{Preset, PresetChoice, PresetKind, PresetRegion, Presets, presets};
pub use request::Conversation;
pub use settings::*;
pub use store::ProviderFile;

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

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

#[derive(Default)]
pub struct Catalog {
    models: Vec<Model>,
    qualified: HashMap<String, usize>,
    bare: HashMap<String, usize>,
}

impl Catalog {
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
        let mut catalog = Self::default();
        let mut ids = HashSet::new();
        for (i, p) in config.providers.into_iter().enumerate() {
            let number = i + 1;
            if !valid_name(&p.id) || p.id.contains('/') || !ids.insert(p.id.clone()) {
                return Err(ConfigError::Id(number));
            }
            let resolve = |base: Option<String>, path: &[&str]| {
                base.map(|s| endpoint(&s, path).ok_or(ConfigError::Endpoint(number)))
                    .transpose()
            };
            let chat = resolve(p.chat, &["chat", "completions"])?;
            let responses = resolve(p.responses, &["responses"])?;
            let anthropic = resolve(
                p.anthropic.map(|s| {
                    let base = s.trim().trim_end_matches('/');
                    base.strip_suffix("/v1/messages")
                        .or_else(|| base.strip_suffix("/v1"))
                        .unwrap_or(base)
                        .to_owned()
                }),
                &["v1", "messages"],
            )?;
            let gemini = resolve(p.gemini.map(gemini_base), &["models"])?;
            if chat.is_none() && responses.is_none() && anthropic.is_none() && gemini.is_none() {
                return Err(ConfigError::Endpoint(number));
            }
            if p.key
                .as_ref()
                .is_some_and(|key| key.bytes().any(|b| !b.is_ascii_graphic()))
            {
                return Err(ConfigError::Key(number));
            }
            let provider = Arc::new(Provider {
                name: p
                    .name
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| p.id.clone()),
                id: p.id,
                key: p.key.filter(|s| !s.is_empty()),
                chat,
                responses,
                anthropic,
                gemini,
                signatures: signatures.clone(),
            });
            for upstream in p.models {
                let id = format!("{}/{upstream}", provider.id);
                let index = catalog.models.len();
                if !valid_name(&upstream) || catalog.qualified.insert(id.clone(), index).is_some() {
                    return Err(ConfigError::Models(number));
                }
                // A bare id goes to the first provider in configuration order.
                catalog.bare.entry(upstream.clone()).or_insert(index);
                catalog.models.push(Model {
                    id,
                    upstream,
                    provider: provider.clone(),
                });
            }
        }
        Ok(catalog)
    }

    pub fn models(&self) -> &[Model] {
        &self.models
    }

    pub fn lookup(&self, id: &str) -> Option<&Model> {
        self.qualified.get(id).map(|&i| &self.models[i])
    }

    pub fn resolve(&self, id: &str) -> Option<&Model> {
        self.lookup(id)
            .or_else(|| self.bare.get(id).map(|&i| &self.models[i]))
    }
}

// A pasted model endpoint, a list endpoint and a versioned base all
// identify the same provider. Validate the resulting URL like every other API.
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
    let local = match url.host()? {
        Host::Domain(name) => name == "localhost",
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    };
    if !(url.scheme() == "https" || (local && url.scheme() == "http"))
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
