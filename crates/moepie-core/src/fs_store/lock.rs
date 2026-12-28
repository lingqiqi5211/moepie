use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};

/// Keep separate handles in this process serialized even on a lockless mount.
/// Never hold the set's mutex across IO or a wait.
static WRITERS: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

#[derive(Debug)]
pub struct FileLock {
    paths: BTreeSet<PathBuf>,
    file: Option<File>,
}

impl FileLock {
    /// A busy writer times out. On a filesystem without a lock service, only
    /// writers in this process are serialized. Never remove the lock file.
    pub fn take(path: &Path, wait: Duration) -> io::Result<FileLock> {
        let file = open(path)?;
        let start = Instant::now();
        let mut guard = Self::reserve(path, wait, Path::canonicalize)?;
        if wait_for_lock(wait.saturating_sub(start.elapsed()), || file.try_lock())? {
            guard.file = Some(file);
        }
        Ok(guard)
    }

    fn reserve(
        path: &Path,
        wait: Duration,
        canonicalize: impl FnOnce(&Path) -> io::Result<PathBuf>,
    ) -> io::Result<Self> {
        // SMB can allow opening a file but deny normalized name queries.
        // Keep the absolute spelling even on success so intermittent failures
        // cannot give two writers of the same path different reservations.
        let mut paths = BTreeSet::from([std::path::absolute(path)?]);
        if let Ok(resolved) = canonicalize(path) {
            paths.insert(resolved);
        }
        wait_for_lock(wait, || {
            let mut writers = WRITERS.lock().unwrap_or_else(PoisonError::into_inner);
            if !writers.is_disjoint(&paths) {
                return Err(TryLockError::WouldBlock);
            }
            writers.extend(paths.iter().cloned());
            Ok(())
        })?;
        Ok(FileLock { paths, file: None })
    }

    /// False on a lockless volume. Other machines cannot be excluded there.
    pub fn cross_process(&self) -> bool {
        self.file.is_some()
    }
}

fn no_lock_service(error: &io::Error) -> bool {
    #[cfg(unix)]
    if matches!(
        error.raw_os_error(),
        Some(libc::ENOLCK | libc::EOPNOTSUPP | libc::ENOSYS)
    ) {
        return true;
    }
    #[cfg(windows)]
    if matches!(error.raw_os_error(), Some(1 | 50)) {
        // INVALID_FUNCTION, NOT_SUPPORTED
        return true;
    }
    error.kind() == ErrorKind::Unsupported
}

fn wait_for_lock(
    wait: Duration,
    mut attempt: impl FnMut() -> Result<(), TryLockError>,
) -> io::Result<bool> {
    let start = Instant::now();
    let mut contended = false;
    loop {
        match attempt() {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) if start.elapsed() < wait => {
                contended = true;
                thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => return Err(ErrorKind::TimedOut.into()),
            Err(TryLockError::Error(e)) if !contended && no_lock_service(&e) => return Ok(false),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/lock.rs"]
mod tests;

impl Drop for FileLock {
    fn drop(&mut self) {
        // Windows lets go of a closed file's lock only some time later.
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
        let mut writers = WRITERS.lock().unwrap_or_else(PoisonError::into_inner);
        for path in &self.paths {
            writers.remove(path);
        }
    }
}

/// Coordinates with the plugin host's existing exclusive-create lock.
/// A busy marker belongs to its writer and is left untouched.
pub(crate) struct ExclusiveMarker {
    path: PathBuf,
    owner: String,
}

impl ExclusiveMarker {
    pub fn try_take(path: PathBuf) -> io::Result<Self> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let owner = format!("{:032x}", u128::from_le_bytes(random));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path)?;
        if let Err(error) = file.write_all(owner.as_bytes()) {
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        Ok(Self { path, owner })
    }
}

impl Drop for ExclusiveMarker {
    fn drop(&mut self) {
        let remove_owned = || -> io::Result<()> {
            if fs::read_to_string(&self.path)? == self.owner {
                fs::remove_file(&self.path)?;
            }
            Ok(())
        };
        #[cfg(windows)]
        {
            for _ in 0..5 {
                match remove_owned() {
                    Err(error) if matches!(error.raw_os_error(), Some(5 | 32 | 33)) => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    _ => return,
                }
            }
        }
        let _ = remove_owned();
    }
}

fn open(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    match options.open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            options.open(path)
        }
        result => result,
    }
}
