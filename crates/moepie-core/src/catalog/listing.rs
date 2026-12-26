//! Construct a self-contained generation off the request path.
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};
use thiserror::Error;

use super::{
    Discovery, Kind, Listing, Metadata, Model, Preferences, Snapshot, best_in_family,
    levels::catalogs, merge, overrides::protocols,
};
use crate::providers::{ProviderSet, ProviderSettings};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Live {
    pub models: Vec<Model>,
    /// A separate feed, outside the conversation list and its size limit.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<Model>,
    pub fetched_at: Option<String>,
    /// A stable key id, then the protocol base, then the ids seen there.
    pub sides: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    pub asked: Vec<String>,
}

#[derive(Debug, Error)]
pub enum SnapshotError {
    #[error("invalid discovery settings for provider {0}")]
    Invalid(String),
    #[error("duplicate provider id")]
    Duplicate,
}

impl Snapshot {
    /// The caller supplies the last successful live data for each provider.
    /// No disk or network access, even when no live list exists yet.
    pub fn build(
        set: &ProviderSet,
        prefs: &Preferences,
        db: Metadata,
        live: &HashMap<String, Live>,
        now: Timestamp,
    ) -> Result<Self, SnapshotError> {
        Self::build_shared(set, prefs, db, live, now).map(|(snapshot, _)| snapshot)
    }
    /// Build the listing and retain the exact metadata used to price it.
    /// No second inflate, parse or vote is needed for a billing snapshot.
    pub fn build_shared(
        set: &ProviderSet,
        prefs: &Preferences,
        mut db: Metadata,
        live: &HashMap<String, Live>,
        now: Timestamp,
    ) -> Result<(Self, Arc<Metadata>), SnapshotError> {
        db.apply_same(prefs);
        let mut out = Self::default();
        for p in &set.providers {
            if out.listings.contains_key(&p.id) {
                return Err(SnapshotError::Duplicate);
            }
            let d = Discovery::read(p).map_err(|_| SnapshotError::Invalid(p.id.clone()))?;
            let listing = Listing::build(p, &d, prefs, &db, live.get(&p.id), now);
            // Keep the management view even for a draft. Only ready, enabled
            // providers publish their conversation models to clients.
            if p.enabled && p.ready(now) && !d.unlisted && !merge::decisions_only(p) {
                for e in &listing.exposed {
                    if e.model.kind == Kind::Decision || prefs.disabled(&p.id, &e.model.id) {
                        continue;
                    }
                    let index = out.entries.len();
                    out.qualified.entry(e.id.clone()).or_insert(index);
                    out.bare.entry(e.model.id.clone()).or_insert(index);
                    out.entries.push(e.clone());
                }
            }
            out.listings.insert(p.id.clone(), listing);
        }
        Ok((out, Arc::new(db)))
    }
}

#[derive(Clone, Copy)]
struct Source<'a> {
    p: &'a ProviderSettings,
    d: &'a Discovery,
    prefs: &'a Preferences,
    db: &'a Metadata,
}

