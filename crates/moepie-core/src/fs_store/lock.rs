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
    path: PathBuf,
    file: Option<File>,
}

impl FileLock {
    /// A busy writer times out. On a filesystem without a lock service, only
    /// writers in this process are serialized. Never remove the lock file.
    pub fn take(path: &Path, wait: Duration) -> io::Result<FileLock> {
        let file = open(path)?;
        let start = Instant::now();
        let path = path.canonicalize()?;
        wait_for_lock(wait, || {
            if WRITERS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(path.clone())
            {
                Ok(())
            } else {
                Err(TryLockError::WouldBlock)
            }
        })?;
        let mut guard = FileLock { path, file: None };
        if wait_for_lock(wait.saturating_sub(start.elapsed()), || file.try_lock())? {
            guard.file = Some(file);
        }
        Ok(guard)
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
        WRITERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.path);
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
