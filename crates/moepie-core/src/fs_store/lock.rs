use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    thread,
    time::{Duration, Instant, SystemTime},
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
        Self::take_open(path, wait, open(path, Open::Standard)?)
    }

    /// The caller owns the parent directory and decides whether to create
    /// the file. On Windows the handle denies file deletion and rename.
    pub(crate) fn take_protected(
        path: &Path,
        wait: Duration,
        create: bool,
    ) -> io::Result<FileLock> {
        let guard = Self::take_open(path, wait, open(path, Open::Protected { create })?)?;
        if !guard.names_file(path)? {
            return Err(ErrorKind::NotFound.into());
        }
        Ok(guard)
    }

    fn take_open(path: &Path, wait: Duration, file: File) -> io::Result<FileLock> {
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

    /// Call on a protected lock, whose handle denies deletion on Windows.
    pub(crate) fn names_file(&self, path: &Path) -> io::Result<bool> {
        let Some(file) = &self.file else {
            return Ok(false);
        };
        let held = file.metadata()?;
        let named = fs::symlink_metadata(path)?;
        if !held.is_file() || !named.is_file() {
            return Ok(false);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Ok((held.dev(), held.ino()) == (named.dev(), named.ino()))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            Ok(named.file_attributes() & 0x400 == 0 && held.created()? == named.created()?)
        }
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

// Match the plugin host's ten-second limit for the short auth lock. Legacy
// hosts leave an empty marker. Current writers use a random owner token.
struct StaleMarker {
    owner: Vec<u8>,
    modified: SystemTime,
}

impl StaleMarker {
    fn read(path: &Path) -> io::Result<Self> {
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::OpenOptionsExt;
            OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)?
        };
        #[cfg(windows)]
        let file = super::pin_file_for_read(path)?;
        let info = file.metadata()?;
        #[cfg(windows)]
        if std::os::windows::fs::MetadataExt::file_attributes(&info) & 0x0400 != 0 {
            return Err(ErrorKind::InvalidData.into());
        }
        if !info.is_file() {
            return Err(ErrorKind::InvalidData.into());
        }
        let modified = info.modified()?;
        if modified.elapsed().unwrap_or_default() <= Duration::from_secs(10) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let mut owner = Vec::new();
        // Read at most a small token even if another program replaced the file.
        file.take(129).read_to_end(&mut owner)?;
        if owner.len() > 128 {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(Self { owner, modified })
    }

    fn remove_if_unchanged(&self, path: &Path) -> io::Result<()> {
        let current = Self::read(path)?;
        if current.modified != self.modified || current.owner != self.owner {
            return Err(ErrorKind::AlreadyExists.into());
        }
        fs::remove_file(path)
    }
}

/// Coordinates with the plugin host's existing exclusive-create lock.
/// Only exclusive creation grants ownership, including after stale recovery.
pub(crate) struct ExclusiveMarker {
    path: PathBuf,
    owner: String,
}

impl ExclusiveMarker {
    /// Contention is retried by the sign-in worker, outside the logins lock.
    /// Access denied can be permanent and must remain a write failure.
    pub fn is_busy(error: &io::Error) -> bool {
        #[cfg(windows)]
        if matches!(error.raw_os_error(), Some(32 | 33)) {
            return true; // ERROR_SHARING_VIOLATION or ERROR_LOCK_VIOLATION
        }
        error.kind() == ErrorKind::AlreadyExists
    }

    pub fn try_take(path: PathBuf) -> io::Result<Self> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let owner = format!("{:032x}", u128::from_le_bytes(random));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = match options.open(&path) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                let recovered =
                    StaleMarker::read(&path).and_then(|marker| marker.remove_if_unchanged(&path));
                if let Err(error) = recovered
                    && error.kind() != ErrorKind::NotFound
                {
                    return Err(error);
                }
                options.open(&path)?
            }
            opened => opened?,
        };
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

enum Open {
    Standard,
    Protected { create: bool },
}

fn open(path: &Path, mode: Open) -> io::Result<File> {
    let (protected, create) = match mode {
        Open::Standard => (false, true),
        Open::Protected { create } => (true, create),
    };
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(create)
        .truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        if protected {
            options.custom_flags(libc::O_NOFOLLOW);
        }
    }
    #[cfg(windows)]
    if protected {
        use std::os::windows::fs::OpenOptionsExt;
        options
            .share_mode(3) // FILE_SHARE_READ | FILE_SHARE_WRITE
            .custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    match options.open(path) {
        Err(e) if !protected && e.kind() == ErrorKind::NotFound => {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            options.open(path)
        }
        result => result,
    }
}
