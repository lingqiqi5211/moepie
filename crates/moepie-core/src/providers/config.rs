use std::{collections::HashSet, net::IpAddr};

use jiff::Timestamp;
use sha2::{Digest, Sha256};
use url::{Host, Url};

use super::settings::{FORM, MAX_FIRST_TOKEN, MAX_PATIENCE};
use super::{
    CredentialRef, Endpoints, Protocol, ProviderError, ProviderInput, ProviderSet,
    ProviderSettings, ProviderView, presets,
};

impl ProviderSet {
    pub const VERSION: u32 = 1;

    // Inspect the envelope independently. A newer writer may have replaced
    // every other field, including the shape of `providers` itself.
    pub(super) fn check_version(bytes: &[u8]) -> Result<(), ProviderError> {
        #[derive(serde::Deserialize)]
        struct Envelope {
            version: u64,
        }
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        if bytes.trim_ascii_start().starts_with(b"{")
            && serde_json::from_slice::<Envelope>(bytes)
                .is_ok_and(|e| e.version > u64::from(Self::VERSION))
        {
            return Err(ProviderError::NewerVersion);
        }
        Ok(())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, ProviderError> {
        Self::check_version(bytes)?;
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        if !bytes.trim_ascii_start().starts_with(b"{") {
            return Err(ProviderError::Invalid);
        }
        let mut result: Self = super::diagnostics::decode(bytes)?;
        result.validate()?;
        Ok(result)
    }

    pub fn get(&self, id: &str) -> Option<&ProviderSettings> {
        self.providers.iter().find(|p| p.id == id)
    }

    pub(super) fn validate(&mut self) -> Result<(), ProviderError> {
        if self.version != Self::VERSION {
            return Err(ProviderError::Version.at("version"));
        }
        let mut ids = HashSet::new();
        for (index, p) in self.providers.iter_mut().enumerate() {
            p.validate()
                .map_err(|e| e.at(format!("providers[{index}]")))?;
            if !ids.insert(&p.id) {
                return Err(ProviderError::Id.at(format!("providers[{index}].id")));
            }
        }
        Ok(())
    }
}

impl ProviderSettings {
    pub fn new(id: impl Into<String>) -> Self {
        let id = id.into();
        Self {
            name: id.clone(),
            id,
            enabled: true,
            ..Self::default()
        }
    }

    /// Build a draft. Resource-specific presets still require their own URL.
    pub fn from_preset(id: &str, region: Option<&str>) -> Result<Self, ProviderError> {
        let choice = presets().select(id, region)?;
        let p = choice.preset;
        let mut settings = Self::new(p.id.clone());
        settings.preset = Some(p.id.clone());
        settings.name = p.name.clone();
        settings.endpoints = choice.endpoints;
        settings.decide = choice.decide.map(str::to_owned);
        for (map, field, value) in [
            (&mut settings.discovery, "catalog", choice.catalog),
            (&mut settings.display, "icon", Some(p.icon.as_str())),
        ] {
            if let Some(value) = value {
                map.insert(
                    field.into(),
                    serde_json::value::to_raw_value(value).map_err(|_| ProviderError::Invalid)?,
                );
            }
        }
        for (field, value) in [("website", choice.website), ("keysUrl", choice.keys_url)] {
            if let Some(value) = value {
                settings.display.insert(
                    field.into(),
                    serde_json::value::to_raw_value(value).map_err(|_| ProviderError::Invalid)?,
                );
            }
        }
        Ok(settings)
    }

