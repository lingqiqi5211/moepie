use std::{
    ffi::OsString,
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use serde::{Serialize, de::DeserializeOwned};

use super::{Access, FileLock, read, write_atomic};
use crate::clock::Clock;

/// One JSON value in one private file, shared with other moepie processes.
///
/// `<file>.bak` is a second copy of what moepie last wrote. A file that can't be
/// parsed is set aside as `<file>.bad-<time>` before it is written over, and
/// what it held comes from the `.bak`, or from memory. With neither, reading
/// and changing it both fail and the file is left as it is.
pub struct StateFile<T> {
    path: PathBuf,
    clock: Arc<dyn Clock>,
    /// What the file was last known to hold.
    last: Mutex<Snapshot<T>>,
    /// Held through a change, disk included: one writer at a time is its point.
    writing: Mutex<()>,
}

/// What a [`StateFile`] holds.
#[derive(Debug)]
pub struct Loaded<T> {
    pub value: Arc<T>,
    /// Why the file itself could not be used, for the user to be told, when
    /// `value` is the last one known instead.
    pub problem: Option<StoreError>,
}

/// None of these messages quotes the file, which may hold credentials.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("{} can't be read: {why}", path.display())]
    Unreadable { path: PathBuf, why: String },
    #[error("{} is being changed by another moepie; try again", path.display())]
    Busy { path: PathBuf },
}

struct Snapshot<T> {
    revision: u64,
    path: PathBuf,
    value: Option<Arc<T>>,
}

impl<T> Snapshot<T> {
    fn get(&self, path: &Path) -> Option<Arc<T>> {
        if self.path == path {
            self.value.clone()
        } else {
            None
        }
    }

    fn replace(&mut self, path: PathBuf, value: Option<Arc<T>>) {
        self.revision = self.revision.wrapping_add(1);
        self.path = path;
        self.value = value;
    }
}

struct Found<T> {
    value: Option<Arc<T>>,
    bad: Option<Bad>,
}

struct Bad {
    bytes: Vec<u8>,
    why: String,
}

impl<T: Serialize + DeserializeOwned> StateFile<T> {
    pub fn new(path: impl Into<PathBuf>, clock: Arc<dyn Clock>) -> Self {
        Self {
            path: path.into(),
            clock,
            last: Mutex::new(Snapshot {
                revision: 0,
                path: PathBuf::new(),
                value: None,
            }),
            writing: Mutex::new(()),
        }
    }

    /// What the file holds now, or `None` when there is no file.
    pub fn read(&self) -> Result<Option<Loaded<T>>, StoreError> {
        // No mutex across disk IO or user deserialization. A slow read may
        // return its own snapshot, but must never undo a more recent update.
        let revision = locked(&self.last).revision;
        let path = self.target()?;
        let found = match self.find(&path) {
            Ok(found) => found,
            Err(problem) => {
                let Some(value) = locked(&self.last).get(&path) else {
                    return Err(problem);
                };
                return Ok(Some(Loaded {
                    value,
                    problem: Some(problem),
                }));
            }
        };
        let problem = found.bad.map(|bad| self.unreadable(bad.why));
        let mut last = locked(&self.last);
        if last.revision == revision {
            last.replace(path, found.value.clone());
        }
        Ok(found.value.map(|value| Loaded { value, problem }))
    }

    /// Reads the file afresh and writes under a cross-process lock where
    /// supported, otherwise a process-local lock. On failure the original
    /// file stays as it was. `change`
    /// must not touch this file itself.
    pub fn update<R>(&self, change: impl FnOnce(&mut T) -> R) -> Result<R, StoreError>
    where
        T: Clone + Default,
    {
        let _one = locked(&self.writing);
        let (path, _lock) = self.lock_target()?;
        let found = self.find(&path)?;
        let mut value = found.value.as_deref().cloned().unwrap_or_default();
        let result = change(&mut value);
        // A custom serializer can include the value in its error, even in Debug.
        let mut bytes = serde_json::to_vec_pretty(&value).map_err(|_| {
            self.io(io::Error::new(
                ErrorKind::InvalidData,
                "cannot encode state as JSON",
            ))
        })?;
        bytes.push(b'\n');

        if let Some(bad) = found.bad {
            self.set_aside(&path, &bad.bytes).map_err(|e| self.io(e))?;
        }
        // The copy goes first: if the machine goes down during the second write
        // and ruins the file, the copy already holds the change.
        write_atomic(&beside(&path, ".bak"), &bytes, Access::Private).map_err(|e| self.io(e))?;
        write_atomic(&path, &bytes, Access::Private).map_err(|e| self.io(e))?;
        locked(&self.last).replace(path, Some(Arc::new(value)));
        Ok(result)
    }

    pub(crate) fn lock_target(&self) -> Result<(PathBuf, FileLock), StoreError> {
        // Derive all companion names from the same target, even for a dangling link.
        let path = self.target()?;
        let lock = FileLock::take(&beside(&path, ".lock"), Duration::from_secs(10)).map_err(
            |e| match e.kind() {
                ErrorKind::TimedOut => StoreError::Busy {
                    path: self.path.clone(),
                },
                _ => self.io(e),
            },
        )?;
        Ok((path, lock))
    }

