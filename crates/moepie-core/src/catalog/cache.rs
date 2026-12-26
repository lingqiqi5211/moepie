//! Blocking disk operations for a background catalog owner. Never call this
//! from a model lookup. The writer compares generations under the file lock
//! only after a complete response has been validated.
use super::{
    Live, Metadata, Refresh,
    metadata::DEV_LIMIT,
    transport::{FetchError, Fetcher, url},
};
use crate::{
    clock::{Clock, SystemClock},
    fs_store::{self, Access, FileLock, Loaded, StateFile, StoreError, write_atomic},
    providers::ProviderSettings,
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::time::timeout;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(try_from = "Live", into = "Live")]
struct Saved(Live);
impl From<Saved> for Live {
    fn from(v: Saved) -> Self {
        v.0
    }
}
impl TryFrom<Live> for Saved {
    type Error = &'static str;
    fn try_from(v: Live) -> Result<Self, Self::Error> {
        if v.models.is_empty()
            || v.models.iter().any(|m| m.id.trim().is_empty())
            || v.timestamp().is_none()
        {
            return Err("incomplete live directory");
        }
        Ok(Self(v))
    }
}
impl Live {
    pub fn timestamp(&self) -> Option<Timestamp> {
        self.fetched_at.as_deref()?.parse().ok()
    }
}

// A request's timestamp is its start time. Read the wall clock again under
// the write lock so a slow reply cannot undo a newer, valid generation.
fn newer(stored: Option<Timestamp>, incoming: Option<Timestamp>) -> bool {
    stored > incoming && stored <= Some(SystemClock.now())
}

// Only disposable catalogs can recover without an old generation. Keep
// ordinary read failures visible and leave the damaged file alone until a
// complete replacement is ready.
fn previous<T: Serialize + serde::de::DeserializeOwned>(
    file: &StateFile<T>,
) -> Result<Option<Loaded<T>>, FetchError> {
    match file.read() {
        Ok(value) => Ok(value),
        Err(StoreError::Unreadable { .. }) => Ok(None),
        Err(_) => Err(FetchError::Cache),
    }
}

fn publish<T>(
    file: &StateFile<T>,
    replacement: T,
    stamp: impl Fn(&T) -> Option<Timestamp>,
) -> Result<(), FetchError>
where
    T: Clone + Default + Serialize + serde::de::DeserializeOwned,
{
    let update = || {
        file.update(|current| {
            if newer(stamp(current), stamp(&replacement)) {
                return Err(FetchError::Conflict);
            }
            *current = replacement.clone();
            Ok(())
        })
    };
    match update() {
        Ok(result) => return result,
        Err(StoreError::Unreadable { .. }) => {}
        Err(_) => return Err(FetchError::Cache),
    }
    // Supply a valid backup only if no process has repaired the cache since
    // the failed update. StateFile then archives the bad bytes and rechecks
    // the timestamp under the same lock as any ordinary writer.
    let path = fs_store::resolve(file.path()).map_err(|_| FetchError::Cache)?;
    {
        let _lock = FileLock::take(&path.with_added_extension("lock"), Duration::from_secs(10))
            .map_err(|_| FetchError::Cache)?;
        if matches!(file.read(), Err(StoreError::Unreadable { .. })) {
            let data = serde_json::to_vec(&replacement).map_err(|_| FetchError::Cache)?;
            write_atomic(&path.with_added_extension("bak"), &data, Access::Private)
                .map_err(|_| FetchError::Cache)?;
        }
    }
    update().map_err(|_| FetchError::Cache)?
}

