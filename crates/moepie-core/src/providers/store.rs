//! A provider edit is conditional. Unlike a StateFile update it must never
//! start from a default, the in-memory snapshot or an older backup.

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use crate::fs_store::{self, Access, FileLock};

use super::{ProviderError, ProviderSet, ProviderSettings, ProviderStore, keys::fresh_id};

/// The request path only clones `snapshot`. The service calls `reload` on a
/// file change or a poll, off the async executor. A failed reload is reported
/// to that caller and does not invalidate requests already in flight.
pub struct ProviderFile {
    path: PathBuf,
    current: Mutex<Arc<ProviderSet>>,
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/provider_sign_in.rs"]
mod tests;

type SaveBeforeLogin<'a> = dyn FnMut(&mut ProviderSettings) -> Result<(), ProviderError> + 'a;

enum Write {
    Changed,
    Replace,
}

impl ProviderFile {
    /// Explicit first use. Never replace a file, even an unreadable one.
    pub fn create(path: &Path) -> Result<Self, ProviderError> {
        let path = target(path)?;
        let _lock = lock(&path)?;
        if let Some(bytes) = read(&path)? {
            ProviderSet::check_version(&bytes)?;
            return Err(ProviderError::Exists);
        }
        let set = ProviderSet {
            version: ProviderSet::VERSION,
            providers: Vec::new(),
        };
        save(&path, None, &set)?;
        Ok(Self {
            path,
            current: Mutex::new(Arc::new(set)),
        })
    }

    /// Open the actual target of a link so aliases share a lock and backups.
    pub fn open(path: &Path) -> Result<Self, ProviderError> {
        let path = target(path)?;
        let _lock = lock(&path)?;
        let (set, _) = load(&path)?;
        Ok(Self {
            path,
            current: Mutex::new(Arc::new(set)),
        })
    }

    /// After a failed save, check both destinations without publishing, editing
    /// a row or overwriting the previous backup. Do not wait on a busy editor.
    pub fn check_writable(path: &Path) -> Result<(), ProviderError> {
        let path = target(path)?;
        let _lock = try_lock(&path)?;
        let bytes = read(&path)?.ok_or(ProviderError::Missing)?;
        ProviderSet::parse(&bytes)?;
        fs_store::probe_replace(&beside(&path, ".bak")).map_err(|_| ProviderError::Backup)?;
        fs_store::probe_replace(&path).map_err(|_| ProviderError::Io)
    }

    fn publish(&self, set: ProviderSet) -> Arc<ProviderSet> {
        let next = Arc::new(set);
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = Arc::clone(&next);
        next
    }

    fn change(
        &self,
        edit: impl FnOnce(&mut ProviderSet) -> Result<Write, ProviderError>,
    ) -> Result<Arc<ProviderSet>, ProviderError> {
        // Serialize reloads too. A slow reader must not publish a stale
        // generation over a write that just finished.
        let _lock = lock(&self.path)?;
        let (mut set, bytes) = load(&self.path)?;
        match edit(&mut set)? {
            Write::Changed => {
                save(&self.path, Some(&bytes), &set)?;
            }
            Write::Replace => replace(&self.path, Some(&bytes), &bytes)?,
        }
        Ok(self.publish(set))
    }

    /// A sign-in can learn the final proxy owner only inside the login lock.
    /// Check the revision before entering it, even for an inherited route.
    pub(crate) fn update_if_changed(
        &self,
        id: &str,
        revision: &str,
        pending: Option<ProviderSettings>,
        edit: impl FnOnce(
            &mut ProviderSettings,
            usize,
            &mut SaveBeforeLogin<'_>,
        ) -> Result<(), ProviderError>,
    ) -> Result<(), ProviderError> {
        if let Some(mut draft) = pending {
            self.change(|set| {
                if draft.id != id
                    || !draft.account_only
                    || !draft.enabled
                    || draft.revision() != revision
                    || set.providers.iter().any(|p| p.id.eq_ignore_ascii_case(id))
                {
                    return Err(ProviderError::Conflict);
                }
                let index = set.providers.len();
                draft.validate_update(index)?;
                draft.generation = fresh_id()?;
                edit(&mut draft, index, &mut |_| Err(ProviderError::Conflict))?;
                set.providers.push(draft);
                Ok(Write::Changed)
            })?;
            return Ok(());
        }
        let _lock = lock(&self.path)?;
        let (mut set, mut bytes) = load(&self.path)?;
        let index = checked_index(&set, id, revision)?;
        let mut provider = set.providers[index].clone();
        let mut current = revision.to_owned();
        // A Copilot rename can save its preferences under both locks before
        // publishing the login rows. Repeating the same save is a no-op.
        let mut persist = |p: &mut ProviderSettings| {
            if p.id != id {
                return Err(ProviderError::Conflict);
            }
            if p.revision() == current {
                return Ok(());
            }
            p.validate_update(index)?;
            p.generation = fresh_id()?;
            set.providers[index] = p.clone();
            bytes = save(&self.path, Some(&bytes), &set)?;
            current = p.revision();
            Ok(())
        };
        edit(&mut provider, index, &mut persist)?;
        persist(&mut provider)?;
        self.publish(set);
        Ok(())
    }

