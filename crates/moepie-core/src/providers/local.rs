use super::{Preset, PresetKind, ProviderError, ProviderSettings};
use url::{Position, Url};

/// The first usable origin, for the address editor.
pub fn address_of<'a>(urls: impl IntoIterator<Item = &'a str>) -> Option<String> {
    urls.into_iter().find_map(|raw| {
        let url = Url::parse(raw).ok()?;
        url.host()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        Some(url.origin().ascii_serialization())
    })
}

impl Preset {
    pub fn at_address(&self, address: &str) -> Result<ProviderSettings, ProviderError> {
        if self.kind != PresetKind::Local {
            return Err(ProviderError::Preset);
        }
        let mut p = ProviderSettings::from_preset(&self.id, None)?;
        p.at_address(address)?;
        Ok(p)
    }
}

impl ProviderSettings {
    /// Preserve each protocol's own path. Publish only after all URLs parse.
    pub fn at_address(&mut self, address: &str) -> Result<(), ProviderError> {
        let address = address.trim();
        if address.is_empty() {
            return Ok(());
        }
        let raw = if address.contains("://") {
            address.into()
        } else {
            format!("http://{address}")
        };
        let url = Url::parse(&raw).map_err(|_| ProviderError::Endpoint)?;
        if raw.contains([' ', '\t', '\r', '\n', '\\'])
            || raw
                .split_once("://")
                .is_none_or(|(_, s)| s.starts_with('/'))
            || !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || url.port() == Some(0)
        {
            return Err(ProviderError::Endpoint);
        }
        let origin = url.origin().ascii_serialization();
        let mut ep = self.endpoints.clone();
        let mut decide = self.decide.clone();
        for base in [
            &mut ep.chat,
            &mut ep.responses,
            &mut ep.anthropic,
            &mut ep.gemini,
            &mut decide,
        ]
        .into_iter()
        .flatten()
        {
            let old = Url::parse(base).map_err(|_| ProviderError::Endpoint)?;
            if old.host().is_none() || !matches!(old.scheme(), "http" | "https") {
                return Err(ProviderError::Endpoint);
            }
            let path = &old[Position::BeforePath..];
            *base = format!("{origin}{}", if path == "/" { "" } else { path });
        }
        self.endpoints = ep;
        self.decide = decide;
        Ok(())
    }
}
