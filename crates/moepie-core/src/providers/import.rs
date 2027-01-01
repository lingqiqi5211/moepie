//! Import is a local preview. Never fetch the wrapper, the icon or a model list.
use super::{
    Endpoints, JsonFields, ProviderError as Error, ProviderSet, ProviderSettings, presets,
};
use crate::migrate::attribution::reserved;
use std::collections::BTreeMap;
use url::{Host, Url};

pub fn provider_slug(name: &str) -> String {
    crate::routes::groups::refs::slug(name, false)
}

enum Link<'a> {
    Direct(&'a str),
    Wrapped(&'a str),
}

fn classify(link: &str) -> Option<Link<'_>> {
    let (scheme, rest) = link.split_once(':')?;
    if scheme.eq_ignore_ascii_case("magpie") || scheme.eq_ignore_ascii_case("moepie") {
        return Some(Link::Direct(rest));
    }
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    // Compare the raw authority. URL normalization discards :443 and empty userinfo.
    let (origin, fragment) = rest.split_once('#')?;
    let host = origin.strip_prefix("//")?.strip_suffix("/import")?;
    host.eq_ignore_ascii_case("usemagpie.ai")
        .then_some(Link::Wrapped(fragment))
}

/// Recognize a link supplied in place of the import command. The payload is
/// validated separately, so even a malformed secret stays out of diagnostics.
pub fn is_link(link: &str) -> bool {
    match classify(link) {
        Some(Link::Direct(rest)) => rest.starts_with("//") || rest.starts_with("import?"),
        Some(Link::Wrapped(_)) => true,
        None => false,
    }
}

fn query(link: &str) -> Result<&str, Error> {
    if link.len() > 65536 || link.chars().any(char::is_control) || link.contains('\\') {
        return Err(Error::Invalid);
    }
    let rest = match classify(link.trim()).ok_or(Error::Invalid)? {
        Link::Direct(rest) => rest,
        Link::Wrapped(fragment) => match classify(fragment) {
            Some(Link::Direct(rest)) => rest,
            None if !fragment.contains('#')
                && fragment.split('&').all(|field| {
                    field
                        .split_once('=')
                        .is_some_and(|(key, _)| !key.is_empty() && !key.contains([':', '/', '?']))
                }) =>
            {
                return Ok(fragment);
            }
            _ => return Err(Error::Invalid),
        },
    };
    let (action, params) = rest.split_once('?').ok_or(Error::Invalid)?;
    if action.trim_matches('/') != "import" || params.contains('#') {
        return Err(Error::Invalid);
    }
    Ok(params)
}

fn local(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(s)) => s == "localhost" || s.ends_with(".local"),
        Some(Host::Ipv4(ip)) => ip.is_loopback() || ip.is_private(),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unique_local()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v| v.is_loopback() || v.is_private())
        }
        None => false,
    }
}

fn checked(value: &str) -> Result<Url, Error> {
    let url = Url::parse(value).map_err(|_| Error::Endpoint)?;
    let authority = value
        .split_once("://")
        .ok_or(Error::Endpoint)?
        .1
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || value.contains('\\')
        || url.host().is_none()
        || value.chars().any(char::is_control)
        || url.fragment().is_some()
    {
        return Err(Error::Endpoint);
    }
    Ok(url)
}

fn endpoint(raw: Option<&str>) -> Result<Option<String>, Error> {
    let Some(value) = raw else { return Ok(None) };
    let url = checked(value)?;
    if url.query().is_some() || !(url.scheme() == "https" || url.scheme() == "http" && local(&url))
    {
        return Err(Error::Endpoint);
    }
    Ok(Some(value.trim_end_matches('/').to_owned()))
}

fn put(fields: &mut JsonFields, key: &str, value: &str) -> Result<(), Error> {
    fields.insert(
        key.into(),
        serde_json::value::to_raw_value(value).map_err(|_| Error::Invalid)?,
    );
    Ok(())
}

struct Fields(BTreeMap<String, String>);
impl Fields {
    fn get(&self, key: &str) -> Option<&str> {
        self.0
            .get(key)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
    }
    fn custom(&self) -> Result<ProviderSettings, Error> {
        let name = self.get("name").ok_or(Error::Id)?;
        let mut p = ProviderSettings::new(provider_slug(name));
        p.name = name.into();
        p.endpoints = Endpoints {
            chat: endpoint(self.get("chat"))?,
            responses: endpoint(self.get("responses"))?,
            anthropic: endpoint(self.get("anthropic"))?,
            gemini: endpoint(self.get("gemini"))?,
        };
        if let Some(c) = self.get("catalog") {
            let id = c.to_lowercase();
            if provider_slug(&id) == id {
                put(&mut p.discovery, "catalog", &id)?;
                if let Some(icon) = presets().icon_for_catalog(&id) {
                    put(&mut p.display, "icon", icon)?;
                }
            }
        }
        for (param, field) in [("website", "website"), ("keys", "keysUrl")] {
            if let Some(value) = self.get(param)
                && checked(value).is_ok_and(|u| u.scheme() == "https")
            {
                put(&mut p.display, field, value)?;
            }
        }
        Ok(p)
    }
}