    fn update_inner(
        &self,
        id: &str,
        revision: &str,
        edit: impl FnOnce(&mut ProviderSettings, usize) -> Result<(), ProviderError>,
    ) -> Result<Arc<ProviderSet>, ProviderError> {
        self.change(|set| {
            let index = checked_index(set, id, revision)?;
            let p = &mut set.providers[index];
            edit(p, index)?;
            if p.id != id {
                return Err(ProviderError::Id.at(format!("providers[{index}].id")));
            }
            p.validate_update(index)?;
            if p.revision() == revision {
                return Ok(Write::Replace);
            }
            p.generation = fresh_id()?;
            Ok(Write::Changed)
        })
    }
}

impl ProviderSettings {
    pub(crate) fn validate_update(&mut self, index: usize) -> Result<(), ProviderError> {
        self.validate()
            .map_err(|e| e.at(format!("providers[{index}]")))?;
        self.check_project_save()?;
        self.check_tls_save()
    }
}

impl ProviderStore for ProviderFile {
    fn snapshot(&self) -> Arc<ProviderSet> {
        Arc::clone(&self.current.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn reload(&self) -> Result<Arc<ProviderSet>, ProviderError> {
        let _lock = lock(&self.path)?;
        let (set, _) = load(&self.path)?;
        Ok(self.publish(set))
    }

    fn insert(&self, mut provider: ProviderSettings) -> Result<Arc<ProviderSet>, ProviderError> {
        self.change(|set| {
            if set.get(&provider.id).is_some() {
                return Err(ProviderError::Exists);
            }
            provider
                .validate()
                .map_err(|e| e.at(format!("providers[{}]", set.providers.len())))?;
            provider.check_project_save()?;
            provider.check_tls_save()?;
            provider.generation = fresh_id()?;
            set.providers.push(provider);
            Ok(Write::Changed)
        })
    }

    fn update(
        &self,
        id: &str,
        revision: &str,
        edit: impl FnOnce(&mut ProviderSettings) -> Result<(), ProviderError>,
    ) -> Result<Arc<ProviderSet>, ProviderError> {
        self.update_inner(id, revision, |p, _| edit(p))
    }

    fn delete(&self, id: &str, revision: &str) -> Result<Arc<ProviderSet>, ProviderError> {
        self.change(|set| {
            let index = checked_index(set, id, revision)?;
            set.providers.remove(index);
            Ok(Write::Changed)
        })
    }
}

fn checked_index(set: &ProviderSet, id: &str, revision: &str) -> Result<usize, ProviderError> {
    let i = set
        .providers
        .iter()
        .position(|p| p.id == id)
        .ok_or(ProviderError::NotFound)?;
    if set.providers[i].revision() != revision {
        return Err(ProviderError::Conflict);
    }
    Ok(i)
}

pub(crate) fn target(path: &Path) -> Result<PathBuf, ProviderError> {
    match fs_store::resolve(path) {
        Ok(p) => Ok(p),
        Err(e) if e.kind() == ErrorKind::NotFound && !path.is_symlink() => {
            std::path::absolute(path).map_err(|_| ProviderError::Io)
        }
        Err(_) => Err(ProviderError::Io),
    }
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub(crate) fn lock(path: &Path) -> Result<FileLock, ProviderError> {
    lock_within(path, Duration::from_secs(10))
}

/// Fails at once while another writer has the file.
pub(crate) fn try_lock(path: &Path) -> Result<FileLock, ProviderError> {
    lock_within(path, Duration::ZERO)
}

fn lock_within(path: &Path, wait: Duration) -> Result<FileLock, ProviderError> {
    let lock = FileLock::take(&beside(path, ".lock"), wait).map_err(|e| match e.kind() {
        ErrorKind::TimedOut => ProviderError::Busy,
        _ => ProviderError::Io,
    })?;
    // A link installed in place of the resolved file would need a different lock.
    if path.is_symlink() {
        return Err(ProviderError::Io);
    }
    Ok(lock)
}

pub(crate) fn read(path: &Path) -> Result<Option<Vec<u8>>, ProviderError> {
    fs_store::read(path).map_err(|_| ProviderError::Io)
}

fn load(path: &Path) -> Result<(ProviderSet, Vec<u8>), ProviderError> {
    let bytes = read(path)?.ok_or(ProviderError::Missing)?;
    match ProviderSet::parse(&bytes) {
        Ok(set) => Ok((set, bytes)),
        Err(ProviderError::NewerVersion) => Err(ProviderError::NewerVersion),
        Err(problem) => {
            keep_invalid(path, &bytes)?;
            Err(problem)
        }
    }
}

pub(crate) fn keep_invalid(path: &Path, bytes: &[u8]) -> Result<(), ProviderError> {
    let (copy, kept) = bad_copy(path, bytes)?;
    if kept {
        return fs_store::restrict_private(&copy).map_err(|_| ProviderError::Backup);
    }
    private_copy(&copy, bytes)
}

/// Whether `keep_invalid` would write a copy. False once these bytes have one
/// or when none can be made, so a reader doesn't take the lock in vain.
pub(crate) fn needs_copy(path: &Path, bytes: &[u8]) -> bool {
    matches!(bad_copy(path, bytes), Ok((_, false)))
}

/// Where a malformed edit's copy belongs, and if it is there already. Repeated
/// polls on the same edit keep one copy. Never reuse another edit's slot, even
/// if making a fresh backup is impossible.
fn bad_copy(path: &Path, bytes: &[u8]) -> Result<(PathBuf, bool), ProviderError> {
    // A user can remove an older archive without removing the later ones.
    let mut free = None;
    for n in 1..=100 {
        let copy = beside(path, &format!(".bad-{n}"));
        if copy.is_symlink() {
            continue;
        }
        match fs_store::read(&copy) {
            Ok(Some(old)) if old == bytes => return Ok((copy, true)),
            Ok(None) if free.is_none() => free = Some(copy),
            Err(_) if free.is_none() => return Err(ProviderError::Backup),
            _ => (),
        }
    }
    free.map(|copy| (copy, false)).ok_or(ProviderError::Backup)
}

fn private_copy(path: &Path, bytes: &[u8]) -> Result<(), ProviderError> {
    if path.is_symlink() {
        return Err(ProviderError::Backup);
    }
    fs_store::write_atomic(path, bytes, Access::Private).map_err(|_| ProviderError::Backup)
}

fn save(path: &Path, previous: Option<&[u8]>, set: &ProviderSet) -> Result<Vec<u8>, ProviderError> {
    let mut bytes = serde_json::to_vec_pretty(set).map_err(|_| ProviderError::Invalid)?;
    bytes.push(b'\n');
    save_bytes(path, previous, &bytes)?;
    Ok(bytes)
}

pub(crate) fn save_bytes(
    path: &Path,
    previous: Option<&[u8]>,
    bytes: &[u8],
) -> Result<(), ProviderError> {
    if let Some(old) = previous
        && old != bytes
    {
        private_copy(&beside(path, ".bak"), old)?;
    }
    replace(path, previous, bytes)
}

fn replace(path: &Path, previous: Option<&[u8]>, bytes: &[u8]) -> Result<(), ProviderError> {
    // Catch an editor that ignored the lock while our edit was in progress.
    if path.is_symlink() || read(path)?.as_deref() != previous {
        return Err(ProviderError::Conflict);
    }
    fs_store::write_atomic(path, bytes, Access::Private).map_err(|_| ProviderError::Io)
}
