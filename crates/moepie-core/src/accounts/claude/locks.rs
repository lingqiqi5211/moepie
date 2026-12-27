//! Claude Code's mkdir locks protect its own writes. The gate beside a
//! saved directory serializes run admission with handover across processes.

use super::super::Error;
use crate::{clock::Clock, fs_store::FileLock, logins::nonce};
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::{
    task::JoinHandle,
    time::{Instant, sleep},
};

fn suffix(path: &Path, s: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(s);
    name.into()
}

async fn pause(deadline: Instant) -> Result<(), Error> {
    if Instant::now() >= deadline {
        return Err(Error::Lock);
    }
    sleep(Duration::from_millis(100)).await;
    Ok(())
}

async fn exclusive(path: &Path, until: Instant) -> Result<FileLock, Error> {
    loop {
        match FileLock::take(path, Duration::ZERO) {
            Ok(lock) if lock.cross_process() => return Ok(lock),
            Err(e) if e.kind() == io::ErrorKind::TimedOut => pause(until).await?,
            _ => return Err(Error::Lock),
        }
    }
}

pub(super) struct Mark {
    path: PathBuf,
    lock: Option<FileLock>,
}

impl Drop for Mark {
    fn drop(&mut self) {
        self.lock.take();
        let _ = fs::remove_file(&self.path);
    }
}

pub(super) async fn gate(dir: &Path) -> Result<FileLock, Error> {
    exclusive(
        &suffix(dir, ".admit.lock"),
        Instant::now() + Duration::from_secs(90),
    )
    .await
}

pub(super) async fn mark(dir: &Path) -> Result<Mark, Error> {
    let path = suffix(
        dir,
        &format!(
            ".run-{}-{}.lock",
            std::process::id(),
            nonce().map_err(|_| Error::Lock)?
        ),
    );
    let lock = exclusive(&path, Instant::now()).await?;
    Ok(Mark {
        path,
        lock: Some(lock),
    })
}