    /// Region-owned metadata follows the endpoints. Keep a custom catalog
    /// that does not belong to any built-in region of this preset.
    pub fn select_region(&mut self, region: &str) -> Result<(), ProviderError> {
        let id = self.preset.as_deref().ok_or(ProviderError::Preset)?;
        let choice = presets().select(id, Some(region))?;
        let preset = choice.preset;
        let current = self
            .discovery
            .get("catalog")
            .map(|raw| serde_json::from_str::<String>(raw.get()))
            .transpose()
            .map_err(|_| ProviderError::Invalid)?
            .unwrap_or_default();
        let managed = current.is_empty()
            || preset.catalog.as_ref() == Some(&current)
            || preset
                .regions
                .iter()
                .any(|r| r.catalog.as_ref() == Some(&current));
        if managed && preset.regions.iter().any(|r| r.catalog.is_some()) {
            self.discovery.remove("catalog");
            if let Some(catalog) = choice.catalog {
                self.discovery.insert(
                    "catalog".into(),
                    serde_json::value::to_raw_value(catalog).map_err(|_| ProviderError::Invalid)?,
                );
            }
        }
        let region = choice.region.ok_or(ProviderError::Preset)?;
        for (field, explicit, fallback) in [
            ("website", &region.website, choice.website),
            ("keysUrl", &region.keys_url, choice.keys_url),
        ] {
            // An explicit regional link always wins. Without one, reset only
            // a link inherited from another region of this same preset.
            if explicit.is_none() {
                let Some(current) = self
                    .display
                    .get(field)
                    .and_then(|raw| serde_json::from_str::<String>(raw.get()).ok())
                else {
                    continue;
                };
                if !preset.regions.iter().any(|r| {
                    let link = if field == "website" {
                        &r.website
                    } else {
                        &r.keys_url
                    };
                    link.as_ref() == Some(&current)
                }) {
                    continue;
                }
            }
            if let Some(value) = fallback {
                self.display.insert(
                    field.into(),
                    serde_json::value::to_raw_value(value).map_err(|_| ProviderError::Invalid)?,
                );
            } else {
                self.display.remove(field);
            }
        }
        self.endpoints = Endpoints {
            gemini: self.endpoints.gemini.take(),
            ..choice.endpoints
        };
        self.decide = choice.decide.map(str::to_owned);
        Ok(())
    }

