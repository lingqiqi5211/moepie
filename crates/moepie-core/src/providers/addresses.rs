//! Complete missing configuration from known addresses. This does not choose
//! a model's protocol, sign a request or contact the host.

use serde::Deserialize;
use url::{Position, Url};

use super::{Endpoints, ProviderSettings};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct AddressRules {
    resource_preset: String,
    resource_hosts: Vec<String>,
    resource_path: String,
    runtime: Regional,
    mantle: Regional,
    gateway_host: String,
    gateways: Vec<Gateway>,
}

#[derive(Default, Deserialize)]
struct Regional(String, String, String);

impl Regional {
    fn matches(&self, url: &Url) -> bool {
        url.domain()
            .and_then(|h| h.strip_prefix(&self.1))
            .and_then(|s| s.strip_suffix(&self.2))
            .is_some_and(|region| !region.is_empty() && !region.contains('.'))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Gateway {
    roots: Vec<String>,
    catalog: String,
    gemini: String,
    split_preset: Option<String>,
    split_root: Option<String>,
}

impl AddressRules {
    fn resource_host(&self, host: &str) -> bool {
        self.resource_hosts
            .iter()
            .any(|suffix| host.len() > suffix.len() && host.ends_with(suffix))
    }

    /// A short resource name is meaningful only on the corresponding preset.
    pub(super) fn resource(&self, url: &Url, preset: Option<&str>) -> Option<String> {
        let host = url.domain()?;
        let mut authority = url[Position::BeforeHost..Position::AfterPort].to_owned();
        if !host.contains('.')
            && host != "localhost"
            && url.port().is_none()
            && preset == Some(&self.resource_preset)
        {
            authority.push_str(self.resource_hosts.first()?);
        } else if !self.resource_host(host) {
            return None;
        }
        Some(format!("https://{authority}{}", self.resource_path))
    }

    pub(super) fn complete(&self, p: &mut ProviderSettings) {
        let urls = &mut p.endpoints;
        let preset = p.preset.as_deref();
        if let Some(base) = urls.chat.as_ref().or(urls.responses.as_ref())
            && let Ok(url) = Url::parse(base)
        {
            if url.domain().is_some_and(|host| self.resource_host(host)) {
                let base = base.clone();
                urls.chat.get_or_insert_with(|| base.clone());
                urls.responses.get_or_insert(base);
                return;
            }
            if (self.runtime.matches(&url) || preset == Some(&self.runtime.0))
                && url.path().ends_with("/openai/v1")
                && urls.responses.is_none()
            {
                urls.responses.clone_from(&urls.chat);
            }
        }
        if preset.is_none_or(|id| id == self.mantle.0) {
            let regional = [&urls.chat, &urls.responses, &urls.anthropic]
                .into_iter()
                .flatten()
                .filter_map(|base| Url::parse(base).ok())
                .find(|url| self.mantle.matches(url));
            if let Some(url) = regional {
                let origin = &url[..Position::BeforePath];
                for base in [&mut urls.chat, &mut urls.responses].into_iter().flatten() {
                    if *base == format!("{origin}/openai/v1") {
                        *base = format!("{origin}/v1");
                    }
                }
                let chat = urls.chat.get_or_insert_with(|| format!("{origin}/v1"));
                urls.responses.get_or_insert_with(|| chat.clone());
                urls.anthropic
                    .get_or_insert_with(|| format!("{origin}/anthropic"));
                return;
            }
        }
        let selected = urls.urls().find_map(|base| self.gateway(base));
        if let Some((gateway, url, root)) = selected {
            gateway.fill(urls, preset, &url, root);
            p.discovery.entry("catalog".into()).or_insert_with(|| {
                serde_json::value::to_raw_value(&gateway.catalog).expect("catalog is a string")
            });
        }
    }

    fn gateway(&self, base: &str) -> Option<(&Gateway, Url, &str)> {
        let url = Url::parse(base).ok()?;
        let host = url.domain()?.trim_end_matches('.');
        if host != self.gateway_host && !host.ends_with(&format!(".{}", self.gateway_host)) {
            return None;
        }
        for g in &self.gateways {
            for root in &g.roots {
                if matches!(
                    url.path().strip_prefix(root),
                    Some("" | "/v1" | "/openai/v1" | "/anthropic" | "/google/v1beta")
                ) {
                    return Some((g, url, root));
                }
            }
        }
        None
    }
}

impl Gateway {
    fn fill(&self, urls: &mut Endpoints, preset: Option<&str>, url: &Url, root: &str) {
        let origin = &url[..Position::BeforePath];
        let google = self.split_root.as_deref().unwrap_or(root);
        let split = self.split_root.as_deref() == Some(root)
            && (self.split_preset.as_deref() == preset
                || urls.urls().any(|base| {
                    base.strip_prefix(origin)
                        .and_then(|path| path.strip_prefix(root))
                        .is_some_and(|tail| {
                            matches!(tail, "/openai/v1" | "/anthropic" | "/google/v1beta")
                        })
                }));
        let chat = if split { "/openai/v1" } else { "/v1" };
        let messages = if split { "/anthropic" } else { "" };
        for base in [&mut urls.chat, &mut urls.responses] {
            base.get_or_insert_with(|| format!("{origin}{root}{chat}"));
        }
        urls.anthropic
            .get_or_insert_with(|| format!("{origin}{root}{messages}"));
        urls.gemini
            .get_or_insert_with(|| format!("{origin}{google}{}", self.gemini));
    }
}
