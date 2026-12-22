use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, ErrorKind},
    path::Path,
    thread,
    time::{Duration, Instant},
};

/// A lock other processes see too. The system lets it go when its holder ends,
/// however it ends. The file stays: were it removed, two processes could each
/// hold the lock on a file of that name.
#[derive(Debug)]
pub struct FileLock(File);

impl FileLock {
    /// Waits up to `wait` for the lock on `path`, then fails with `TimedOut`.
    /// If the filesystem cannot lock the file, callers must not write.
    pub fn take(path: &Path, wait: Duration) -> io::Result<FileLock> {
        let file = open(path)?;
        wait_for_lock(wait, || file.try_lock())?;
        Ok(FileLock(file))
    }
}

fn wait_for_lock(
    wait: Duration,
    mut attempt: impl FnMut() -> Result<(), TryLockError>,
) -> io::Result<()> {
    let start = Instant::now();
    loop {
        match attempt() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if start.elapsed() < wait => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => return Err(ErrorKind::TimedOut.into()),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/lock.rs"]
mod tests;

impl Drop for FileLock {
    fn drop(&mut self) {
        // Windows lets go of a closed file's lock only some time later
        let _ = self.0.unlock();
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
