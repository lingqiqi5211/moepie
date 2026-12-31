//! An old host can outlive more than one update. Hold a shared lock for
//! each cached launch through process retirement. Cleanup never waits.
use super::{EXE, VERSION, version};
use crate::fs_store;
use std::{
    fs::{self, File},
    io,
    path::Path,
};

pub(in crate::plugins) fn directory(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Junctions, mount points and other Windows reparse points.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    meta.is_dir()
}

fn lock_file(dir: &Path) -> io::Result<File> {
    let path = dir.join(".host.lock");
    fs_store::open_private(&path, File::options().read(true))
}

pub(in crate::plugins) fn pin(cache: &Path, exe: &Path) -> io::Result<Option<File>> {
    let Some(dir) = exe.parent() else {
        return Ok(None);
    };
    let root = cache.join("bun");
    if exe.file_name().is_none_or(|n| n != EXE)
        || !dir
            .parent()
            .is_some_and(|p| p == root || p == root.join("musl"))
        || !directory(&root)
        || !dir.parent().is_some_and(directory)
        || !directory(dir)
        || dir
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(version)
            .is_none()
    {
        return Ok(None);
    }
    let file = lock_file(dir)?;
    file.try_lock_shared()?;
    Ok(Some(file))
}

pub(super) fn prune(root: &Path, state: &serde_json::Value) {
    if !directory(root) || (root.ends_with("musl") && !root.parent().is_some_and(directory)) {
        return;
    }
    let keep = |field: &str| {
        state[field]
            .as_str()
            .filter(|v| !v.is_empty())
            .unwrap_or(VERSION)
    };
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.take(4096).flatten() {
        let name = entry.file_name();
        let Some(v) = name.to_str() else { continue };
        if version(v).is_none() || v == keep("current") || v == keep("previous") {
            continue;
        }
        let dir = entry.path();
        if directory(&dir)
            && let Ok(lock) = lock_file(&dir)
            && lock.try_lock().is_ok()
        {
            let _ = fs::remove_dir_all(&dir);
        }
    }
}
