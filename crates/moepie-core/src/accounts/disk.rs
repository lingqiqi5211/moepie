//! 0.1.x locks the logical name, keeps the previous good bytes beside it and
//! follows a link only for the primary replacement. StateFile::update instead
//! keeps a second copy of the new value and has no conditional abort.
use super::{Error, records::Records};
use crate::{
    clock::Clock,
    fs_store::{self, Access, FileLock, StateFile},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

pub(super) struct Disk {
    pub root: PathBuf,
    file: StateFile<serde_json::Value>,
}

pub(super) struct Loaded {
    pub rows: Records,
    pub bytes: Option<Vec<u8>>,
    pub damaged: Option<Vec<u8>>,
}

impl Disk {
    pub fn new(root: &Path, clock: Arc<dyn Clock>) -> Self {
        Self {
            root: root.into(),
            file: StateFile::new(root.join("logins.json"), clock),
        }
    }

    pub fn disabled(&self) -> Result<bool, Error> {
        if std::env::var_os("MAGPIE_NO_ACCOUNTS").is_some_and(|v| {
            !matches!(
                v.to_string_lossy().trim().to_ascii_lowercase().as_str(),
                "" | "0" | "false"
            )
        }) {
            return Ok(true);
        }
        crate::migrate::account_discovery_off(&self.root).map_err(|e| match e {
            crate::migrate::Error::Config(_) => Error::InvalidData,
            _ => Error::Read,
        })
    }

    pub fn lock(&self) -> Result<FileLock, Error> {
        let path = self.root.join("logins.json.lock");
        FileLock::take(&path, Duration::from_secs(10)).map_err(|_| Error::Lock)
    }

    pub fn primary(&self) -> Result<Option<Vec<u8>>, Error> {
        read(self.file.path())
    }

    pub fn current(&self) -> Result<Loaded, Error> {
        self.read_logins(false)
    }

    pub fn backup_path(&self) -> PathBuf {
        self.root.join("logins.json.bak")
    }

    pub fn backup(&self) -> Result<Loaded, Error> {
        let bytes = read(&self.backup_path())?.ok_or(Error::InvalidData)?;
        let rows = Records::parse(&bytes)?;
        Ok(Loaded {
            rows,
            bytes: Some(bytes),
            damaged: None,
        })
    }

    pub fn load(&self) -> Result<Loaded, Error> {
        self.read_logins(true)
    }

    fn read_logins(&self, recover: bool) -> Result<Loaded, Error> {
        let Some(bytes) = self.primary()? else {
            return Ok(Loaded {
                rows: Records::default(),
                bytes: None,
                damaged: None,
            });
        };
        match Records::parse(&bytes) {
            Ok(rows) => Ok(Loaded {
                rows,
                bytes: Some(bytes),
                damaged: None,
            }),
            Err(e) if !recover => Err(e),
            Err(_) => {
                let mut good = self.backup()?;
                good.damaged = Some(bytes);
                Ok(good)
            }
        }
    }

    pub fn commit(&self, old: &Loaded, bytes: &[u8]) -> Result<(), Error> {
        let path = self.file.path();
        let backup = self.backup_path();
        if backup.is_symlink() {
            return Err(Error::Write);
        }
        if let Some(bad) = &old.damaged {
            self.file.set_aside(path, bad).map_err(|_| Error::Write)?;
        } else if let Some(previous) = &old.bytes {
            fs_store::write_atomic(&backup, previous, Access::Private).map_err(|_| Error::Write)?;
        }
        if read(path)?.as_deref() != old.damaged.as_deref().or(old.bytes.as_deref()) {
            return Err(Error::Conflict);
        }
        fs_store::write_atomic(path, bytes, Access::Private).map_err(|_| Error::Write)
    }
}

fn read(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    fs_store::read(path).map_err(|_| Error::Read)
}