    /// Repair only a still damaged primary. Never recreate a removed file,
    /// use a remembered value, or reserialize the backup.
    pub(crate) fn restore_backup(&self) -> Result<(), StoreError> {
        let _one = locked(&self.writing);
        let (path, _lock) = self.lock_target()?;
        let Some(bad) = read(&path).map_err(|e| self.io(e))? else {
            return Ok(());
        };
        if parse::<T>(&bad).is_ok() {
            return Ok(());
        }
        let copy = read(&beside(&path, ".bak"))
            .map_err(|e| self.io(e))?
            .ok_or_else(|| self.unreadable("missing backup".into()))?;
        let value = parse::<T>(&copy).map_err(|why| self.unreadable(why))?;
        self.set_aside(&path, &bad).map_err(|e| self.io(e))?;
        write_atomic(&path, &copy, Access::Private).map_err(|e| self.io(e))?;
        locked(&self.last).replace(path, Some(Arc::new(value)));
        Ok(())
    }

    fn find(&self, path: &Path) -> Result<Found<T>, StoreError> {
        let Some(bytes) = read(path).map_err(|e| self.io(e))? else {
            // Replacing a file never removes it, so one that is gone was taken
            // away on purpose, and its copy is not brought back.
            return Ok(Found {
                value: None,
                bad: None,
            });
        };
        let why = match parse(&bytes) {
            Ok(value) => {
                return Ok(Found {
                    value: Some(Arc::new(value)),
                    bad: None,
                });
            }
            Err(why) => why,
        };
        // the copy before memory: another process may have written since
        let copy = read(&beside(path, ".bak")).ok().flatten();
        let good = copy
            .and_then(|bytes| parse(&bytes).ok())
            .map(Arc::new)
            .or_else(|| locked(&self.last).get(path));
        match good {
            Some(value) => Ok(Found {
                value: Some(value),
                bad: Some(Bad { bytes, why }),
            }),
            None => Err(self.unreadable(why)),
        }
    }

    pub(crate) fn set_aside(&self, path: &Path, bytes: &[u8]) -> io::Result<()> {
        if already_archived(path, bytes)? {
            return Ok(());
        }
        let stamp = self.clock.now().strftime("%Y%m%d-%H%M%S").to_string();
        #[cfg(windows)]
        let create = |p: PathBuf| super::windows::create(&p, None, Access::Private);
        #[cfg(not(windows))]
        let create = |p: PathBuf| {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(p)
        };
        for n in 1..1000 {
            let suffix = match n {
                1 => format!(".bad-{stamp}"),
                n => format!(".bad-{stamp}-{n}"),
            };
            match create(beside(path, &suffix)) {
                Ok(mut file) => {
                    file.write_all(bytes)?;
                    return file.sync_all();
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::other("no free name to keep the bad file under"))
    }

    fn target(&self) -> Result<PathBuf, StoreError> {
        super::atomic::link_target(&self.path).map_err(|e| self.io(e))
    }

    fn io(&self, source: io::Error) -> StoreError {
        StoreError::Io {
            path: self.path.clone(),
            source,
        }
    }

    fn unreadable(&self, why: String) -> StoreError {
        StoreError::Unreadable {
            path: self.path.clone(),
            why,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

// A failed replacement leaves both the damage and its timestamped copy.
// Look across previous attempts under the same writer lock. An incomplete
// scan must not turn a permanent failure into a new archive on every beat.
fn already_archived(path: &Path, bad: &[u8]) -> io::Result<bool> {
    static SUFFIX: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
        regex_lite::Regex::new(r"^\.bad-[0-9]{8}-[0-9]{6}(-[0-9]+)?$").unwrap()
    });
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("missing file name"))?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    for (index, entry) in std::fs::read_dir(parent)?.enumerate() {
        if index >= 65_536 {
            return Err(io::Error::other(
                "too many entries to check for prior damage",
            ));
        }
        let entry = entry?;
        let file = entry.file_name();
        let matches = file
            .as_encoded_bytes()
            .strip_prefix(name.as_encoded_bytes())
            .and_then(|suffix| std::str::from_utf8(suffix).ok())
            .is_some_and(|suffix| SUFFIX.is_match(suffix));
        if !matches || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let copy = entry.path();
        // An unreadable historical copy is not evidence of a match. Preserve
        // the current damage separately when no readable equivalent exists.
        if entry
            .metadata()
            .is_ok_and(|meta| meta.len() == bad.len() as u64)
            && read(&copy).is_ok_and(|bytes| bytes.as_deref() == Some(bad))
        {
            super::restrict_private(&copy)?;
            return Ok(true);
        }
    }
    Ok(false)
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(suffix);
    name.into()
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    if text.trim_ascii().is_empty() {
        return Err("it is empty".into());
    }
    if text.iter().all(|&b| b == 0) {
        return Err(format!("{} bytes, every one zero", text.len()));
    }
    // serde's own message quotes the value it stopped at
    serde_json::from_slice(text).map_err(|e| {
        format!(
            "not what it should hold at line {}, column {}",
            e.line(),
            e.column()
        )
    })
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
