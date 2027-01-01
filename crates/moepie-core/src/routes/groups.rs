//! One immutable generation of routing groups, backed by a matching catalog.
mod auto;
mod draft;
mod edit;
mod editor;
mod entries;
mod expand;
mod folder;
mod member;
mod pattern;
pub(crate) mod refs;
mod rule;
mod ruled;
mod share;
mod snapshot;
mod store;
mod template;
mod types;
mod validate;
mod window;
use crate::{
    catalog::{self, Entry, Metadata, Preferences},
    providers::{Protocol, ProviderSet},
};
pub use edit::rename_preferences;
use jiff::Timestamp;
pub use pattern::pattern as is_pattern;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
    sync::Arc,
};
pub use types::*;
pub use validate::valid_routing;

#[derive(Clone)]
pub struct Inputs {
    pub catalog: Arc<catalog::Snapshot>,
    pub providers: Arc<ProviderSet>,
    pub preferences: Arc<Preferences>,
    pub metadata: Arc<Metadata>,
    pub now: Timestamp,
    pub defaults: Defaults,
}
#[derive(Clone, Debug, Default)]
pub struct Defaults {
    pub first_token: i32,
    pub patience: i32,
    pub sink: bool,
    pub fallback: Vec<String>,
}
#[derive(Clone, Debug)]
pub struct Policy {
    pub first_token: i32,
    pub patience: u32,
    pub sink: bool,
}
#[derive(Clone, Debug, Default)]
pub struct Member {
    pub id: String,
    pub path: Vec<String>,
    pub via: Vec<Arc<Group>>,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub levels: Vec<String>,
    pub fast: bool,
    pub weight: i32,
    pub at: usize,
    pub also: Vec<Member>,
}
#[derive(Clone, Debug)]
pub struct GroupEntry {
    pub group: String,
    pub named: bool,
    pub entry: Entry,
    pub shared: Vec<String>,
    pub icons: Vec<String>,
    pub agents_v2: bool,
    pub endpoints: Vec<Protocol>,
}
#[derive(Debug, Default, Clone)]
pub struct RuleRequest {
    pub tokens: i64,
    pub images: bool,
    pub thinking: bool,
    pub effort: String,
    pub agent: String,
    pub intent: String,
    pub compact: bool,
    pub at: Option<Timestamp>,
    pub folder: String,
    pub home: String,
}
#[derive(Debug, Clone)]
pub struct Paused {
    pub member: String,
    pub group: String,
    pub rule: usize,
    pub target: String,
    pub when: Vec<String>,
    pub folder: String,
    pub by_folder: bool,
}
#[derive(Debug, Default)]
pub struct Imported {
    pub id: String,
    pub name: String,
    pub missing: Vec<String>,
    pub instead: Vec<String>,
    pub rules: usize,
}
#[derive(Debug)]
pub struct Draft {
    pub group: Group,
    pub summary: String,
    pub roles: BTreeMap<String, String>,
    pub unmet: Vec<String>,
}
#[derive(Debug)]
pub struct Template {
    pub kind: String,
    pub group: Group,
    pub need: String,
    pub of: String,
    pub why: String,
}
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid routing group: {0}")]
    Invalid(&'static str),
    #[error("invalid rule {0}: {1}")]
    Rule(usize, &'static str),
    #[error("unknown group")]
    Missing,
    #[error("unknown group: {0}")]
    MissingGroup(String),
    #[error("the model answered with nothing")]
    EmptyDraft,
    #[error("unoffered draft members: {0}")]
    DraftMembers(String),
    #[error("invalid draft routing: {0}")]
    DraftRouting(String),
    #[error("newer shared group format: {0}")]
    ShareVersion(i64),
    #[error("group is still referenced")]
    InUse,
    #[error("group id is already in use")]
    Exists,
    #[error("invalid shared group: {0}")]
    Share(&'static str),
    #[error("no local model for this shared group")]
    NoModels(Vec<String>),
    #[error("newer group file version")]
    NewerVersion,
    #[error("group file changed")]
    Conflict,
    #[error("group file unavailable")]
    Io,
    #[error("group file backup failed")]
    Backup,
}

pub struct Snapshot {
    inputs: Inputs,
    config: Config,
    providers: HashMap<String, usize>,
    routable: HashSet<String>,
    listed: HashMap<String, Option<String>>,
    // Provider routing also includes models reserved for groups. Keep the
    // catalog's public listing untouched and share the underlying entries.
    models: Vec<Arc<Entry>>,
    qualified: HashMap<String, usize>,
    bare: HashMap<String, usize>,
    member_groups: HashMap<String, Vec<String>>,
    groups: Vec<Arc<Group>>,
    by_id: HashMap<String, usize>,
    aliases: HashMap<String, usize>,
    members: Vec<Vec<Member>>,
    entries: Vec<GroupEntry>,
    // Signed-in providers that publish their models outside routing groups.
    subscriptions: HashSet<String>,
    unlisted: HashMap<String, Vec<String>>,
    found: HashSet<String>,
    all_auto: HashSet<String>,
    stand_ins: HashMap<String, String>,
    disabled_out: HashSet<String>,
}
pub struct GroupFile {
    path: std::path::PathBuf,
    current: std::sync::Mutex<Arc<Config>>,
}
