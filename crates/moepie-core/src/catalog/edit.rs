//! Validate model overrides against the original offering, before applying
//! user effort limits. Nothing here opens a writable store.
use super::{
    Discovery, Entry, Listing, ListingSource, Live, Metadata, Preferences, levels::LEVELS,
};
use crate::{clock::Timestamp, providers::ProviderSettings};
use std::collections::BTreeMap;

pub struct ModelSource<'a> {
    pub live: Option<&'a Live>,
    pub metadata: &'a Metadata,
    pub now: Timestamp,
}

impl ModelSource<'_> {
    /// Compare a pending selection to the current one using the same listing
    /// and metadata for both, including implicit and best-in-family picks.
    pub fn exposed(
        &self,
        p: &ProviderSettings,
        prefs: &Preferences,
    ) -> Result<Vec<String>, serde_json::Error> {
        let d = Discovery::read(p)?;
        let source = ListingSource {
            p,
            d: &d,
            prefs,
            db: self.metadata,
        };
        Ok(Listing::build(source, self.live, self.now)
            .exposed
            .iter()
            .map(|e| e.model.id.clone())
            .collect())
    }
}

pub struct Offering {
    pub entry: Option<Entry>,
    known: Vec<String>,
}
impl Offering {
    pub fn read(
        p: &ProviderSettings,
        model: &str,
        prefs: &Preferences,
        source: ModelSource<'_>,
    ) -> Result<Self, &'static str> {
        let d = Discovery::read(p).map_err(|_| "Invalid provider model configuration")?;
        let lookup = |prefs: &Preferences| {
            let input = ListingSource {
                p,
                d: &d,
                prefs,
                db: source.metadata,
            };
            let list = Listing::build(input, source.live, source.now);
            list.available
                .iter()
                .chain(&list.exposed)
                .find(|m| m.model.id == model)
                .map(|e| e.as_ref().clone())
        };
        let entry = lookup(prefs);
        let key = format!("{}/{model}", p.id);
        let original = if prefs.model_efforts.contains_key(&key)
            || prefs.model_reasonless.contains_key(&key)
        {
            let mut base = prefs.clone();
            base.model_efforts.remove(&key);
            base.model_reasonless.remove(&key);
            lookup(&base)
        } else {
            None
        };
        let known = original
            .as_ref()
            .or(entry.as_ref())
            .map(|e| e.model.efforts.clone())
            .unwrap_or_default();
        Ok(Self { entry, known })
    }
    pub fn require(&self, model: &str) -> Result<(), &'static str> {
        if model != "*" && self.entry.is_none() {
            return Err("Model not found. Check the provider's model list.");
        }
        Ok(())
    }
    pub fn levels(&self, raw: &str, ranges: bool) -> Result<Vec<String>, &'static str> {
        let order: Vec<_> = if self.known.is_empty() {
            LEVELS[..7].to_vec()
        } else {
            self.known.iter().map(String::as_str).collect()
        };
        let bad = "Invalid reasoning levels for this model";
        let index = |s: &str| order.iter().position(|x| *x == s).ok_or(bad);
        let mut chosen = vec![false; order.len()];
        for part in raw
            .to_lowercase()
            .split([',', ' ', '/'])
            .filter(|s| !s.is_empty())
        {
            let (a, b) = if ranges {
                part.split_once(['-', '–']).unwrap_or((part, part))
            } else {
                (part, part)
            };
            let (a, b) = (index(a)?, index(b)?);
            if b < a {
                return Err(bad);
            }
            chosen[a..=b].fill(true);
        }
        if !chosen.contains(&true) {
            return Err(bad);
        }
        if !self.known.is_empty() && !chosen.contains(&false) {
            return Ok(Vec::new());
        }
        Ok(order
            .into_iter()
            .zip(chosen)
            .filter(|(_, yes)| *yes)
            .map(|(level, _)| level.to_string())
            .collect())
    }
}

#[derive(Default)]
pub struct SpecChange {
    pub context: Option<u32>,
    pub output: Option<u32>,
    pub vision: Option<Option<bool>>,
    pub reasoning: Option<Reasoning>,
}
pub enum Reasoning {
    Off,
    Automatic,
    Levels(String),
    Range(String),
}