    /// Apply an F2 replacement to a copy first. Unmanaged and private settings
    /// are retained, including form options omitted by older clients.
    pub fn apply(&mut self, input: ProviderInput) -> Result<(), ProviderError> {
        let mut next = self.clone();
        next.name = input.name;
        next.enabled = input.enabled;
        next.models = input.models;
        next.endpoints = input.endpoints;
        next.preset = input.preset;
        if let Some(options) = input.options {
            next.options = options;
        }
        if let Some(values) = input.keys {
            next.keys = self.matching_keys(&values)?;
        }
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Full record including private settings, so a manual change also invalidates
    /// an open form. A fresh private generation distinguishes delete/recreate.
    pub fn revision(&self) -> String {
        let bytes =
            serde_json::to_vec(&(&*FORM, self)).expect("provider records contain valid JSON");
        format!("{:x}", Sha256::digest(bytes))
    }

    pub fn view(&self, now: Timestamp) -> ProviderView {
        ProviderView {
            id: self.id.clone(),
            revision: self.revision(),
            name: self.name.clone(),
            enabled: self.enabled,
            ready: self.ready(now),
            endpoints: self.endpoints.clone(),
            models: self.models.clone(),
            preset: self.preset.clone(),
            options: self.options.clone(),
            accounts: Vec::new(),
            credentials: self
                .keys
                .iter()
                .map(|key| CredentialRef {
                    id: key.id.clone(),
                    label: key.label.clone(),
                })
                .collect(),
        }
    }

    /// Select a decision base without changing a stored override.
    pub fn decision_base(&self) -> Option<&str> {
        self.decide.as_deref().or_else(|| {
            presets().default_decision(self.preset.as_deref()?, self.endpoints.chat.as_deref()?)
        })
    }

    /// Readiness and the user's on/off switch are independent. Subscription and
    /// project credentials require their respective sign-in implementations.
    pub fn ready(&self, now: Timestamp) -> bool {
        if self.is_vertex() {
            return !self.account_only && matches!(self.vertex(), Ok(Some(_)));
        }
        if self.account_only
            || self
                .preset
                .as_deref()
                .is_some_and(|id| presets().project_credentials(id))
        {
            return false;
        }
        let mut urls = self
            .endpoints
            .urls()
            .chain(self.decide.as_deref())
            .peekable();
        if urls.peek().is_none() {
            return false;
        }
        self.enabled_keys(now).next().is_some()
            || self
                .preset
                .as_deref()
                .and_then(|id| presets().get(id))
                .is_some_and(|p| p.no_key)
            || self.anonymous
            || urls.all(own_network)
    }

    /// Check a draft only after completing preset and remote endpoints.
    pub fn check_native_compaction(&mut self) -> Result<(), ProviderError> {
        self.normalize_endpoints()?;
        let supported = if self.account_only {
            matches!(self.id.as_str(), "codex" | "copilot")
        } else {
            self.endpoints.responses.is_some()
        };
        supported.then_some(()).ok_or(ProviderError::Options)
    }

    fn normalize_endpoints(&mut self) -> Result<(), ProviderError> {
        if self.is_remote() {
            self.normalize_remote().map_err(|e| e.at("endpoints"))?;
        } else {
            self.endpoints.normalize(self.preset.as_deref())?;
            normalize_base(&mut self.decide, None, None).map_err(|e| e.at("decide"))?;
            presets().addresses.complete(self);
        }
        Ok(())
    }

    pub(super) fn validate(&mut self) -> Result<(), ProviderError> {
        if !super::valid_name(&self.id)
            || self.id.contains('/')
            || matches!(self.id.as_str(), "magpie" | "group")
        {
            return Err(ProviderError::Id.at("id"));
        }
        self.name = crate::termsafe::line(&self.name);
        if self.name.is_empty() {
            self.name.clone_from(&self.id);
        }
        check_models(&self.models)?;
        self.check_keys()?;
        check_proxy(self.proxy.as_deref()).map_err(|e| e.at("proxy"))?;
        self.check_request_fields()?;
        self.normalize_project()?;
        self.normalize_endpoints()?;
        let project = self
            .preset
            .as_deref()
            .is_some_and(|id| presets().project_credentials(id));
        let has_url = self.endpoints.urls().next().is_some() || self.decide.is_some();
        if project && !self.keys.is_empty() {
            return Err(ProviderError::Endpoint.at("keys"));
        }
        if (project || self.account_only) == has_url {
            let field = if self.decide.is_some() {
                "decide"
            } else {
                "endpoints"
            };
            return Err(ProviderError::Endpoint.at(field));
        }
        if let Some(api) = self.base_api.as_deref() {
            let selected = match api {
                "chat" => &self.endpoints.chat,
                "responses" => &self.endpoints.responses,
                "anthropic" => &self.endpoints.anthropic,
                "gemini" => &self.endpoints.gemini,
                "decide" => &self.decide,
                _ => return Err(ProviderError::Endpoint.at("baseAPI")),
            };
            if selected.is_none() {
                self.base_api = None;
            }
        }
        if self.options.first_token_seconds > MAX_FIRST_TOKEN {
            return Err(ProviderError::Options.at("options.firstTokenSeconds"));
        }
        if !(-1..=MAX_PATIENCE).contains(&self.options.patience_seconds) {
            return Err(ProviderError::Options.at("options.patienceSeconds"));
        }
        if !matches!(
            self.auth_header.as_deref(),
            None | Some("" | "x-api-key" | "bearer")
        ) {
            return Err(ProviderError::Options.at("authHeader"));
        }
        Ok(())
    }
}

impl Endpoints {
    pub fn get(&self, protocol: Protocol) -> Option<&str> {
        match protocol {
            Protocol::Chat => self.chat.as_deref(),
            Protocol::Responses => self.responses.as_deref(),
            Protocol::Messages => self.anthropic.as_deref(),
            Protocol::Gemini => self.gemini.as_deref(),
        }
    }

    pub(super) fn urls(&self) -> impl Iterator<Item = &str> {
        [&self.chat, &self.responses, &self.anthropic, &self.gemini]
            .into_iter()
            .filter_map(|v| v.as_deref())
    }

