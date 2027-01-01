//! Immutable, credential-free views of configured and discovered models.
//! Build off the request path. A reader keeps one `Arc<Snapshot>` for a turn.

mod cache;
mod decision;
pub mod edit;
mod schedule;
pub use cache::{LiveCache, MetadataCache, SourcesResult};
pub use schedule::{
    FIRST_LIST_CHECK, LIST_CHECK, METADATA_CHECK, RefreshInput, Schedule, refresh_interval,
};
mod facts;
mod family;
mod fetch;
mod page;
mod probe;
pub mod tariff;
mod transport;
mod vendor;
pub use fetch::Refresh;
pub use transport::{
    ClientFuture, DirectClient, FetchError, Fetcher, Outbound, same_origin_redirect,
};
mod levels;
mod listing;
mod local;
mod merge;
pub(crate) use merge::decisions_only;
mod metadata;
mod overrides;
pub use levels::nearest_effort;
pub(crate) use listing::Source as ListingSource;
pub use listing::{Live, SnapshotError};
pub use metadata::{Metadata, MetadataError, kinds};
mod preferences;
pub use family::{Family, best_in_family, family_of, same_model};
pub use preferences::{Discovery, Preferences};

use std::{collections::HashMap, sync::Arc};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::providers::{Protocol, ProviderKey};

// Legacy Go JSON treats null as an absent field. Other type errors still fail.
fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Facts from a single source. Missing image support differs from text only.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Model {
    pub id: String,
    pub name: String,
    pub plain: String,
    pub web_search: String,
    pub keys: Vec<String>,
    pub provider: String,
    pub released: String,
    pub context: u32,
    pub max_context: u32,
    pub output: u32,
    pub temperature: Option<bool>,
    pub image_input: Option<bool>,
    pub images: bool,
    pub inputs: Option<Vec<String>>,
    pub outputs: Option<Vec<String>>,
    pub efforts: Vec<String>,
    pub reasoning: bool,
    pub always_thinks: bool,
    pub default_effort: String,
    pub dynamic_tools: bool,
    pub apis: Vec<Protocol>,
    pub tiers: Vec<String>,
    pub kind: Kind,
    pub free: bool,
    pub codex: Option<Box<RawValue>>,
    /// Source JSON in USD per million. Absent and explicit zero are distinct.
    pub cost: Option<Box<RawValue>>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Chat,
    Decision,
    Image,
    Video,
    Embedding,
}

/// A group borrows its first member's provider, but has its own display rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    Automatic,
    Named,
}

/// `id` is qualified, `model.id` local, `original` the vendor's own name,
/// `upstream` the final wire name. `canonical` is for equivalence only.
#[derive(Clone, Debug, Default)]
pub struct Entry {
    pub id: String,
    pub provider: String,
    pub original: String,
    pub family: String,
    pub provider_name: String,
    pub upstream: String,
    pub canonical: String,
    pub model: Model,
    pub images: bool,
    pub context_set: bool,
    pub output_set: bool,
    pub compact: u32,
    pub reasonless: bool,
    pub preferred_api: Option<Protocol>,
    pub zen_free: bool,
    pub cline_maker: Option<&'static str>,
    pub group: Option<GroupKind>,
    pub renamed: bool,
    /// Provider display name before a per-model user override, for automatic groups.
    pub default_name: Option<String>,
    pub keys: Vec<String>,
}

impl Entry {
    /// Explicit key restrictions apply even when a fallback is available.
    pub fn picked_by(&self, key: &ProviderKey) -> bool {
        key.models.as_ref().is_none_or(|ids| {
            ids.is_empty() || ids.contains(&self.model.id) || ids.contains(&self.original)
        })
    }

    pub fn published_output(&self) -> u32 {
        match self.model.context {
            0 => self.model.output,
            n => n.min(self.model.output),
        }
    }
}

/// One row of the public list. A group's entry borrows its first member's
/// provider, so the group is named beside it.
#[derive(Clone, Copy)]
pub struct Listed<'a> {
    pub entry: &'a Entry,
    pub group: Option<&'a str>,
}

/// Lists share entries. `available` precedes picks and the implicit list bound.
#[derive(Default)]
pub struct Listing {
    /// Protocols configured on the provider, before per-model restrictions.
    pub protocols: Vec<Protocol>,
    pub available: Vec<Arc<Entry>>,
    pub exposed: Vec<Arc<Entry>>,
    pub newest: Vec<Arc<Entry>>,
    pub media: Vec<Arc<Entry>>,
    pub decisions: Vec<Arc<Entry>>,
    /// Only OpenRouter explicitly permits variants of listed classifiers.
    pub decision_variants: bool,
    pub fetched_at: Option<jiff::Timestamp>,
    pub listed_keys: Vec<String>,
    pub plan_models: HashMap<String, Vec<String>>,
    /// One group of enabled key IDs for each distinct plan, in saved order.
    pub plan_keys: Vec<Vec<String>>,
    membership: HashMap<String, std::collections::HashSet<String>>,
}

impl Listing {
    /// Include the plan and observed membership when ranking candidates.
    /// These two signals can defer a key without barring its use.
    pub fn serves(&self, key: &ProviderKey, entry: &Entry) -> bool {
        entry.picked_by(key)
            && self.plan_models.get(&key.id).is_none_or(|ids| {
                key.models.as_ref().is_some_and(|l| !l.is_empty())
                    || ids.iter().any(|s| s.eq_ignore_ascii_case(&entry.original))
            })
            && (entry.keys.is_empty()
                || self
                    .membership
                    .get(&key.id)
                    .is_none_or(|ids| ids.contains(&entry.original)))
    }
}

#[derive(Default)]
pub struct Snapshot {
    listings: HashMap<String, Listing>,
    entries: Vec<Arc<Entry>>,
    qualified: HashMap<String, usize>,
    bare: HashMap<String, usize>,
}

impl Snapshot {
    pub fn listing(&self, provider: &str) -> Option<&Listing> {
        self.listings.get(provider)
    }

    pub fn models(&self) -> &[Arc<Entry>] {
        &self.entries
    }

    /// Optional aliases of already visible entries. A hidden provider or a
    /// qualified ID must never be shadowed by a different bare alias.
    pub fn bare_entries<'a>(&self, shown: &[&'a Entry]) -> Vec<(&'a str, &'a Entry)> {
        let shown_ids: std::collections::HashSet<_> = shown.iter().map(|e| e.id.as_str()).collect();
        shown
            .iter()
            .copied()
            .filter_map(|e| {
                let id = e.model.id.as_str();
                (!id.is_empty() && !shown_ids.contains(id) && self.resolve(id)?.id == e.id)
                    .then_some((id, e))
            })
            .collect()
    }

    pub fn lookup(&self, qualified: &str) -> Option<&Entry> {
        self.qualified
            .get(qualified)
            .map(|&i| self.entries[i].as_ref())
    }

    pub fn without_window(id: &str) -> &str {
        id.strip_suffix("[1m]").unwrap_or(id)
    }

    /// Resolve a published ID. No provider selection or network fallback.
    pub fn resolve(&self, id: &str) -> Option<&Entry> {
        let id = Self::without_window(id.trim());
        self.lookup(id)
            .or_else(|| self.bare.get(id).map(|&i| self.entries[i].as_ref()))
    }
}
