//! Admission uses the same gate and lease format as 0.1.x and rollback.
use super::{
    engine,
    locate::{exists, journal, validate},
    *,
};
use crate::fs_store::FileLock;
use std::fs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Data {
    Empty,
    Legacy,
    Current,
}

impl Environment {
    /// Read-only preflight. The authoritative check runs under the offline gate.
    pub fn leased(&self, root: &Path) -> Result<bool> {
        if self.data()?.0 != root {
            return Err(Error::Conflict);
        }
        match engine::idle(root) {
            Ok(()) => Ok(false),
            Err(Error::Busy) => Ok(true),
            Err(e) => Err(e),
        }
    }

    pub fn data(&self) -> Result<(PathBuf, Data)> {
        self.data_with_notice(|| {})
    }

    /// Notify the caller once if a nonempty unrelated `data` is passed over.
    pub fn data_with_notice(&self, ignored: impl FnOnce()) -> Result<(PathBuf, Data)> {
        let (root, present) = self.selection(ignored)?;
        if exists(&journal(&root)?)? {
            return Err(Error::Recovery);
        }
        validate(&root.join(engine::RUNTIME))?;
        validate(&root.join("v2"))?;
        let marked = exists(&root.join(engine::MARK))?;
        if marked != exists(&root.join(engine::PENDING))? {
            return Err(Error::Conflict);
        }
        if marked {
            let _: engine::Receipt = engine::load(&root.join(engine::RECEIPT))?;
        } else if exists(&root.join(engine::RECEIPT))? {
            return Err(Error::Conflict);
        }
        let data = if marked || exists(&root.join("v2"))? {
            Data::Current
        } else if present {
            Data::Legacy
        } else {
            Data::Empty
        };
        Ok((root, data))
    }
}

pub struct Lease {
    path: PathBuf,
    guard: Option<FileLock>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        drop(self.guard.take());
        let _ = fs::remove_file(&self.path);
    }
}

impl Migration<'_> {
    /// Recheck the selected data after taking the sibling lock. An intervening
    /// rollback, interrupted upgrade or second first launch must not be ignored.
    pub fn admit(&self, env: &Environment, root: &Path, data: Data) -> Result<Lease> {
        validate(root)?;
        let _lock = engine::lock(root)?;
        if data == Data::Legacy || env.data()? != (root.to_owned(), data) {
            return Err(Error::Conflict);
        }
        if !exists(root)? {
            tree::directory(root, self.progress)?;
        }
        // Only the active installation may change permissions. Selection,
        // previews and attempts to admit stale data must be read-only.
        #[cfg(windows)]
        crate::fs_store::protect_root(root, &env.home)?;
        let _gate = self.enter(root)?;
        let mut token = [0; 16];
        getrandom::fill(&mut token).map_err(|_| Error::Storage)?;
        let name = format!("{}{:032x}", engine::COOPERATING, u128::from_be_bytes(token));
        let path = root.join(engine::RUNTIME).join(name);
        if exists(&path)? {
            return Err(Error::Conflict);
        }
        let guard = FileLock::take(&path, Duration::ZERO)?;
        if !guard.cross_process() {
            return Err(Error::Busy);
        }
        Ok(Lease {
            path,
            guard: Some(guard),
        })
    }

    /// Keep both migration and service startup out while the owner removes
    /// this installation. Never erase a tree with an interrupted transaction.
    pub fn offline(&self, env: &Environment, root: &Path) -> Result<(FileLock, Option<FileLock>)> {
        validate(root)?;
        if !exists(root)? {
            return Err(Error::Conflict);
        }
        let lock = engine::lock(root)?;
        let (selected, data) = env.data()?;
        if selected != root {
            return Err(Error::Conflict);
        }
        // The sibling lock prevents a first launch. Leave a never-used
        // directory empty instead of manufacturing a runtime directory.
        let gate = if data == Data::Empty && !exists(&root.join(engine::RUNTIME))? {
            None
        } else {
            Some(self.enter(root)?)
        };
        Ok((lock, gate))
    }

    /// Only a first launch holding the lease may create this marker. A normal
    /// open failure must never turn an existing gateway into a fresh install.
    pub fn begin_setup(&self, root: &Path, data: Data) -> Result<bool> {
        let marker = root.join(engine::RUNTIME).join("initializing");
        if exists(&marker)? {
            if !marker.is_file() || exists(&root.join(engine::MARK))? {
                return Err(Error::Conflict);
            }
            return Ok(true);
        }
        if data != Data::Empty {
            return Ok(false);
        }
        tree::put(&marker, b"", self.progress)?;
        self.progress.checkpoint("initializing")?;
        Ok(true)
    }

    /// Complete interrupted setup without replacing a key, setting or ledger.
    pub fn complete_setup(&self, root: &Path) -> Result<()> {
        validate(&root.join("v2"))?;
        let private = root.join("v2/usage.jsonl");
        let public = root.join("usage.jsonl");
        if !exists(&private)? {
            if exists(&public)? {
                fs::hard_link(&public, &private).map_err(|_| Error::Volume)?;
            } else {
                tree::put(&private, b"", self.progress)?;
            }
        }
        if !exists(&public)? {
            fs::hard_link(&private, &public).map_err(|_| Error::Volume)?;
        }
        if !private.is_file() || !public.is_file() {
            return Err(Error::Conflict);
        }
        tree::sync_parent(&private)?;
        tree::sync_parent(&public)?;
        self.progress.checkpoint("usage.linked")?;
        engine::remove(
            &root.join(engine::RUNTIME).join("initializing"),
            self.progress,
        )
    }
}
