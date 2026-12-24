use url::{Position, Url};

use super::{
    Endpoints, Preset, PresetRegion, Protocol, ProviderError, ProviderKey, ProviderSettings,
    presets,
};

impl Preset {
    /// Exact URLs outrank a mirror with the same path. Ties keep picker order.
    pub fn region_for(&self, endpoints: &Endpoints) -> Option<&PresetRegion> {
        let mut best = None;
        let mut top = 0;
        for r in &self.regions {
            let mut score = 0;
            for (actual, original) in pairs(endpoints, r) {
                if actual.eq_ignore_ascii_case(original) {
                    score += 4;
                } else if path(actual) == path(original) {
                    score += if authority(actual).eq_ignore_ascii_case(authority(original)) {
                        3
                    } else {
                        1
                    };
                }
            }
            if score > top {
                top = score;
                best = Some(r);
            }
        }
        best
    }
}

fn path(base: &str) -> &str {
    base.split_once("://")
        .and_then(|(_, host)| host.split_once('/'))
        .map_or("", |(_, path)| path)
}

fn pairs<'a>(
    endpoints: &'a Endpoints,
    r: &'a PresetRegion,
) -> impl Iterator<Item = (&'a str, &'a str)> {
    [
        (&endpoints.chat, &r.chat),
        (&endpoints.responses, &r.responses),
        (&endpoints.anthropic, &r.anthropic),
    ]
    .into_iter()
    .filter_map(|(a, b)| a.as_deref().zip(b.as_deref()))
}

impl ProviderSettings {
    fn key_preset(&self) -> Option<&'static Preset> {
        presets()
            .get(self.preset.as_deref()?)
            .filter(|p| p.key_plans)
    }

    pub fn set_key_plan(&mut self, id: &str, plan: Option<&str>) -> Result<(), ProviderError> {
        let mut choice = plan.filter(|name| !name.is_empty());
        if let Some(name) = choice {
            let p = self.key_preset().ok_or(ProviderError::Preset)?;
            if !p.regions.iter().any(|r| r.id == name) {
                return Err(ProviderError::Preset);
            }
            if p.region_for(&self.endpoints).is_some_and(|r| r.id == name) {
                choice = None;
            }
        }
        self.key_mut(id)?.plan = choice.map(str::to_owned);
        Ok(())
    }

    /// No selection, removed plan or non-plan preset follows the provider.
    pub fn key_region(&self, key: &ProviderKey) -> Option<&'static PresetRegion> {
        let plan = key.plan.as_deref()?;
        let p = self.key_preset()?;
        let r = p.regions.iter().find(|r| r.id == plan)?;
        if p.region_for(&self.endpoints)
            .is_some_and(|cur| cur.id == plan)
        {
            return None;
        }
        Some(r)
    }

    pub fn plans_mixed(&self, now: jiff::Timestamp) -> bool {
        self.enabled_keys(now)
            .any(|key| self.key_region(key).is_some())
    }

    /// Resolve configuration only. The router decides what to do if the
    /// protocol restriction leaves no usable endpoint.
    pub fn endpoints_for(&self, key: &ProviderKey) -> Endpoints {
        let mut endpoints = self.endpoints.clone();
        if let Some(region) = self.key_region(key) {
            endpoints.chat.clone_from(&region.chat);
            endpoints.responses.clone_from(&region.responses);
            endpoints.anthropic.clone_from(&region.anthropic);
            if let Some(origin) = self.mirror_origin() {
                for base in [
                    &mut endpoints.chat,
                    &mut endpoints.responses,
                    &mut endpoints.anthropic,
                ]
                .into_iter()
                .flatten()
                {
                    *base = match path(base) {
                        "" => origin.clone(),
                        suffix => format!("{origin}/{suffix}"),
                    };
                }
            }
        }
        if let Some(only) = key.protocol {
            for (protocol, url) in [
                (Protocol::Chat, &mut endpoints.chat),
                (Protocol::Responses, &mut endpoints.responses),
                (Protocol::Anthropic, &mut endpoints.anthropic),
                (Protocol::Gemini, &mut endpoints.gemini),
            ] {
                if protocol != only {
                    *url = None;
                }
            }
        }
        endpoints
    }

    fn mirror_origin(&self) -> Option<String> {
        let provider = self.key_preset()?;
        let actual = match provider.region_for(&self.endpoints) {
            Some(r) => pairs(&self.endpoints, r).next()?.0,
            // Unknown custom paths still belong to the user's mirror.
            None => self.endpoints.urls().next()?,
        };
        let url = Url::parse(actual).ok()?;
        // Never rehost another region's key onto an official host, even
        // when a custom path prevents recognizing the current region.
        let official = provider.regions.iter().any(|r| {
            [&r.chat, &r.responses, &r.anthropic]
                .into_iter()
                .flatten()
                .any(|base| authority(base).eq_ignore_ascii_case(authority(actual)))
        });
        (!official).then(|| url[..Position::BeforePath].to_owned())
    }
}

fn authority(base: &str) -> &str {
    // Keep explicit ports, including default ports normalized away by Url.
    base.split_once("://")
        .map_or(base, |(_, rest)| rest)
        .split('/')
        .next()
        .unwrap_or_default()
}
