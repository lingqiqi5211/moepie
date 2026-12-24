//! A clean close allows the next opener to skip the two linear checks. The
//! hint is consumed under the initialization lock. Missing metadata, a WAL,
//! an unsuccessful close or a changed database all require full validation.
use std::{fs, path::Path};

use super::database::{FILE, WAIT};
use crate::fs_store::{self, Access, FileLock};

const HINT: &str = "usage.clean";

fn identity(dir: &Path) -> Option<Vec<u8>> {
    if dir.join("usage.sqlite3-wal").try_exists().ok()? {
        return None;
    }
    let meta = fs::metadata(dir.join(FILE)).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    // A filesystem with only whole-second timestamps cannot reliably
    // distinguish two successive writes. Fall back to checking every time.
    if modified.subsec_nanos() == 0 {
        return None;
    }
    Some(format!("{} {}", meta.len(), modified.as_nanos()).into_bytes())
}

pub(super) fn consume(dir: &Path) -> bool {
    let Some(expected) = identity(dir) else {
        return false;
    };
    let path = dir.join(HINT);
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() == expected.len() as u64) {
        return false;
    }
    matches!(fs_store::read(&path),Ok(Some(found)) if found==expected)
        && fs_store::write_atomic(&path, b"", Access::Private).is_ok()
}

pub(super) fn finish(dir: &Path, db: rusqlite::Connection) {
    let Ok(lock) = FileLock::take(&dir.join("usage.init.lock"), WAIT) else {
        return;
    };
    if !lock.cross_process() || db.close().is_err() {
        return;
    }
    // Only the last process to finish can observe a closed WAL database.
    if let Some(bytes) = identity(dir) {
        let path = dir.join(HINT);
        // Atomic setting writes normally follow symlinks. A private hint
        // may never redirect a write to an unrelated file.
        match fs::symlink_metadata(&path) {
            Ok(m) if !m.is_file() || m.len() > 64 => return,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return,
            _ => (),
        }
        let _ = fs_store::write_atomic(&path, &bytes, Access::Private);
    }
}
