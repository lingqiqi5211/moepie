//! Private, content-addressed Gemini call signatures next to the CLI config.
//! Keys come from untrusted call IDs. Never interpret them as paths.
use super::{Access, write_atomic};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const HOUR: u64 = 3600;
const MAX_BYTES: u64 = 16 * 1024 * 1024;

pub struct Signatures {
    dir: PathBuf,
    pruned: AtomicU64,
}

fn valid(key: &str) -> bool {
    key.len() == 16
        && key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

impl Signatures {
    pub fn new(parent: &Path) -> Self {
        Self {
            dir: parent.join("gemini-signatures"),
            pruned: AtomicU64::new(0),
        }
    }

    /// The protocol checks the content hash before using these bytes.
    pub fn load(&self, key: &str) -> Option<String> {
        if !valid(key) || !self.dir.symlink_metadata().ok()?.is_dir() {
            return None;
        }
        let path = self.dir.join(key);
        if !path.symlink_metadata().ok()?.is_file() {
            return None;
        }
        let file = File::open(path).ok()?;
        let mut value = String::new();
        (&file)
            .take(MAX_BYTES + 1)
            .read_to_string(&mut value)
            .ok()?;
        if value.len() as u64 > MAX_BYTES {
            return None;
        }
        #[cfg(windows)]
        let file = File::options().write(true).open(self.dir.join(key)).ok();
        #[cfg(windows)]
        if let Some(file) = file {
            let _ = file.set_modified(SystemTime::now());
        }
        #[cfg(not(windows))]
        let _ = file.set_modified(SystemTime::now());
        Some(value)
    }

    /// A failed write is a cache miss. The wire ID can carry the entire value.
    pub fn keep(&self, key: &str, value: &str) -> bool {
        if !valid(key) || value.is_empty() || value.len() as u64 > MAX_BYTES {
            return false;
        }
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let mut builder = builder;
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        if !self.dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            && builder.create(&self.dir).is_err()
            && !self.dir.symlink_metadata().is_ok_and(|m| m.is_dir())
        {
            return false;
        }
        let path = self.dir.join(key);
        if path
            .symlink_metadata()
            .is_ok_and(|m| !m.is_file() || m.len() > MAX_BYTES)
        {
            return false;
        }
        if self.load(key).as_deref() == Some(value) {
            return true;
        }
        if write_atomic(&path, value.as_bytes(), Access::Private).is_err() {
            return false;
        }
        self.prune();
        true
    }

    fn prune(&self) {
        let now = SystemTime::now();
        let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let prev = self.pruned.load(Ordering::Relaxed);
        if seconds.saturating_sub(prev) < HOUR
            || self
                .pruned
                .compare_exchange(prev, seconds, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            return;
        }
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for e in entries.take(4096).flatten() {
            let name = e.file_name();
            let Some(name) = name.to_str() else { continue };
            let ttl = if valid(name) {
                90 * 24 * HOUR
            } else if name.starts_with(".tmp-") || (name.starts_with('.') && name.ends_with(".tmp"))
            {
                HOUR
            } else {
                continue;
            };
            if let Ok(m) = e.metadata()
                && m.is_file()
                && let Ok(modified) = m.modified()
                && now
                    .duration_since(modified)
                    .is_ok_and(|d| d.as_secs() > ttl)
            {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}