impl Listing {
    #[expect(
        clippy::too_many_arguments,
        reason = "snapshot publication and refresh share this existing listing constructor"
    )]
    pub(crate) fn build(
        p: &ProviderSettings,
        d: &Discovery,
        prefs: &Preferences,
        db: &Metadata,
        live: Option<&Live>,
        now: Timestamp,
    ) -> Self {
        let source = Source { p, d, prefs, db };
        let mixed = p.plans_mixed(now);
        let live = live.filter(|_| mixed || !merge::static_plan(p, d) || merge::decisions_only(p));
        let cats = catalogs(&d.catalog);
        let mut models = merge::listed(p, db, live, &cats);
        let feed = super::decision::separate(p, live, &mut models);
        merge::local_ids(p, prefs, &mut models);
        let apis = protocols(p);
        let vendor = super::vendor::Vendor::new(p, db);
        let mut listing = Self {
            protocols: apis.clone(),
            decision_variants: super::decision::router(p),
            decisions: feed
                .into_iter()
                .map(|m| Arc::new(prefs.entry(p, d, db, m)))
                .collect(),
            fetched_at: live.and_then(|l| l.fetched_at.as_ref()?.parse().ok()),
            ..Self::default()
        };
        if mixed {
            listing.plan_limits(p);
        }
        listing.index_keys(p, now, live);
        let mut by_id = HashMap::new();
        let mut servable = HashSet::new();
        let compatible = |e: &super::Entry| {
            apis.is_empty()
                || e.model.apis.is_empty()
                || apis.iter().any(|a| e.model.apis.contains(a))
        };
        for m in &models {
            let mut e = prefs.entry(p, d, db, m.clone());
            vendor.apply(&mut e);
            if compatible(&e) {
                servable.insert(m.id.as_str());
            }
            let e = Arc::new(e);
            by_id.insert(m.id.as_str(), e.clone());
            listing.available.push(e.clone());
            match m.kind {
                Kind::Decision => {
                    if listing.decision(&e.model.id).is_none() {
                        listing.decisions.push(e);
                    }
                }
                _ if matches!(e.model.kind, Kind::Image | Kind::Video | Kind::Embedding) => {
                    listing.media.push(e)
                }
                _ => {}
            }
        }
        listing.add_media(source, live);
        let allowed: Vec<_> = models
            .iter()
            .filter(|m| servable.contains(m.id.as_str()))
            .cloned()
            .collect();
        listing.newest = best_in_family(&allowed)
            .iter()
            .map(|m| by_id[m.id.as_str()].clone())
            .collect();
        if p.models.is_empty() {
            listing.expose_defaults(source, &allowed, &by_id);
        } else {
            let picks = with_new(&p.models, d, &models);
            let extra = listing.extra_models(
                source,
                &cats,
                &models,
                picks.iter().filter(|id| !by_id.contains_key(id.as_str())),
            );
            let extra: HashMap<_, _> = extra
                .into_iter()
                .filter_map(|m| {
                    let mut e = prefs.entry(p, d, db, m);
                    vendor.apply(&mut e);
                    compatible(&e).then(|| (e.model.id.clone(), Arc::new(e)))
                })
                .collect();
            for id in &picks {
                if let Some(e) = extra.get(id).or_else(|| {
                    by_id
                        .get(id.as_str())
                        .filter(|_| servable.contains(id.as_str()))
                }) {
                    listing.exposed.push(e.clone());
                }
            }
        }
        listing
    }
    fn expose_defaults(
        &mut self,
        source: Source<'_>,
        allowed: &[Model],
        by_id: &HashMap<&str, Arc<super::Entry>>,
    ) {
        let Source { p, d, prefs, .. } = source;
        if !d.no_models && d.delisted.is_empty() {
            self.exposed = if d.best_in_family {
                self.newest.clone()
            } else {
                allowed
                    .iter()
                    .map(|m| by_id[m.id.as_str()].clone())
                    .collect()
            };
            if !p.is_remote() && prefs.model_limit() != 0 {
                self.exposed.truncate(prefs.model_limit());
            }
        }
    }
    fn index_keys(&mut self, p: &ProviderSettings, now: Timestamp, live: Option<&Live>) {
        let mut by_plan = HashMap::new();
        for key in p.enabled_keys(now) {
            let region = p
                .key_region(key)
                .or_else(|| merge::preset(p)?.region_for(&p.endpoints));
            let bases = region.map(|r| (&r.chat, &r.anthropic));
            let i = *by_plan.entry(bases).or_insert_with(|| {
                self.plan_keys.push(Vec::new());
                self.plan_keys.len() - 1
            });
            self.plan_keys[i].push(key.id.clone());
        }
        if let Some(l) = live {
            for m in &l.models {
                for key in &m.keys {
                    let ids = self.membership.entry(key.clone()).or_default();
                    if ids.is_empty() {
                        self.listed_keys.push(key.clone());
                    }
                    ids.insert(m.id.clone());
                }
            }
        }
    }
    fn add_media(&mut self, source: Source<'_>, live: Option<&Live>) {
        let Source { p, d, prefs, db } = source;
        let mut media = Vec::new();
        for m in live
            .into_iter()
            .flat_map(|l| &l.models)
            .filter(|m| matches!(m.kind, Kind::Image | Kind::Video | Kind::Embedding))
        {
            media.push(m.clone());
        }
        if let Some(r) = merge::preset(p).and_then(|pr| pr.region_for(&p.endpoints)) {
            for (kind, ids) in [
                (Kind::Embedding, &r.embeddings),
                (Kind::Image, &r.drawers),
                (Kind::Video, &r.videos),
            ] {
                for id in ids.iter().flatten() {
                    if !media.iter().any(|m| m.id == *id) {
                        media.push(Model {
                            id: id.clone(),
                            name: id.clone(),
                            kind,
                            ..Model::default()
                        });
                    }
                }
            }
        }
        merge::local_ids(p, prefs, &mut media);
        self.media.extend(
            media
                .into_iter()
                .map(|m| Arc::new(prefs.entry(p, d, db, m))),
        );
        self.media
            .retain(|m| m.model.kind != Kind::Image || !d.hidden_drawers.contains(&m.model.id));
    }
    fn extra_models<'a>(
        &self,
        source: Source<'_>,
        cats: &[String],
        models: &[Model],
        ids: impl Iterator<Item = &'a String>,
    ) -> Vec<Model> {
        let Source { p, db, .. } = source;
        let mut extra: Vec<_> = ids
            .map(|id| Model {
                id: id.clone(),
                name: id.clone(),
                kind: if merge::decisions_only(p) || self.decision(id).is_some() {
                    Kind::Decision
                } else {
                    Kind::Chat
                },
                provider: cats.first().cloned().unwrap_or_default(),
                efforts: db
                    .listed_levels(cats, id, false)
                    .unwrap_or_else(|| db.borrowed_levels(id)),
                ..Model::default()
            })
            .collect();
        if p.preset.as_deref() != Some("azure") {
            merge::names(db, &mut extra, models);
        }

        extra
    }
    fn plan_limits(&mut self, p: &ProviderSettings) {
        let Some(pr) = merge::preset(p) else { return };
        for key in &p.keys {
            let Some(region) = p.key_region(key).or_else(|| pr.region_for(&p.endpoints)) else {
                continue;
            };
            let mut ids = region
                .models
                .clone()
                .or_else(|| {
                    if pr.no_list && !region.lists {
                        pr.models.clone()
                    } else {
                        None
                    }
                })
                .unwrap_or_default();
            for list in [&region.embeddings, &region.drawers, &region.videos]
                .into_iter()
                .flatten()
            {
                ids.extend(list.iter().cloned());
            }
            if !ids.is_empty() {
                self.plan_models.insert(key.id.clone(), ids);
            }
        }
    }
}

/// Add new models only if the user had selected the entire previous list.
fn with_new(picks: &[String], d: &Discovery, avail: &[Model]) -> Vec<String> {
    let picked: HashSet<_> = picks.iter().collect();
    let newest = avail
        .iter()
        .filter(|m| picked.contains(&m.id))
        .map(|m| m.released.as_str())
        .max()
        .unwrap_or_default();
    let mut added = Vec::new();
    for m in avail.iter().filter(|m| !picked.contains(&m.id)) {
        let fresh = d.picked_from.as_ref().map_or_else(
            || !newest.is_empty() && m.released.as_str() > newest,
            |ids| !ids.contains(&m.id),
        );
        if !fresh {
            return picks.to_vec();
        }
        added.push(m.id.clone());
    }
    added.extend_from_slice(picks);
    added
}
