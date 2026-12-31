use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, ErrorKind},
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
        Self::take_open(path, wait, Open::Standard)
    }

    /// The caller owns the parent directory and decides whether to create
    /// the file. On Windows the handle denies file deletion and rename.
    pub(crate) fn take_protected(
        path: &Path,
        wait: Duration,
        create: bool,
    ) -> io::Result<FileLock> {
        let guard = Self::take_open(path, wait, Open::Protected { create })?;
        if !guard.names_file(path)? {
            return Err(ErrorKind::NotFound.into());
        }
        Ok(guard)
    }

    /// A single protected attempt. Writers requiring interprocess exclusion
    /// must fail on a mount that can only offer the process-local reservation.
    pub(crate) fn try_take_system(path: &Path) -> io::Result<FileLock> {
        let guard = Self::take_open(path, Duration::ZERO, Open::Protected { create: true })?;
        guard.verify_system(path)?;
        Ok(guard)
    }

    pub(crate) fn verify_system(&self, path: &Path) -> io::Result<()> {
        if !self.cross_process() {
            return Err(ErrorKind::Unsupported.into());
        }
        if !self.names_file(path)? {
            return Err(ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    fn take_open(path: &Path, wait: Duration, mode: Open) -> io::Result<FileLock> {
        let start = Instant::now();
        let remaining = || wait.saturating_sub(start.elapsed());
        let file = open(path, mode, wait)?;
        let mut guard = Self::reserve(path, remaining(), Path::canonicalize)?;
        if wait_for_lock(remaining(), || file.try_lock())? {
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

enum Open {
    Standard,
    Protected { create: bool },
}

fn open(path: &Path, mode: Open, wait: Duration) -> io::Result<File> {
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
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.create(false).custom_flags(0x0020_0000);
        if protected {
            options.share_mode(3); // FILE_SHARE_READ | FILE_SHARE_WRITE
        }
    }
    let acquire = || {
        #[cfg(windows)]
        {
            if !create || !super::windows::reserve(path)? {
                super::restrict_private(path)?;
            }
            let file = options.open(path)?;
            super::windows::check_file(&file)?;
            Ok(file)
        }
        #[cfg(not(windows))]
        {
            let _ = wait;
            options.open(path)
        }
    };
    #[cfg(windows)]
    let acquire = {
        // An exclusive creator holds this name while applying the DACL.
        // A single probe must return busy without sleeping in an async caller.
        let start = Instant::now();
        move || loop {
            match acquire() {
                Err(e) if super::atomic::is_sharing_violation(&e) => {
                    let left = wait.saturating_sub(start.elapsed());
                    if left.is_zero() {
                        return Err(ErrorKind::TimedOut.into());
                    }
                    thread::sleep(left.min(Duration::from_millis(5)));
                }
                result => return result,
            }
        }
    };
    match acquire() {
        Err(e) if !protected && e.kind() == ErrorKind::NotFound => {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            acquire()
        }
        result => result,
    }
}
