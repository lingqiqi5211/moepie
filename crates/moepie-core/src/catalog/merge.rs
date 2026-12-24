//! Combine a vendor list with the provider's fallback, prior to model picks.
use super::{Discovery, Kind, Live, Metadata, Model, Preferences, metadata::window, same_model};
use crate::providers::{Preset, ProviderSettings, presets};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::LazyLock,
};

#[derive(Deserialize)]
struct Defaults {
    decisions: BTreeMap<String, Vec<String>>,
    free: BTreeMap<String, Vec<(String, String)>>,
}
static DEFAULTS: LazyLock<Defaults> = LazyLock::new(|| {
    toml::from_str(include_str!("../../../../configs/catalog.toml"))
        .expect("built-in catalog defaults")
});

pub(super) fn preset(p: &ProviderSettings) -> Option<&'static Preset> {
    presets().get(p.preset.as_deref()?)
}
pub(super) fn decisions_only(p: &ProviderSettings) -> bool {
    p.decide.is_some() && p.endpoints == Default::default()
}
pub(super) fn static_plan(p: &ProviderSettings, d: &Discovery) -> bool {
    let Some(pr) = preset(p) else { return false };
    pr.no_list
        && d.models_url.trim().is_empty()
        && !pr.region_for(&p.endpoints).is_some_and(|r| r.lists)
}
pub(super) fn plan_models(p: &ProviderSettings, db: &Metadata, ms: Vec<Model>) -> Vec<Model> {
    let Some(pr) = preset(p) else { return ms };
    let region = pr.region_for(&p.endpoints);
    let ids = region
        .and_then(|r| r.models.as_ref())
        .or(pr.models.as_ref());
    let prefix = pr.only.as_deref().unwrap_or_default();
    if prefix.is_empty() && (ids.is_none_or(Vec::is_empty) || !ms.is_empty()) {
        return ms;
    }
    let mut out = Vec::new();
    let mut free = Vec::new();
    let extra = DEFAULTS.free.get(&pr.id);
    for mut m in ms {
        if m.id.starts_with(prefix) {
            out.push(m);
        } else if let Some(list) = extra
            && (m.free || m.id.starts_with("cline-free/") || list.iter().any(|(id, _)| id == &m.id))
        {
            m.free = true;
            free.push(m);
        }
    }
    if out.is_empty() {
        for id in ids.into_iter().flatten() {
            let images = region
                .and_then(|r| r.images.as_ref())
                .and_then(|v| v.get(id))
                .copied();
            out.push(Model {
                id: id.clone(),
                name: id.clone(),
                image_input: images,
                images: images.unwrap_or_default(),
                ..Model::default()
            });
        }
    }
    if free.is_empty()
        && let Some(list) = extra
    {
        free.extend(list.iter().map(|(id, name)| Model {
            id: id.clone(),
            name: name.clone(),
            free: true,
            ..Model::default()
        }));
    }
    out.extend(free);
    for m in &mut out {
        let id = m.id.strip_prefix(prefix).unwrap_or(&m.id);
        if window(m.context) == 0 {
            m.context = db.context(id);
        }
        if m.output == 0 {
            m.output = db.output(id);
        }
    }
    out
}
fn decisions(p: &ProviderSettings, live: Option<&Live>) -> Vec<Model> {
    let mut out = if let Some(l) = live.filter(|l| !l.models.is_empty()) {
        l.models.clone()
    } else {
        DEFAULTS
            .decisions
            .get(p.preset.as_deref().unwrap_or_default())
            .or_else(|| DEFAULTS.decisions.get("typesafe"))
            .into_iter()
            .flatten()
            .map(|id| Model {
                id: id.clone(),
                name: id.clone(),
                ..Model::default()
            })
            .collect()
    };
    for m in &mut out {
        m.kind = Kind::Decision;
        let last = m.id.rsplit('/').next().unwrap_or_default();
        let images = matches!(last, "clef" | "clef-flash");
        if m.context == 0 {
            m.context = if last.starts_with("jev") {
                32000
            } else if images || last == "decision-model-preview" {
                65536
            } else {
                0
            };
        }
        if images
            || last.starts_with("jev")
            || last == "decision-model-preview"
            || last == "doubao-seed-2-1-lite-260915"
        {
            m.images = *m.image_input.get_or_insert(images);
        }
    }
    out
}