struct Flight<'a>(&'a AtomicBool);
impl<'a> Flight<'a> {
    fn begin(flag: &'a AtomicBool) -> Result<Self, FetchError> {
        if flag.swap(true, Ordering::AcqRel) {
            return Err(FetchError::Busy);
        }
        Ok(Self(flag))
    }
}
impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// One owner per provider, reused across background refreshes. Its filename
/// is independent of the spelling and path separators of the provider ID.
pub struct LiveCache {
    id: String,
    file: StateFile<Saved>,
    busy: AtomicBool,
}
impl LiveCache {
    pub fn new(root: &Path, provider: &str) -> Self {
        let name = format!("{:x}.json", Sha256::digest(provider.as_bytes()));
        Self {
            id: provider.into(),
            file: StateFile::new(root.join("live").join(name), Arc::new(SystemClock)),
            busy: AtomicBool::new(false),
        }
    }
    pub fn path(&self) -> &Path {
        self.file.path()
    }
    /// Remove only this provider's disposable listing and its backup. Never
    /// resolve a link to a deletion target or walk the cache directory.
    pub fn discard(&self) -> std::io::Result<()> {
        let path = self.path();
        let _lock = FileLock::take(&path.with_added_extension("lock"), Duration::from_secs(10))?;
        for file in [path.with_added_extension("bak"), path.to_owned()] {
            match std::fs::remove_file(file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => (),
            }
        }
        Ok(())
    }
    pub fn load(&self) -> Result<Option<Loaded<Live>>, FetchError> {
        Ok(self
            .file
            .read()
            .map_err(|_| FetchError::Cache)?
            .map(|v| Loaded {
                problem: v.problem,
                value: Arc::new(v.value.0.clone()),
            }))
    }
    /// A disposable listing can be rebuilt after a parse failure. Keep IO
    /// errors distinct from the absence of a usable previous generation.
    pub fn baseline(&self) -> Result<Option<Live>, FetchError> {
        Ok(previous(&self.file)?.map(|v| v.value.0.clone()))
    }
    /// Keep another publisher out while the editor applies a delta based on
    /// the old generation. No lock spans the network request.
    pub fn if_current<T>(
        &self,
        old: Option<&Live>,
        apply: impl FnOnce() -> T,
    ) -> Result<T, FetchError> {
        let path = fs_store::resolve(self.path()).map_err(|_| FetchError::Cache)?;
        let _lock = FileLock::take(&path.with_added_extension("lock"), Duration::from_secs(10))
            .map_err(|_| FetchError::Cache)?;
        if self.baseline()?.as_ref().and_then(Live::timestamp) != old.and_then(Live::timestamp) {
            return Err(FetchError::Conflict);
        }
        Ok(apply())
    }
    /// Revalidate both files under the writer lock before copying any bytes.
    pub fn restore_backup(&self) -> Result<(), FetchError> {
        self.file.restore_backup().map_err(|_| FetchError::Cache)
    }
    pub fn store(&self, live: Live) -> Result<(), FetchError> {
        let saved = Saved::try_from(live).map_err(|_| FetchError::Empty)?;
        publish(&self.file, saved, |s| s.0.timestamp())
    }
    /// Drive from a background worker. Disk is touched before and after the
    /// HTTP operation, with neither a store lock nor a reader lock across it.
    pub async fn refresh(
        &self,
        f: &Fetcher<'_>,
        p: &ProviderSettings,
        db: &Metadata,
        now: Timestamp,
    ) -> Result<Refresh, FetchError> {
        if self.id != p.id {
            return Err(FetchError::Invalid);
        }
        let _flight = Flight::begin(&self.busy)?;
        let old = previous(&self.file)?;
        let new = timeout(
            Duration::from_secs(60),
            f.fetch(p, db, old.as_ref().map(|v| &v.value.0), now),
        )
        .await
        .map_err(|_| FetchError::Timeout)??;
        self.store(new.live.clone())?;
        Ok(new)
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
struct Sources {
    fetched: String,
    api: Option<Box<RawValue>>,
    labs: Option<Box<RawValue>>,
}
impl Sources {
    fn time(&self) -> Option<Timestamp> {
        self.fetched.parse().ok()
    }
    fn decode(&self) -> Result<Metadata, FetchError> {
        let api = self.api.as_ref().ok_or(FetchError::Cache)?;
        Metadata::parse(
            api.get().as_bytes(),
            self.labs.as_ref().map(|v| v.get().as_bytes()),
        )
        .map_err(|_| FetchError::Malformed)
    }
}
/// A backup or a bundled result can be reported without publishing a blank
/// directory. A failed labs fetch never invalidates a good vendor update.
pub struct SourcesResult {
    pub metadata: Metadata,
    pub fetched: Option<Timestamp>,
    pub problem: Option<FetchError>,
    pub has_labs: bool,
}
pub struct MetadataCache {
    root: PathBuf,
    busy: AtomicBool,
}
impl MetadataCache {
    pub const API: &'static str = "https://models.dev/api.json";
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.join("models.dev.json"),
            busy: AtomicBool::new(false),
        }
    }
    fn file(&self) -> StateFile<Sources> {
        StateFile::new(self.root.clone(), Arc::new(SystemClock))
    }
    pub fn load(&self) -> Result<SourcesResult, FetchError> {
        let saved = self.file().read();
        if let Ok(Some(v)) = &saved
            && let Ok(metadata) = v.value.decode()
        {
            return Ok(SourcesResult {
                metadata,
                fetched: v.value.time(),
                problem: v.problem.as_ref().map(|_| FetchError::Cache),
                has_labs: v.value.labs.is_some(),
            });
        }
        Ok(SourcesResult {
            metadata: Metadata::bundled().map_err(|_| FetchError::Malformed)?,
            fetched: None,
            problem: (!matches!(saved, Ok(None))).then_some(FetchError::Cache),
            has_labs: false,
        })
    }
    pub async fn refresh(
        &self,
        f: &Fetcher<'_>,
        api: &str,
        now: Timestamp,
    ) -> Result<SourcesResult, FetchError> {
        self.refresh_if(f, api, now, || Ok(())).await
    }
    /// Check the host's current policy after the final download and validation,
    /// before taking the cache write lock. No lock is held across the callback.
    pub async fn refresh_if(
        &self,
        f: &Fetcher<'_>,
        api: &str,
        now: Timestamp,
        before_publish: impl FnOnce() -> Result<(), FetchError>,
    ) -> Result<SourcesResult, FetchError> {
        let _flight = Flight::begin(&self.busy)?;
        let file = self.file();
        let previous = previous(&file)?;
        let mut sources = Sources {
            fetched: now.to_string(),
            api: Some(download(f, api).await?),
            labs: previous.and_then(|v| v.value.labs.clone()),
        };
        let mut problem = None;
        if let Some(base) = api.strip_suffix("/api.json") {
            match download(f, &format!("{base}/models.json")).await {
                Ok(raw) if Metadata::parse_labs(raw.get().as_bytes()).is_ok() => {
                    sources.labs = Some(raw)
                }
                Ok(_) => problem = Some(FetchError::Malformed),
                Err(e) => problem = Some(e),
            }
        }
        let metadata = sources.decode()?;
        let has_labs = sources.labs.is_some();
        before_publish()?;
        publish(&file, sources, Sources::time)?;
        Ok(SourcesResult {
            metadata,
            fetched: Some(now),
            problem,
            has_labs,
        })
    }
}
async fn download(f: &Fetcher<'_>, at: &str) -> Result<Box<RawValue>, FetchError> {
    let at = url(at)?;
    let (status, b) = timeout(
        Duration::from_secs(30),
        f.get(&at, None, Default::default(), DEV_LIMIT),
    )
    .await
    .map_err(|_| FetchError::Timeout)??;
    if status != 200 {
        return Err(FetchError::Status(status));
    }
    RawValue::from_string(String::from_utf8(b).map_err(|_| FetchError::Malformed)?)
        .map_err(|_| FetchError::Malformed)
}
