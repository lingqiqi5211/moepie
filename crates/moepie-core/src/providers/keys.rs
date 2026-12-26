use std::collections::{HashMap, HashSet};

use jiff::Timestamp;

use super::{
    CredentialInput, Protocol, ProviderError, ProviderKey, ProviderSettings, config::check_models,
    presets,
};

pub(super) fn fresh_id() -> Result<String, ProviderError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| ProviderError::Random)?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

/// Split a paste in first-seen order. Never use this to parse a single secret.
pub fn split_keys(input: &str) -> Vec<&str> {
    let mut seen = HashSet::new();
    input
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | '，' | '；'))
        .map(|s| s.trim_matches(['\'', '"', '`']))
        .filter(|s| !s.is_empty() && seen.insert(*s))
        .collect()
}

fn check_secret(secret: &str) -> Result<(), ProviderError> {
    if secret.is_empty() || secret.chars().any(char::is_control) {
        return Err(ProviderError::Key);
    }
    Ok(())
}

impl ProviderKey {
    fn new(
        secret: &str,
        label: Option<String>,
        protocol: Option<Protocol>,
    ) -> Result<Self, ProviderError> {
        let secret = secret.trim();
        check_secret(secret)?;
        Ok(Self {
            id: fresh_id()?,
            label,
            secret: secret.to_owned(),
            protocol,
            enabled: true,
            weight: 0,
            off_until: None,
            plan: None,
            proxy: None,
            models: None,
            max_concurrency: None,
        })
    }

    // This is the persisted 0.1.x identifier, not a v2 credential ID.
    pub(crate) fn fingerprint(secret: &str) -> String {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(secret.as_bytes()))[..10].to_owned()
    }

    /// Older ledger rows still identify a provider key by its fingerprint.
    pub fn legacy_fingerprint(&self) -> String {
        Self::fingerprint(&self.secret)
    }

    /// Upstream authentication only. Never include this in a management view.
    pub fn secret(&self) -> &str {
        &self.secret
    }

    pub fn effective_weight(&self) -> u16 {
        self.weight.max(1)
    }

    pub fn enabled_at(&self, now: Timestamp) -> bool {
        // A malformed timed stop must not disable a credential forever.
        self.enabled
            || self
                .off_until
                .as_ref()
                .is_some_and(|until| until.parse::<Timestamp>().unwrap_or(now) <= now)
    }
}

impl ProviderSettings {
    pub(super) fn check_keys(&self) -> Result<(), ProviderError> {
        let mut ids = HashSet::new();
        let mut secrets = HashSet::new();
        let mut enabled = self.keys.is_empty();
        for (i, key) in self.keys.iter().enumerate() {
            let at = |field| ProviderError::Key.at(format!("keys[{i}].{field}"));
            if !super::valid_name(&key.id) || key.id.contains('/') || !ids.insert(&key.id) {
                return Err(at("id"));
            }
            if check_secret(&key.secret).is_err() || !secrets.insert(&key.secret) {
                return Err(at("secret"));
            }
            if key.weight > 1000 {
                return Err(at("weight"));
            }
            if key.enabled && key.off_until.is_some() {
                return Err(at("offUntil"));
            }
            enabled |= key.enabled;
            if let Some(models) = &key.models {
                check_models(models).map_err(|e| e.at(format!("keys[{i}]")))?;
            }
            super::config::check_proxy(key.proxy.as_deref())
                .map_err(|e| e.at(format!("keys[{i}].proxy")))?;
        }
        if !enabled {
            return Err(ProviderError::LastKey.at("keys[0].enabled"));
        }
        if self.keys.first().is_some_and(|k| !k.enabled) {
            return Err(ProviderError::Key.at("keys[0].enabled"));
        }
        Ok(())
    }

    pub fn enabled_keys(&self, now: Timestamp) -> impl Iterator<Item = &ProviderKey> {
        self.keys.iter().filter(move |key| key.enabled_at(now))
    }

    pub fn proxy_for<'a>(&'a self, key: &'a ProviderKey) -> Option<&'a str> {
        key.proxy
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(self.proxy.as_deref())
    }