pub(super) fn listed(
    p: &ProviderSettings,
    db: &Metadata,
    live: Option<&Live>,
    cats: &[String],
) -> Vec<Model> {
    if decisions_only(p) {
        return decisions(p, live);
    }
    let mut seen = HashSet::new();
    let known: Vec<_> = cats
        .iter()
        .flat_map(|id| db.provider(id))
        .filter(|m| seen.insert(m.id.clone()))
        .collect();
    let azure = p.preset.as_deref() == Some("azure")
        || [&p.endpoints.chat, &p.endpoints.responses]
            .into_iter()
            .flatten()
            .filter_map(|s| url::Url::parse(s).ok())
            .any(|u| {
                u.host_str().is_some_and(|h| {
                    h.ends_with(".openai.azure.com") || h.ends_with(".services.ai.azure.com")
                })
            });
    let mut out = if let Some(l) = live.filter(|l| !l.models.is_empty()) {
        let mut ms: Vec<_> = l
            .models
            .iter()
            .filter(|m| matches!(m.kind, Kind::Chat | Kind::Decision))
            .cloned()
            .collect();
        decorate(&mut ms, &known);
        if !azure {
            names(db, &mut ms, &[]);
        }
        ms
    } else if azure {
        vec![]
    } else if known.is_empty() {
        plan_models(p, db, Vec::new())
    } else {
        known
            .into_iter()
            .filter(|m| !m.id.contains("-exp") && !m.id.contains("preview"))
            .collect()
    };
    let Some(cat) = cats
        .iter()
        .find(|c| matches!(c.as_str(), "opencode" | "opencode-go"))
    else {
        return out;
    };
    out.retain(|m| !db.deprecated(cat, &m.id));
    if cat == "opencode-go" {
        for mut m in db.provider("opencode") {
            if db.deprecated("opencode", &m.id)
                || out.iter().any(|x| x.id == m.id)
                || db
                    .vendors
                    .get(cat)
                    .and_then(|p| p.models.get(&m.id))
                    .is_some_and(|x| x.cost.is_some())
            {
                continue;
            }
            let free = m
                .cost
                .as_ref()
                .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw.get()).ok())
                .is_some_and(|c| {
                    ["input", "output"]
                        .iter()
                        .all(|&k| c[k].as_f64().unwrap_or_default() == 0.0)
                });
            if m.id.ends_with("-free")
                || matches!(m.id.as_str(), "big-pickle" | "grok-code")
                || free
            {
                m.free = true;
                out.push(m);
            }
        }
    }
    out
}

fn decorate(ms: &mut [Model], known: &[Model]) {
    let by_id: HashMap<_, _> = known.iter().map(|m| (m.id.as_str(), m)).collect();
    let mut same = HashMap::new();
    for m in known {
        same.entry(same_model(&m.id)).or_insert(m);
    }
    let mut fallback = Vec::with_capacity(ms.len());
    for m in ms.iter_mut() {
        let Some(&k) = by_id
            .get(m.id.as_str())
            .or_else(|| by_id.get(m.id.rsplit('/').next()?))
            .or_else(|| same.get(same_model(&m.id).as_ref()))
        else {
            fallback.push(String::new());
            continue;
        };
        fallback.push(if m.name.is_empty() || m.name == m.id {
            k.name.clone()
        } else {
            String::new()
        });
        if m.codex.is_none() {
            m.efforts.clone_from(&k.efforts);
        }
        m.released.clone_from(&k.released);
        m.provider.clone_from(&k.provider);
        m.reasoning |= k.reasoning;
        if m.image_input.is_none() {
            m.image_input = k.image_input;
            m.images |= k.images;
            m.inputs.clone_from(&k.inputs);
        }
        if m.outputs.is_none() {
            m.outputs.clone_from(&k.outputs);
        }
        if m.context == 0 {
            m.context = k.context;
        }
        if m.output == 0 {
            m.output = k.output;
        }
        m.temperature = k.temperature.or(m.temperature);
    }
    fill_names(ms, fallback, &[]);
}
pub(super) fn names(db: &Metadata, ms: &mut [Model], reserved: &[Model]) {
    let fallback = ms
        .iter()
        .map(|m| {
            if m.name.is_empty() || m.name == m.id {
                db.name(&m.id)
            } else {
                String::new()
            }
        })
        .collect();
    fill_names(ms, fallback, reserved);
}
fn fill_names(ms: &mut [Model], fallback: Vec<String>, reserved: &[Model]) {
    let mut owners = HashMap::new();
    let mut conflicts = HashSet::new();
    let mut claim = |name: &str, id: &str| {
        if !name.is_empty()
            && owners
                .insert(name.to_string(), id.to_string())
                .is_some_and(|was| was != id)
        {
            conflicts.insert(name.to_string());
        }
    };
    for m in reserved {
        claim(&m.id, &m.id);
        claim(&m.name, &m.id);
    }
    for (m, f) in ms.iter().zip(&fallback) {
        claim(&m.id, &m.id);
        claim(if f.is_empty() { &m.name } else { f }, &m.id);
    }
    for (m, f) in ms.iter_mut().zip(fallback) {
        if !f.is_empty() {
            m.name = if conflicts.contains(&f) {
                m.id.clone()
            } else {
                f
            };
        }
    }
}

pub(super) fn local_ids(p: &ProviderSettings, prefs: &Preferences, ms: &mut Vec<Model>) {
    if decisions_only(p) || prefs.model_ids.is_empty() {
        return;
    }
    let prefix = format!("{}/", p.id);
    let mut local = HashMap::new();
    for (key, id) in &prefs.model_ids {
        if let Some(alias) = key.strip_prefix(&prefix)
            && !alias.is_empty()
            && !id.trim().is_empty()
            && id.trim() != alias
        {
            local.entry(id.trim()).or_insert(alias);
        }
    }
    let shadowed: HashSet<_> = ms
        .iter()
        .filter_map(|m| local.get(m.id.as_str()).copied())
        .collect();
    let mut seen = HashSet::new();
    ms.retain_mut(|m| {
        if let Some(&alias) = local.get(m.id.as_str()) {
            if m.name.is_empty() || m.name == m.id {
                m.name = alias.into();
            }
            m.id = alias.into();
        } else if shadowed.contains(m.id.as_str()) {
            return false;
        }
        seen.insert(m.id.clone())
    });
}
