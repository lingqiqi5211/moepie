//! Manifests are compared with fresh walks. Never interpret a stored path as
//! permission to copy or remove anything outside a transaction-owned tree.
use super::{
    Error, Progress, Result,
    locate::{exists, regular, validate},
};
use crate::fs_store::{self, Access, AppendFile};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Entry {
    size: u64,
    mode: u32,
    hash: Option<String>,
}
pub(super) type Manifest = BTreeMap<PathBuf, Entry>;

pub(super) fn size(files: &Manifest) -> u64 {
    files.values().fold(0u64, |n, f| n.saturating_add(f.size))
}

pub(super) fn hash(path: &Path) -> Result<String> {
    let mut digest = Sha256::new();
    // Windows rejects even an EOF read through a second handle on the
    // locked, zero-length 0.1.x gate and lease files.
    let mut input = File::open(path)?;
    if input.metadata()?.len() != 0 {
        std::io::copy(&mut input, &mut digest)?;
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn rebuildable(rel: &Path) -> bool {
    rel.starts_with("cache")
        || rel.starts_with("system-cache")
        || (rel.starts_with("webview2")
            && rel.file_name().is_some_and(|n| {
                matches!(
                    n.to_str(),
                    Some(
                        "Cache"
                            | "Code Cache"
                            | "GPUCache"
                            | "ShaderCache"
                            | "GrShaderCache"
                            | "DawnCache"
                    )
                )
            }))
}

pub(super) fn walk(root: &Path) -> Result<Manifest> {
    validate(root)?;
    let mut files = Manifest::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        let path = root.join(&rel);
        let meta = fs::symlink_metadata(&path)?;
        regular(&meta)?;
        if meta.is_dir() {
            if !rel.as_os_str().is_empty() && rebuildable(&rel) {
                continue;
            }
            for entry in fs::read_dir(&path)? {
                let next = rel.join(entry?.file_name());
                if next.to_str().is_none()
                    || next.components().count() > 256
                    || files.len() + todo.len() > 1_000_000
                {
                    return Err(Error::Conflict);
                }
                todo.push(next);
            }
        }
        #[cfg(unix)]
        let mode = std::os::unix::fs::PermissionsExt::mode(&meta.permissions());
        #[cfg(not(unix))]
        let mode = u32::from(meta.permissions().readonly());
        let hash = if meta.is_dir() {
            None
        } else {
            Some(hash(&path)?)
        };
        files.insert(
            rel,
            Entry {
                mode,
                size: if meta.is_file() { meta.len() } else { 0 },
                hash,
            },
        );
    }
    Ok(files)
}

pub(super) fn directory(path: &Path, p: &dyn Progress) -> Result<()> {
    p.checkpoint("directory.create")?;
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.recursive(false).create(path)?;
    sync_parent(path)?;
    p.checkpoint("directory.created")
}

pub(super) fn sync_parent(path: &Path) -> Result<()> {
    let parent = path.parent().ok_or(Error::Environment)?;
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = parent;
    Ok(())
}

pub(super) fn rename(from: &Path, to: &Path, p: &dyn Progress) -> Result<()> {
    if exists(to)? {
        return Err(Error::Conflict);
    }
    p.checkpoint("rename.before")?;
    fs::rename(from, to)?;
    sync_parent(to)?;
    sync_parent(from)?;
    p.checkpoint("rename.after")
}

pub(super) fn put(path: &Path, bytes: &[u8], p: &dyn Progress) -> Result<()> {
    // Split writes only in private staging. The public path becomes visible in one rename.
    if exists(path)? {
        return Err(Error::Conflict);
    }
    p.checkpoint("file.create")?;
    let mut f = AppendFile::open(path)?;
    let (a, b) = bytes.split_at(bytes.len().div_ceil(2));
    f.append(a)?;
    p.checkpoint("file.partial")?;
    f.append(b)?;
    f.sync()?;
    sync_parent(path)?;
    p.checkpoint("file.synced")
}

pub(super) fn atomic(path: &Path, bytes: &[u8], p: &dyn Progress) -> Result<()> {
    p.checkpoint("atomic.before")?;
    fs_store::write_atomic(path, bytes, Access::Private)?;
    sync_parent(path)?;
    p.checkpoint("atomic.after")
}

pub(super) fn stream(source: &Path, dest: &Path, p: &dyn Progress) -> Result<()> {
    let input = File::open(source)?;
    let mut reader = (&input).take(input.metadata()?.len());
    if exists(dest)? {
        return Err(Error::Conflict);
    }
    p.checkpoint("copy.begin")?;
    let mut out = AppendFile::open(dest)?;
    let mut buf = vec![0; 128 * 1024];
    let mut first = true;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if first {
            let (a, b) = buf[..n].split_at(n.div_ceil(2));
            out.append(a)?;
            p.checkpoint("copy.partial")?;
            out.append(b)?;
            first = false;
        } else {
            out.append(&buf[..n])?;
        }
    }
    out.sync()?;
    sync_parent(dest)?;
    p.checkpoint("copy.synced")
}

pub(super) fn copy_tree(src: &Path, dst: &Path, files: &Manifest, p: &dyn Progress) -> Result<()> {
    if walk(src)? != *files {
        return Err(Error::Verify);
    }
    copy_verified(src, dst, files, p)?;
    if walk(src)? != *files {
        return Err(Error::Verify);
    }
    Ok(())
}

pub(super) fn snapshot(src: &Path, dst: &Path, files: &Manifest, p: &dyn Progress) -> Result<()> {
    copy_verified(src, dst, files, p)?;
    let mut current = walk(src)?;
    for gate in [".moepie-runtime/gate", ".moepie-runtime"] {
        if !files.contains_key(Path::new(gate)) {
            current.remove(Path::new(gate));
        }
    }
    if current != *files {
        return Err(Error::Verify);
    }
    Ok(())
}

fn copy_verified(src: &Path, dst: &Path, files: &Manifest, p: &dyn Progress) -> Result<()> {
    for (rel, info) in files {
        let from = src.join(rel);
        let to = dst.join(rel);
        if info.hash.is_none() {
            directory(&to, p)?;
        } else {
            stream(&from, &to, p)?;
        }
    }
    for rel in files.keys().rev() {
        p.checkpoint("copy.permissions")?;
        fs::set_permissions(dst.join(rel), fs::metadata(src.join(rel))?.permissions())?;
    }
    if walk(dst)? != *files {
        return Err(Error::Verify);
    }
    Ok(())
}