    /// Use the preset's public credential only in the absence of user keys.
    /// It is never materialized by an F2 clear or returned as a credential.
    pub fn anonymous_fallback(&self) -> Option<&'static str> {
        if !self.keys.is_empty() {
            return None;
        }
        presets().anonymous_key(self.preset.as_deref()?)
    }

    pub fn add_credential(&mut self, input: CredentialInput) -> Result<String, ProviderError> {
        check_secret(input.secret.trim())?;
        self.add_key(&input.secret, input.label)
    }

    /// A blank paste is a request for an anonymous key where the preset has one.
    pub fn add_key(
        &mut self,
        secret: &str,
        label: Option<String>,
    ) -> Result<String, ProviderError> {
        let secret = if secret.trim().is_empty() {
            self.preset
                .as_deref()
                .and_then(|id| presets().anonymous_key(id))
                .ok_or(ProviderError::Key)?
        } else {
            secret.trim()
        };
        if self.keys.iter().any(|k| k.secret == secret) {
            return Err(ProviderError::Key);
        }
        let key = ProviderKey::new(secret, label, None)?;
        let id = key.id.clone();
        self.keys.push(key);
        Ok(id)
    }

    /// Returns the number added and the number already held or repeated.
    pub fn add_keys(
        &mut self,
        secrets: &[&str],
        protocol: Option<Protocol>,
    ) -> Result<(usize, usize), ProviderError> {
        let mut seen: HashSet<_> = self.keys.iter().map(ProviderKey::secret).collect();
        let mut added = Vec::new();
        for secret in secrets {
            let secret = secret.trim();
            if seen.insert(secret) {
                added.push(ProviderKey::new(secret, None, protocol)?);
            }
        }
        let count = added.len();
        if count == 0 {
            return Err(ProviderError::Key);
        }
        self.keys.extend(added);
        Ok((count, secrets.len() - count))
    }

    /// F2 can resubmit an ordered list of values. Reordering existing values
    /// must not detach their labels, restrictions, proxies or stable IDs.
    pub(super) fn matching_keys(
        &self,
        values: &[String],
    ) -> Result<Vec<ProviderKey>, ProviderError> {
        let old: HashMap<_, _> = self.keys.iter().map(|k| (k.secret(), k)).collect();
        let mut seen = HashSet::new();
        values
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let s = s.trim();
                if !seen.insert(s) {
                    return Err(ProviderError::Key.at(format!("keys[{i}]")));
                }
                match old.get(s) {
                    Some(k) => Ok((*k).clone()),
                    None => ProviderKey::new(s, None, None).map_err(|e| e.at(format!("keys[{i}]"))),
                }
            })
            .collect()
    }

    /// Legacy account commands also address API credentials. Stable IDs
    /// take precedence over display labels, including after a label change.
    pub fn key_ref(&self, name: &str) -> Result<&ProviderKey, ProviderError> {
        let name = name.trim();
        self.keys
            .iter()
            .find(|k| k.id.eq_ignore_ascii_case(name))
            .or_else(|| {
                self.keys.iter().find(|k| {
                    k.label
                        .as_deref()
                        .is_some_and(|v| !v.is_empty() && v.eq_ignore_ascii_case(name))
                })
            })
            .ok_or(ProviderError::NotFound)
    }

    pub fn set_key_models(&mut self, id: &str, models: &[String]) -> Result<(), ProviderError> {
        let mut kept = Vec::new();
        for name in models.iter().map(|v| v.trim()).filter(|v| !v.is_empty()) {
            if !kept.iter().any(|s| s == name) {
                kept.push(name.to_owned());
            }
        }
        check_models(&kept)?;
        self.key_mut(id)?.models = (!kept.is_empty()).then_some(kept);
        Ok(())
    }

    pub fn set_key_concurrency(
        &mut self,
        id: &str,
        limit: Option<u32>,
    ) -> Result<(), ProviderError> {
        if limit.is_some_and(|n| n > 1000) {
            return Err(ProviderError::Options);
        }
        self.key_mut(id)?.max_concurrency = limit;
        Ok(())
    }

    pub fn key_mut(&mut self, id: &str) -> Result<&mut ProviderKey, ProviderError> {
        self.keys
            .iter_mut()
            .find(|k| k.id == id)
            .ok_or(ProviderError::NotFound)
    }

    pub fn replace_key(&mut self, id: &str, secret: &str) -> Result<(), ProviderError> {
        let secret = secret.trim();
        check_secret(secret)?;
        if self.keys.iter().any(|k| k.id != id && k.secret == secret) {
            return Err(ProviderError::Key);
        }
        self.key_mut(id)?.secret = secret.to_owned();
        Ok(())
    }

    /// Reorder by ID only. Dragging a disabled key to the front must not
    /// silently enable it. `use_key` is the explicit alternative.
    pub fn set_key_order(&mut self, ids: &[&str]) -> Result<(), ProviderError> {
        if ids.len() != self.keys.len() || ids.is_empty() {
            return Err(ProviderError::Key);
        }
        let mut keys: HashMap<_, _> = self.keys.iter().map(|k| (k.id.as_str(), k)).collect();
        let mut ordered = Vec::with_capacity(ids.len());
        for &id in ids {
            let key = keys.remove(id).ok_or(ProviderError::Key)?;
            if ordered.is_empty() && !key.enabled {
                return Err(ProviderError::Key);
            }
            ordered.push(key.clone());
        }
        self.keys = ordered;
        Ok(())
    }

    /// Promote a credential and keep the relative order of all others.
    pub fn use_key(&mut self, id: &str) -> Result<(), ProviderError> {
        let i = self
            .keys
            .iter()
            .position(|k| k.id == id)
            .ok_or(ProviderError::NotFound)?;
        self.keys[..=i].rotate_right(1);
        self.keys[0].enabled = true;
        self.keys[0].off_until = None;
        Ok(())
    }

    pub fn set_key_enabled(
        &mut self,
        id: &str,
        enabled: bool,
        now: Timestamp,
    ) -> Result<(), ProviderError> {
        let i = self
            .keys
            .iter()
            .position(|k| k.id == id)
            .ok_or(ProviderError::NotFound)?;
        let next = self
            .keys
            .iter()
            .position(|k| k.id != id && k.enabled_at(now));
        if !enabled && next.is_none() {
            return Err(ProviderError::LastKey);
        }
        self.wake_keys(now);
        self.keys[i].enabled = enabled;
        self.keys[i].off_until = None;
        if !enabled
            && i == 0
            && let Some(next) = next
        {
            self.keys[..=next].rotate_right(1);
        }
        Ok(())
    }

    pub fn pause_key(
        &mut self,
        id: &str,
        until: Timestamp,
        now: Timestamp,
    ) -> Result<(), ProviderError> {
        self.set_key_enabled(id, until <= now, now)?;
        if until > now {
            self.key_mut(id)?.off_until = Some(until.to_string());
        }
        Ok(())
    }

    /// A read needs no write to wake a key. A maintenance pass can persist it.
    pub fn wake_keys(&mut self, now: Timestamp) -> bool {
        let mut woke = false;
        for key in &mut self.keys {
            if !key.enabled && key.enabled_at(now) {
                key.enabled = true;
                key.off_until = None;
                woke = true;
            }
        }
        woke
    }

    pub fn remove_keys(&mut self, ids: &[&str], now: Timestamp) -> Result<usize, ProviderError> {
        let gone: HashSet<_> = ids.iter().copied().collect();
        let count = self
            .keys
            .iter()
            .filter(|k| gone.contains(k.id.as_str()))
            .count();
        if count == 0 {
            return Err(ProviderError::NotFound);
        }
        if !self
            .enabled_keys(now)
            .any(|k| !gone.contains(k.id.as_str()))
        {
            return Err(ProviderError::LastKey);
        }
        self.wake_keys(now);
        self.keys.retain(|k| !gone.contains(k.id.as_str()));
        if let Some(i) = self.keys.iter().position(|k| k.enabled) {
            self.keys[..=i].rotate_right(1);
        }
        Ok(count)
    }
}