    fn normalize(&mut self, preset: Option<&str>) -> Result<(), ProviderError> {
        for (base, protocol, name) in [
            (&mut self.chat, Protocol::Chat, "endpoints.chat"),
            (
                &mut self.responses,
                Protocol::Responses,
                "endpoints.responses",
            ),
            (
                &mut self.anthropic,
                Protocol::Messages,
                "endpoints.anthropic",
            ),
            (&mut self.gemini, Protocol::Gemini, "endpoints.gemini"),
        ] {
            normalize_base(base, Some(protocol), preset).map_err(|e| e.at(name))?;
        }
        Ok(())
    }
}

pub(super) fn normalize_base(
    value: &mut Option<String>,
    protocol: Option<Protocol>,
    preset: Option<&str>,
) -> Result<(), ProviderError> {
    let Some(raw) = value else { return Ok(()) };
    let base = raw.trim().trim_end_matches('/');
    if base.is_empty() || base.chars().any(char::is_control) || base.contains('\\') {
        return Err(ProviderError::Endpoint);
    }
    let mut base = if base.contains("://") {
        base.to_owned()
    } else {
        format!("https://{base}")
    };
    let url = Url::parse(&base).map_err(|_| ProviderError::Endpoint)?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || base.contains("{WorkspaceId}")
    {
        return Err(ProviderError::Endpoint);
    }
    if matches!(protocol, Some(Protocol::Chat | Protocol::Responses))
        && let Some(resource) = presets().addresses.resource(&url, preset)
    {
        base = resource;
    } else if protocol == Some(Protocol::Gemini) {
        let path = url.path();
        if let Some((_, rest)) = path.rsplit_once("/models")
            && (rest.is_empty()
                || rest
                    .strip_prefix('/')
                    .is_some_and(|tail| !tail.contains('/')))
        {
            base.truncate(
                base.split('?')
                    .next()
                    .unwrap_or_default()
                    .rfind("/models")
                    .ok_or(ProviderError::Endpoint)?,
            );
        } else if url.query().is_some() {
            return Err(ProviderError::Endpoint);
        }
        if Url::parse(&base)
            .map_err(|_| ProviderError::Endpoint)?
            .path()
            == "/"
        {
            base.push_str("/v1beta");
        }
    } else if url.query().is_some() {
        return Err(ProviderError::Endpoint);
    } else if protocol == Some(Protocol::Messages) {
        for suffix in ["/v1/messages", "/v1"] {
            if url.path().ends_with(suffix) && base.ends_with(suffix) {
                base.truncate(base.len() - suffix.len());
                break;
            }
        }
    }
    *raw = base;
    Ok(())
}

pub(super) fn check_models(models: &[String]) -> Result<(), ProviderError> {
    let mut seen = HashSet::new();
    for (i, model) in models.iter().enumerate() {
        if !super::valid_name(model) || !seen.insert(model) {
            return Err(ProviderError::Models.at(format!("models[{i}]")));
        }
    }
    Ok(())
}

pub(crate) fn check_proxy(proxy: Option<&str>) -> Result<(), ProviderError> {
    let Some(value) = proxy else { return Ok(()) };
    if matches!(value, "" | "direct") {
        return Ok(());
    }
    let raw = if value.contains("://") {
        value.to_owned()
    } else {
        format!("http://{value}")
    };
    let url = Url::parse(&raw).map_err(|_| ProviderError::Proxy)?;
    if !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
        || url.host().is_none()
        || value.chars().any(char::is_control)
    {
        return Err(ProviderError::Proxy);
    }
    Ok(())
}

fn own_network(base: &str) -> bool {
    let Ok(url) = Url::parse(base) else {
        return false;
    };
    let ip = match url.host() {
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.');
            return name == "localhost" || name.ends_with(".local");
        }
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).to_canonical(),
        None => return false,
    };
    ip.is_loopback()
        || ip.is_unspecified()
        || match ip {
            IpAddr::V4(ip) => {
                ip.is_private()
                    || ip.is_link_local()
                    || matches!(ip.octets(), [100, 64..=127, _, _])
            }
            IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
        }
}
