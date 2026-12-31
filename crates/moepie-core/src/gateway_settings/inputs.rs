//! Read-only assembly inputs. Edits still go through the three owning stores.
use super::{GatewayFile, GatewaySettings};
use crate::{
    catalog::{self, Discovery, LiveCache, MetadataCache},
    fs_store,
    providers::{ProviderError, ProviderFile, ProviderSet, ProviderSettings, ProviderStore},
    routes::groups,
};
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum Problem {
    #[error(transparent)]
    Settings(#[from] super::Error),
    #[error(transparent)]
    Providers(#[from] ProviderError),
    #[error(transparent)]
    Groups(#[from] groups::Error),
    #[error("cannot load model metadata")]
    Metadata,
    #[error("cannot build the model catalog")]
    Catalog,
    #[error("gateway inputs changed during assembly")]
    Changed,
    #[error("cannot inspect gateway inputs")]
    Read,
}

#[derive(Clone, PartialEq, Eq)]
struct File {
    path: PathBuf,
    disposable: bool,
    modified: Option<(SystemTime, u64)>,
}
impl File {
    fn inspect(path: PathBuf) -> Result<Self, Problem> {
        let modified = match path.metadata() {
            Ok(m) => Some((m.modified().map_err(|_| Problem::Read)?, m.len())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(Problem::Read),
        };
        Ok(Self {
            path,
            modified,
            disposable: false,
        })
    }
    fn cache(path: PathBuf) -> Self {
        let modified = Self::inspect(path.clone()).ok().and_then(|f| f.modified);
        Self {
            path,
            modified,
            disposable: true,
        }
    }
    fn unchanged(&self) -> Result<bool, Problem> {
        if self.disposable {
            return Ok(*self == Self::cache(self.path.clone()));
        }
        Ok(*self == Self::inspect(self.path.clone())?)
    }
}

/// A cheap poll checks the write stamps and the next timed transition. Explicit
/// reloads always read content, even on filesystems with coarse timestamps.
pub struct Version {
    files: Vec<File>,
    content: [u8; 32],
    since: Timestamp,
    next: Option<Timestamp>,
}
impl Version {
    pub fn unchanged(&self, now: Timestamp) -> Result<bool, Problem> {
        if now < self.since || self.next.is_some_and(|at| now >= at) {
            return Ok(false);
        }
        for f in &self.files {
            if !f.unchanged()? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    pub fn same_contents(&self, other: &Self) -> bool {
        self.content == other.content
    }
    pub fn deadline(&self) -> Option<Timestamp> {
        self.next
    }
}

pub struct Inputs {
    pub settings: Arc<GatewaySettings>,
    pub providers: Arc<ProviderSet>,
    pub groups: groups::Config,
    pub sources: catalog::SourcesResult,
    pub listings: HashMap<String, catalog::Live>,
    pub version: Version,
    /// Indices into the source array. Never include credentials or parse text.
    pub skipped: Vec<usize>,
    /// Includes a damaged primary even when a usable backup exists.
    pub listing_problem: bool,
}

impl Inputs {
    /// Only for explicit setup. Opening an existing installation never creates
    /// empty settings in place of a missing file.
    pub fn initialize(root: &Path, settings: GatewaySettings) -> Result<(), Problem> {
        let dir = root.join("v2");
        match ProviderFile::create(&dir.join("providers.json")) {
            Ok(_) | Err(ProviderError::Exists) => (),
            Err(e) => return Err(e.into()),
        }
        match groups::GroupFile::create(&dir.join("groups.json")) {
            Ok(_) | Err(groups::Error::Exists) => (),
            Err(e) => return Err(e.into()),
        }
        GatewayFile::create(root, settings)?;
        Ok(())
    }

    pub fn read(root: &Path, now: Timestamp) -> Result<Self, Problem> {
        let dir = root.join("v2");
        let provider_path = dir.join("providers.json");
        let group_path = dir.join("groups.json");
        let metadata = dir.join("models.dev.json");
        let mut files = vec![
            File::inspect(GatewayFile::path(root))?,
            File::inspect(provider_path.clone())?,
            File::inspect(group_path.clone())?,
            File::cache(metadata.clone()),
            File::cache(metadata.with_added_extension("bak")),
            // Standalone 0.1.x sign-ins can first appear before any account
            // library exists. Watch their inputs without hashing credentials.
            File::cache(root.join("logins.json")),
            File::cache(root.join("logins.json.bak")),
            File::cache(root.join("settings.json")),
            File::cache(root.join("settings.json.bak")),
        ];
        let mut settings = GatewayFile::open(root)?.snapshot().settings.clone();
        settings.quota_reads_asked = GatewaySettings::legacy_quota_reads_asked(root);
        let settings = Arc::new(settings);
        let mut groups = (*groups::GroupFile::open(&group_path)?.snapshot()).clone();
        let (mut providers, mut skipped) = load_providers(&provider_path)?;
        let mut listings = HashMap::new();
        let mut listing_problem = false;
        let mut hash = Sha256::new();
        let mut next = settings
            .provider_off_until
            .get(crate::accounts::antigravity::ID)
            .copied()
            .filter(|at| *at > now);
        let mut source = 0;
        let invalid: HashSet<_> = skipped.iter().copied().collect();
        let mut kept = Vec::new();
        for mut p in providers.providers.drain(..) {
            while invalid.contains(&source) {
                source += 1;
            }
            let index = source;
            source += 1;
            let cache = LiveCache::new(&dir, &p.id);
            files.push(File::cache(cache.path().to_owned()));
            files.push(File::cache(cache.path().with_added_extension("bak")));
            if Discovery::read(&p).is_err() {
                skipped.push(index);
                continue;
            }
            // A missing listing must leave the configured routes and the refresh owner alive.
            match cache.load() {
                Ok(Some(v)) => {
                    listing_problem |= v.problem.is_some();
                    hash.update(
                        serde_json::to_vec(&(&p.id, &*v.value)).map_err(|_| Problem::Catalog)?,
                    );
                    listings.insert(p.id.clone(), (*v.value).clone());
                }
                Err(_) => listing_problem = true,
                Ok(None) => (),
            }
            let transition = effective(&mut p, &settings, now, &mut hash);
            next = next.into_iter().chain(transition).min();
            kept.push(p);
        }
        providers.providers = kept;
        let sources = MetadataCache::new(&dir)
            .load()
            .map_err(|_| Problem::Metadata)?;
        // Hash the selected source, including recovery from a backup with
        // identical bytes. A damaged primary must not defer its own repair.
        hash.update([
            u8::from(sources.problem.is_some()),
            u8::from(listing_problem),
            u8::from(settings.quota_reads_asked),
        ]);
        let source = if sources.problem.is_some() {
            metadata.with_added_extension("bak")
        } else {
            metadata
        };
        if let Ok(Some(bytes)) = fs_store::read(&source) {
            hash.update(bytes);
        }
        // A fresh group file nonce alone does not affect routing.
        let generation = std::mem::take(&mut groups.generation);
        hash.update(
            serde_json::to_vec(&(&*settings, &groups, &providers, &skipped))
                .map_err(|_| Problem::Catalog)?,
        );
        groups.generation = generation;
        let version = Version {
            files,
            content: hash.finalize().into(),
            since: now,
            next,
        };
        Ok(Self {
            settings,
            providers: Arc::new(providers),
            groups,
            sources,
            listings,
            listing_problem,
            version,
            skipped,
        })
    }
}

// Hash effective availability even though reaching a deadline does not edit a file.
fn effective(
    p: &mut ProviderSettings,
    settings: &GatewaySettings,
    now: Timestamp,
    hash: &mut Sha256,
) -> Option<Timestamp> {
    let stop = settings
        .provider_off_until
        .get(&p.id)
        .copied()
        .filter(|at| p.enabled && now < *at);
    if stop.is_some() {
        p.enabled = false;
    }
    let keys = p.keys.iter().filter_map(|key| {
        hash.update([u8::from(key.enabled_at(now))]);
        key.off_until
            .as_deref()?
            .parse::<Timestamp>()
            .ok()
            .filter(|at| now < *at)
    });
    keys.chain(stop).min()
}

/// Never write a filtered set. Envelope corruption and duplicate ids are fatal.
/// A well-formed array with a broken row can still serve its other providers.
fn load_providers(path: &Path) -> Result<(ProviderSet, Vec<usize>), Problem> {
    let problem = match ProviderFile::open(path) {
        Ok(file) => return Ok(((*file.snapshot()).clone(), Vec::new())),
        Err(e @ (ProviderError::Invalid | ProviderError::Field { .. })) => e,
        Err(e) => return Err(e.into()),
    };
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Envelope {
        version: u32,
        providers: Vec<Box<RawValue>>,
    }
    let bytes = fs_store::read(path)
        .map_err(|_| Problem::Read)?
        .ok_or(Problem::Read)?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let Ok(doc) = serde_json::from_slice::<Envelope>(bytes) else {
        return Err(problem.into());
    };
    if doc.version != ProviderSet::VERSION || !bytes.trim_ascii_start().starts_with(b"{") {
        return Err(problem.into());
    }
    let mut ids = HashSet::new();
    let mut skipped = Vec::new();
    let mut providers = Vec::new();
    for (index, row) in doc.providers.into_iter().enumerate() {
        #[derive(Deserialize)]
        struct Id {
            id: String,
        }
        if let Ok(id) = serde_json::from_str::<Id>(row.get())
            && !ids.insert(id.id)
        {
            return Err(ProviderError::Id.into());
        }
        let single = format!(
            r#"{{"version":{},"providers":[{}]}}"#,
            doc.version,
            row.get()
        );
        match ProviderSet::parse(single.as_bytes()) {
            Ok(set) => providers.extend(set.providers),
            Err(_) => skipped.push(index),
        }
    }
    if skipped.is_empty() {
        return Err(problem.into());
    }
    Ok((
        ProviderSet {
            version: doc.version,
            providers,
        },
        skipped,
    ))
}