pub(super) async fn drain(dir: &Path) -> Result<(), Error> {
    let until = Instant::now() + Duration::from_secs(90);
    let prefix = format!(
        "{}.run-",
        dir.file_name()
            .and_then(|p| p.to_str())
            .ok_or(Error::InvalidData)?
    );
    for entry in fs::read_dir(dir.parent().ok_or(Error::Read)?).map_err(|_| Error::Read)? {
        let entry = entry.map_err(|_| Error::Read)?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(&prefix) && name.ends_with(".lock") {
            let path = entry.path();
            let lock = exclusive(&path, until).await?;
            drop(lock);
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

struct Lease {
    // None permanently disqualifies this owner, even after path reuse.
    handle: Option<fs::File>,
    modified: SystemTime,
    stale: Duration,
    clock: Arc<dyn Clock>,
}

impl Lease {
    fn owns(&self, path: &Path) -> io::Result<bool> {
        let Some(file) = &self.handle else {
            return Ok(false);
        };
        let current = fs::symlink_metadata(path)?;
        if !current.is_dir() || current.modified()? != self.modified {
            return Ok(false);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let opened = file.metadata()?;
            if (opened.dev(), opened.ino()) != (current.dev(), current.ino()) {
                return Ok(false);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            // A live handle denies delete sharing. Also reject redirection
            // through a junction or a change to the creation timestamp.
            if current.file_attributes() & 0x400 != 0
                || file.metadata()?.created()? != current.created()?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn check(&mut self, path: &Path) -> Result<SystemTime, Error> {
        let now = SystemTime::try_from(self.clock.now());
        if let Ok(now) = now
            && !now
                .duration_since(self.modified)
                .is_ok_and(|d| d > self.stale)
            && self.owns(path).unwrap_or(false)
        {
            return Ok(now);
        }
        self.handle.take();
        Err(Error::Lock)
    }
    fn touch(&mut self, path: &Path) -> Result<(), Error> {
        let now = self.check(path)?;
        let handle = self.handle.as_ref().ok_or(Error::Lock)?;
        handle.set_modified(now).map_err(|_| Error::Lock)?;
        self.modified = handle
            .metadata()
            .and_then(|m| m.modified())
            .map_err(|_| Error::Lock)?;
        Ok(())
    }
}

struct Guard {
    path: PathBuf,
    lease: Arc<std::sync::Mutex<Lease>>,
    heartbeat: JoinHandle<()>,
}

impl Guard {
    fn check(&self) -> Result<(), Error> {
        self.lease
            .lock()
            .map_err(|_| Error::Lock)?
            .check(&self.path)
            .map(|_| ())
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.heartbeat.abort();
        // Aborting a task is asynchronous. Take its only directory handle
        // under the same mutex so Windows can immediately reclaim the path.
        let mut lease = self
            .lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let owned = lease.check(&self.path).is_ok();
        drop(lease.handle.take());
        if owned {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

#[cfg(windows)]
use crate::fs_store::directory_for_heartbeat as directory;
#[cfg(unix)]
use fs::File as Directory;
#[cfg(unix)]
fn directory(path: &Path) -> io::Result<fs::File> {
    Directory::open(path)
}

async fn take(path: PathBuf, stale: u64, clock: Arc<dyn Clock>) -> Result<Guard, Error> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match fs::create_dir(&path) {
            Ok(()) => break,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let now = SystemTime::try_from(clock.now()).map_err(|_| Error::Lock)?;
                if let Ok(meta) = fs::symlink_metadata(&path)
                    && meta.is_dir()
                    && let Ok(t) = meta.modified()
                    && now
                        .duration_since(t)
                        .is_ok_and(|age| age > Duration::from_secs(stale))
                    && fs::remove_dir(&path).is_ok()
                {
                    continue;
                }
                pause(deadline).await?;
            }
            _ => return Err(Error::Lock),
        }
    }
    let handle = directory(&path).map_err(|_| Error::Lock)?;
    let modified = handle
        .metadata()
        .and_then(|m| m.modified())
        .map_err(|_| Error::Lock)?;
    let lease = Arc::new(std::sync::Mutex::new(Lease {
        handle: Some(handle),
        modified,
        stale: Duration::from_secs(stale),
        clock,
    }));
    let worker = lease.clone();
    let name = path.clone();
    let heartbeat = tokio::spawn(async move {
        loop {
            sleep(Duration::from_secs(2)).await;
            let Ok(mut state) = worker.lock() else { return };
            if state.touch(&name).is_err() {
                state.handle.take();
                return;
            }
        }
    });
    let guard = Guard {
        path,
        heartbeat,
        lease,
    };
    guard.check()?;
    Ok(guard)
}

pub(super) struct Locks {
    // Fields drop in declaration order, the reverse of acquisition.
    _profile: Guard,
    _legacy: Guard,
    _refresh: Guard,
}

impl Locks {
    pub(super) fn check(&self) -> Result<(), Error> {
        self._refresh.check()?;
        self._legacy.check()?;
        self._profile.check()
    }
    pub(super) async fn acquire(
        dir: &Path,
        profile: &Path,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, Error> {
        let refresh = take(dir.join(".oauth_refresh.lock"), 60, clock.clone()).await?;
        let real = dir.canonicalize().map_err(|_| Error::Lock)?;
        let legacy = take(suffix(&real, ".lock"), 60, clock.clone()).await?;
        let resolved = match profile.canonicalize() {
            Ok(p) => p,
            Err(e) if e.kind() == io::ErrorKind::NotFound => profile.to_owned(),
            _ => return Err(Error::Lock),
        };
        let profile = take(suffix(&resolved, ".lock"), 10, clock).await?;
        Ok(Self {
            _profile: profile,
            _legacy: legacy,
            _refresh: refresh,
        })
    }
}

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/claude_locks.rs"]
mod tests;