fn authority(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    Some(url[url::Position::BeforeHost..url::Position::AfterPort].to_owned())
}
fn host_id(raw: &str) -> Option<String> {
    let url = Url::parse(raw)
        .or_else(|_| Url::parse(&format!("https://{raw}")))
        .ok()?;
    let name = url.domain()?;
    let mut labels = name.rsplit_once('.').map_or(name, |(head, _)| head);
    while let Some(("api" | "www", rest)) = labels.split_once('.') {
        labels = rest;
    }
    let id = provider_slug(labels);
    (!id.is_empty()).then_some(id)
}

fn check_new_id(id: &str) -> Result<(), Error> {
    if id.eq_ignore_ascii_case("auto") || id.contains(['#', '@']) {
        return Err(Error::Id);
    }
    Ok(())
}

impl ProviderSet {
    /// Validate the draft without opening a writable file. Use the normalized
    /// host and key, so adding a second label cannot split usage by accident.
    pub fn prepare_add(&self, p: &mut ProviderSettings) -> Result<(), Error> {
        if p.id.is_empty() {
            p.id = provider_slug(&crate::termsafe::line(&p.name));
        }
        if p.id.is_empty() {
            p.id = p
                .endpoints
                .urls()
                .find_map(host_id)
                .unwrap_or_else(|| "custom".into());
        }
        check_new_id(&p.id)?;
        p.id = self.free_provider_id(&p.id);
        p.validate()?;
        p.check_project_save()?;
        let key = p.keys.first().map(|k| k.secret());
        for prior in &self.providers {
            if prior.account_only || prior.headers != p.headers {
                continue;
            }
            let matches = key.map_or(prior.keys.is_empty(), |s| {
                prior.keys.iter().any(|k| k.secret() == s)
            });
            if matches
                && p.endpoints.urls().filter_map(authority).any(|host| {
                    prior
                        .endpoints
                        .urls()
                        .chain(prior.decide.as_deref())
                        .filter_map(authority)
                        .any(|h| h == host)
                })
            {
                return Err(Error::Exists);
            }
        }
        let base = p.name.clone();
        for n in 2.. {
            if !self
                .providers
                .iter()
                .any(|old| old.name.eq_ignore_ascii_case(&p.name))
            {
                break;
            }
            p.name = format!("{base} {n}");
        }
        Ok(())
    }

    fn subscription(&self, id: &str) -> bool {
        reserved(id) || self.get(id).is_some_and(|p| p.account_only)
    }

    pub fn free_provider_id(&self, base: &str) -> String {
        let mut candidate = base.to_owned();
        for n in 2.. {
            if !self.subscription(&candidate)
                && self.get(&candidate).is_none()
                && candidate != "magpie"
            {
                break;
            }
            candidate = format!("{base}-{n}");
        }
        candidate
    }

    /// Resolve reserved names against this exact preview snapshot. The writer
    /// must compare the previewed provider revision when replacing an entry.
    pub fn parse_import(&self, link: &str) -> Result<ProviderSettings, Error> {
        let mut fields = Fields(BTreeMap::new());
        for (i, (k, v)) in url::form_urlencoded::parse(query(link)?.as_bytes()).enumerate() {
            if i >= 64 || v.contains('\u{fffd}') || k != "name" && v.chars().any(char::is_control) {
                return Err(Error::Invalid);
            }
            let value = if k == "name" {
                crate::termsafe::line(&v)
            } else {
                v.trim().to_owned()
            };
            fields.0.entry(k.into_owned()).or_insert(value);
        }
        let mut p = if let Some(preset) = fields.get("preset") {
            let p = ProviderSettings::from_preset(&preset.to_lowercase(), fields.get("region"))?;
            if p.is_vertex() {
                return Err(Error::Preset);
            }
            p
        } else {
            fields.custom()?
        };
        if let Some(icon) = fields.get("icon") {
            let url = checked(icon)?;
            if url.scheme() != "https" || local(&url) {
                return Err(Error::Endpoint);
            }
        }
        if let Some(id) = fields.get("id") {
            check_new_id(id)?;
            p.id = provider_slug(id);
        }
        check_new_id(&p.id)?;
        if p.id.is_empty() || p.id == "magpie" {
            return Err(Error::Id);
        }
        if self.subscription(&p.id) {
            p.id = self.free_provider_id(&p.id);
        }
        if let Some(name) = fields.get("name") {
            p.name = name.into();
        }
        p.name.truncate(p.name.floor_char_boundary(80));
        if let Some(key) = fields.get("key") {
            if key.len() > 4096 {
                return Err(Error::Key);
            }
            p.add_key(key, None)?;
        }
        if let Some(models) = fields.get("models") {
            p.models = models
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(200)
                .map(str::to_owned)
                .collect();
        }
        p.validate()?;
        Ok(p)
    }
}
