//! Gate and run marks coordinate Moepie processes in the same Claude
//! directory. Claude Code's three mkdir locks protect its own writes.

use super::super::Error;
use crate::{
    clock::Clock,
    fs_store::{Access, FileLock, write_atomic},
    logins::nonce,
    proc::wsl_wire as wsl,
};
use std::{
    fs,
    io::{self, Read},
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

struct LockDir {
    config: PathBuf,
    handle: fs::File,
}

impl LockDir {
    fn path(&self) -> PathBuf {
        self.config.join(wsl::LOCK_DIR)
    }

    fn check(&self) -> Result<(), Error> {
        let held = self.handle.metadata().map_err(|_| Error::Lock)?;
        let named = fs::metadata(&self.config).map_err(|_| Error::Lock)?;
        let private = fs::symlink_metadata(self.path()).map_err(|_| Error::Lock)?;
        if !named.is_dir() || !private.is_dir() {
            return Err(Error::Lock);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if (held.dev(), held.ino()) != (named.dev(), named.ino()) {
                return Err(Error::Lock);
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if private.file_attributes() & 0x400 != 0
                || held.created().map_err(|_| Error::Lock)?
                    != named.created().map_err(|_| Error::Lock)?
            {
                return Err(Error::Lock);
            }
        }
        Ok(())
    }

    fn check_lock(&self, path: &Path, lock: &FileLock) -> Result<(), Error> {
        self.check()?;
        if !lock.names_file(path).unwrap_or(false) {
            return Err(Error::Lock);
        }
        Ok(())
    }

    async fn exclusive(
        &self,
        path: &Path,
        until: Instant,
        create: bool,
    ) -> Result<Option<FileLock>, Error> {
        loop {
            self.check()?;
            match FileLock::take_protected(path, Duration::ZERO, create) {
                Ok(lock) => {
                    self.check_lock(path, &lock)?;
                    return Ok(Some(lock));
                }
                Err(e) if !create && e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::TimedOut => pause(until).await?,
                _ => return Err(Error::Lock),
            }
        }
    }
}

pub(super) struct Gate {
    dir: Arc<LockDir>,
    path: PathBuf,
    lock: FileLock,
}

pub(super) async fn gate(config: &Path) -> Result<Gate, Error> {
    super::location::create(config)?;
    let real = config.canonicalize().map_err(|_| Error::Lock)?;
    let dir = Arc::new(LockDir {
        config: config.to_owned(),
        handle: directory(&real).map_err(|_| Error::Lock)?,
    });
    let private = dir.path();
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        let mut builder = builder;
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    match builder.create(&private) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(Error::Lock),
    }
    let path = private.join("admit.lock");
    let lock = dir
        .exclusive(&path, Instant::now() + Duration::from_secs(90), true)
        .await?
        .ok_or(Error::Lock)?;
    Ok(Gate { dir, path, lock })
}

impl Gate {
    pub(super) fn check(&self) -> Result<(), Error> {
        self.dir.check_lock(&self.path, &self.lock)
    }

    pub(super) async fn mark(&self) -> Result<Mark, Error> {
        self.check()?;
        let path = self.dir.path().join(format!(
            "run-{}-{}.lock",
            std::process::id(),
            nonce().map_err(|_| Error::Lock)?
        ));
        let lock = self.dir.exclusive(&path, Instant::now(), true).await?;
        self.check()?;
        Ok(Mark {
            dir: self.dir.clone(),
            path,
            lock,
        })
    }

    pub(super) async fn drain(&self) -> Result<(), Error> {
        self.reap_marks(Instant::now() + Duration::from_secs(90))
            .await?;
        self.clear_retired_guest()
    }

    pub(super) async fn admit_guest_state(&self) -> Result<(), Error> {
        if guest_fence(&self.dir.path())?.is_some() {
            self.reap_marks(Instant::now()).await?;
            self.clear_retired_guest()?;
        }
        Ok(())
    }

    pub(super) fn reserve_guest(&self, nonce: &str) -> Result<(), Error> {
        self.check()?;
        if !wsl::valid_nonce(nonce) || guest_fence(&self.dir.path())?.is_some() {
            return Err(Error::Lock);
        }
        write_guest(&self.dir.path(), nonce, false)
    }

    fn clear_retired_guest(&self) -> Result<(), Error> {
        self.check()?;
        let dir = self.dir.path();
        if let Some(fence) = guest_fence(&dir)? {
            let proof = dir.join(wsl::stopped_file(&fence.nonce));
            if fence.armed && !guest_stopped(&proof, &fence.nonce) {
                return Err(Error::Lock);
            }
            fs::remove_file(dir.join(wsl::FENCE_FILE)).map_err(|_| Error::Write)?;
            let _ = fs::remove_file(proof);
        }
        Ok(())
    }

    async fn reap_marks(&self, until: Instant) -> Result<(), Error> {
        self.check()?;
        for entry in fs::read_dir(self.dir.path()).map_err(|_| Error::Read)? {
            let entry = entry.map_err(|_| Error::Read)?;
            if !entry.file_type().map_err(|_| Error::Read)?.is_file()
                || !entry.file_name().to_str().is_some_and(run_name)
            {
                continue;
            }
            let path = entry.path();
            let lock = self.dir.exclusive(&path, until, false).await?;
            self.check()?;
            drop(Mark {
                dir: self.dir.clone(),
                path,
                lock,
            });
        }
        self.check()
    }
}

fn write_guest(dir: &Path, nonce: &str, armed: bool) -> Result<(), Error> {
    let fence = wsl::Fence {
        nonce: nonce.to_owned(),
        armed,
    };
    let bytes = serde_json::to_vec(&fence).map_err(|_| Error::Write)?;
    write_atomic(&dir.join(wsl::FENCE_FILE), &bytes, Access::Private).map_err(|_| Error::Write)
}

fn guest_fence(dir: &Path) -> Result<Option<wsl::Fence>, Error> {
    let bytes = read_small(&dir.join(wsl::FENCE_FILE));
    match bytes {
        Ok(bytes) => {
            let fence = serde_json::from_slice::<wsl::Fence>(&bytes).map_err(|_| Error::Lock)?;
            wsl::valid_nonce(&fence.nonce)
                .then_some(Some(fence))
                .ok_or(Error::Lock)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Error::Lock),
    }
}

fn read_small(path: &Path) -> io::Result<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() > 256 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(257).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn guest_stopped(path: &Path, nonce: &str) -> bool {
    read_small(path).is_ok_and(|bytes| bytes == nonce.as_bytes())
}

fn run_name(name: &str) -> bool {
    name.strip_prefix("run-")
        .and_then(|s| s.strip_suffix(".lock"))
        .and_then(|s| s.split_once('-'))
        .is_some_and(|(pid, token)| {
            pid.parse::<u32>().is_ok_and(|pid| pid != 0)
                && token.len() == 43
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
}

pub(super) struct Mark {
    dir: Arc<LockDir>,
    path: PathBuf,
    lock: Option<FileLock>,
}

impl Mark {
    pub(super) fn arm_guest(&self, nonce: &str) -> Result<(), Error> {
        // Reservation was created under the gate. Reclaimers must now take
        // this run's file lock before changing it, even during a handover.
        self.check()?;
        let dir = self.dir.path();
        let state = guest_fence(&dir)?.ok_or(Error::Lock)?;
        if state.nonce != nonce
            || state.armed
            || !fs::symlink_metadata(dir.join(wsl::stopped_file(nonce)))
                .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            return Err(Error::Lock);
        }
        write_guest(&dir, nonce, true)
    }

    pub(super) fn guest_can_finish(&self, nonce: &str) -> Result<(), Error> {
        self.check()?;
        let dir = self.dir.path();
        let fence = guest_fence(&dir)?
            .filter(|fence| fence.nonce == nonce)
            .ok_or(Error::Lock)?;
        if fence.armed && !guest_stopped(&dir.join(wsl::stopped_file(nonce)), nonce) {
            return Err(Error::Lock);
        }
        Ok(())
    }

    pub(super) fn check(&self) -> Result<(), Error> {
        self.dir
            .check_lock(&self.path, self.lock.as_ref().ok_or(Error::Lock)?)
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        if self.check().is_ok() {
            #[cfg(windows)]
            drop(self.lock.take());
            let _ = fs::remove_file(&self.path);
        }
    }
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