fn replace<T: PartialEq>(map: &mut BTreeMap<String, T>, key: &str, value: Option<T>) -> bool {
    if map.get(key) == value.as_ref() {
        return false;
    }
    if let Some(v) = value {
        map.insert(key.into(), v);
    } else {
        map.remove(key);
    }
    true
}
impl SpecChange {
    /// Stage every field on the caller's detached snapshots before committing
    /// either document. Report changed fields so a partial write is explicit.
    pub fn apply(
        self,
        offered: &Offering,
        prefs: &mut Preferences,
        p: &mut ProviderSettings,
        model: &str,
    ) -> Result<Vec<&'static str>, &'static str> {
        if model == "*" && (self.vision.is_some() || self.reasoning.is_some()) {
            return Err("Vision and reasoning need a single model");
        }
        if self.context.is_some_and(|v| v > 0)
            || self.output.is_some_and(|v| v > 0)
            || self.vision.flatten().is_some()
            || matches!(
                self.reasoning,
                Some(Reasoning::Off | Reasoning::Levels(_) | Reasoning::Range(_))
            )
        {
            offered.require(model)?;
        }
        let levels = match &self.reasoning {
            Some(Reasoning::Levels(v)) => offered.levels(v, false)?,
            Some(Reasoning::Range(v)) => offered.levels(v, true)?,
            _ => Vec::new(),
        };
        let key = format!("{}/{model}", p.id);
        let mut changed = Vec::new();
        if let Some(n) = self.context {
            let bad = "Invalid provider context settings";
            let mut contexts = Discovery::read(p).map_err(|_| bad)?.contexts;
            if replace(&mut contexts, model, (n > 0).then_some(n)) {
                p.discovery.insert(
                    "contexts".into(),
                    serde_json::value::to_raw_value(&contexts).map_err(|_| bad)?,
                );
                changed.push("context");
            }
        }
        if let Some(n) = self.output
            && replace(&mut prefs.model_outputs, &key, (n > 0).then_some(n))
        {
            changed.push("output");
        }
        if let Some(value) = self.vision
            && replace(&mut prefs.model_images, &key, value)
        {
            changed.push("vision");
        }
        if let Some(mode) = self.reasoning {
            let off = matches!(mode, Reasoning::Off).then_some(true);
            let a = replace(&mut prefs.model_reasonless, &key, off);
            let b = replace(
                &mut prefs.model_efforts,
                &key,
                (!levels.is_empty()).then_some(levels),
            );
            if a || b {
                changed.push("reasoning");
            }
        }
        Ok(changed)
    }
}

impl Preferences {
    pub fn set_model_wire(
        &mut self,
        offered: &Offering,
        key: &str,
        name: &str,
    ) -> Result<(), &'static str> {
        let name = name.trim();
        let (_, model) = key.split_once('/').ok_or("Expected a qualified model ID")?;
        if name.is_empty() {
            self.model_wires
                .remove(key)
                .ok_or("No wire name to reset")?;
        } else {
            offered.require(model)?;
            self.model_wires.insert(key.into(), name.into());
        }
        Ok(())
    }
    pub fn set_model_name(
        &mut self,
        offered: &Offering,
        key: &str,
        name: &str,
    ) -> Result<(), &'static str> {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.chars().count() > 80 {
            return Err("A model name is limited to 80 characters");
        }
        if !name.is_empty() && offered.entry.is_none() {
            return Err("Unknown provider model");
        }
        replace(
            &mut self.model_names,
            key,
            (!name.is_empty()).then_some(name),
        );
        Ok(())
    }
    pub fn disabled_patterns(&mut self, words: &[String], disable: bool) {
        for word in words {
            let word = word.trim();
            if word.is_empty() {
                continue;
            }
            let same = |s: &String| s.eq_ignore_ascii_case(word);
            if !disable {
                self.disabled_models.retain(|s| !same(s));
            } else if !self.disabled_models.iter().any(same) {
                self.disabled_models.push(word.into());
            }
        }
    }
    pub fn set_suffix(&mut self, mode: &str) {
        self.plain_names = mode == "off";
        self.plain_own_names = mode == "own";
        self.id_names = mode == "id";
        self.provider_first = mode == "first";
    }
    pub fn suffix(&self) -> &'static str {
        if self.id_names {
            "id"
        } else if self.provider_first {
            "first"
        } else if self.plain_names {
            "off"
        } else if self.plain_own_names {
            "own"
        } else {
            "on"
        }
    }
}
