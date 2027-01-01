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
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Entry {
    size: u64,
    mode: u32,
    hash: Option<String>,
    /// Where a link points. Never followed, copied into or changed. The Library
    /// keeps a skill that lives in the user's own folder as a link to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<PathBuf>,
}
pub(super) type Manifest = BTreeMap<PathBuf, Entry>;

pub(super) fn size(files: &Manifest) -> u64 {
    files.values().fold(0u64, |n, f| n.saturating_add(f.size))
}
pub(super) fn usage(files: &Manifest) -> u64 {
    files
        .iter()
        .filter(|(rel, _)| *rel == Path::new("usage.jsonl") || rel.starts_with("usage-others"))
        .fold(0u64, |n, (_, f)| n.saturating_add(f.size))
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
    list(root, Contents::Legacy)
}

/// Whether the 0.1.x files are still what was frozen, apart from what this
/// upgrade adds beside them. Catches a writer that holds no lease.
pub(super) fn untouched(root: &Path, files: &Manifest) -> Result<bool> {
    untouched_with(root, files, &BTreeMap::new())
}

pub(super) fn untouched_with(
    root: &Path,
    files: &Manifest,
    changes: &BTreeMap<&Path, &str>,
) -> Result<bool> {
    let mut now = list(root, Contents::Live)?;
    for (path, hash) in changes {
        if now.remove(*path).and_then(|entry| entry.hash).as_deref() != Some(*hash) {
            return Ok(false);
        }
        if let Some(original) = files.get(*path) {
            now.insert(path.to_path_buf(), original.clone());
        }
    }
    for added in [".moepie-runtime/gate", ".moepie-runtime", "usage.jsonl"] {
        let added = Path::new(added);
        // Ours are empty. Anything inside came from someone else.
        if !files.contains_key(added) && now.remove(added).is_some_and(|f| f.size != 0) {
            return Ok(false);
        }
    }
    Ok(now == *files)
}

/// Windows needs a privilege to make a link, so a copy there lacks them.
/// The manifest names each one, and `relink` moves the originals back.
fn compare(found: &Manifest, files: &Manifest) -> Result<()> {
    if found
        .iter()
        .eq(files.iter().filter(|(_, f)| cfg!(unix) || f.link.is_none()))
    {
        Ok(())
    } else {
        Err(Error::Verify)
    }
}

pub(super) fn verify(copy: &Path, files: &Manifest) -> Result<()> {
    compare(&walk(copy)?, files)
}

/// Links that neither the copy nor the tree moved aside can supply.
pub(super) fn lost_links(moved: &Path, files: &Manifest) -> usize {
    let lost = |rel: &Path, target: &Path| {
        fs::read_link(moved.join(rel)).map_or(true, |now| now != target)
    };
    files
        .iter()
        .filter(|(rel, f)| cfg!(windows) && f.link.as_ref().is_some_and(|t| lost(rel, t)))
        .count()
}

/// Safe to repeat. Anything already at the path is left alone.
pub(super) fn relink(moved: &Path, root: &Path, files: &Manifest, p: &dyn Progress) -> Result<()> {
    for (rel, target) in files
        .iter()
        .filter_map(|(rel, f)| Some((rel, f.link.as_ref()?)))
    {
        if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            return Err(Error::Conflict);
        }
        let (from, to) = (moved.join(rel), root.join(rel));
        if fs::symlink_metadata(&to).is_err()
            && fs::read_link(&from).is_ok_and(|now| now == *target)
        {
            p.checkpoint("link.before")?;
            fs::rename(from, to)?;
            p.checkpoint("link.after")?;
        }
    }
    Ok(())
}

enum Contents {
    Legacy,
    Live,
    Snapshot,
}

/// Deletion must also account for files the importer would normally skip.
/// After a verified rename, a crash can leave a subset of the copied data.
pub(super) fn check_removal(root: &Path, files: &Manifest, partial: bool) -> Result<()> {
    let found = list(root, Contents::Snapshot)?;
    if !partial {
        return compare(&found, files);
    }
    for (rel, mut entry) in found {
        let expected = files.get(&rel).ok_or(Error::Verify)?;
        // make_removable may have granted the owner access to a directory.
        if cfg!(unix)
            && expected.hash.is_none()
            && expected.link.is_none()
            && entry.mode == expected.mode | 0o700
        {
            entry.mode = expected.mode;
        }
        if &entry != expected {
            return Err(Error::Verify);
        }
    }
    Ok(())
}

fn list(root: &Path, contents: Contents) -> Result<Manifest> {
    validate(root)?;
    let mut files = Manifest::new();
    let mut todo = vec![PathBuf::new()];
    while let Some(rel) = todo.pop() {
        let path = root.join(&rel);
        if matches!(contents, Contents::Live) && rel == Path::new("v2") {
            continue;
        }
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() && !rel.as_os_str().is_empty() {
            let target = fs::read_link(&path)?;
            if target.to_str().is_none() {
                return Err(Error::Conflict);
            }
            files.insert(
                rel,
                Entry {
                    size: 0,
                    mode: 0,
                    hash: None,
                    link: Some(target),
                },
            );
            continue;
        }
        regular(&meta)?;
        if meta.is_dir() {
            if !matches!(contents, Contents::Snapshot)
                && !rel.as_os_str().is_empty()
                && rebuildable(&rel)
            {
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
                link: None,
            },
        );
    }
    Ok(files)
}

// These directories either contain the transaction or will be renamed to
// the same level as the original root. Keep even non-propagating exceptions.
pub(super) fn work_directory(path: &Path, root: &Path, p: &dyn Progress) -> Result<()> {
    create_directory(path, p, |dir| fs_store::create_private_dir(dir, Some(root)))
}

// Children on Windows inherit from the work directory. Existing data roots
// keep their own inheritance policy for new runtime and policy directories.
#[cfg(windows)]
pub(super) fn directory(path: &Path, p: &dyn Progress) -> Result<()> {
    create_directory(path, p, |dir| fs::create_dir(dir))
}

#[cfg(not(windows))]
pub(super) fn directory(path: &Path, p: &dyn Progress) -> Result<()> {
    create_directory(path, p, |dir| fs_store::create_private_dir(dir, None))
}

fn create_directory(
    path: &Path,
    p: &dyn Progress,
    create: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<()> {
    p.checkpoint("directory.create")?;
    create(path)?;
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
    let meta = input.metadata()?;
    let mut reader = (&input).take(meta.len());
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
    // Synced computers compare these times to decide whose settings are newer.
    // A restored copy must not look like today's edit.
    out.set_modified(meta.modified()?)?;
    out.sync()?;
    sync_parent(dest)?;
    p.checkpoint("copy.synced")
}

pub(super) fn copy_tree(
    src: &Path,
    dst: &Path,
    files: &Manifest,
    template: &Path,
    p: &dyn Progress,
) -> Result<()> {
    verify(src, files)?;
    copy_verified(src, dst, files, Some(template), p)?;
    verify(src, files)
}

pub(super) fn snapshot(src: &Path, dst: &Path, files: &Manifest, p: &dyn Progress) -> Result<()> {
    copy_verified(src, dst, files, None, p)?;
    if untouched(src, files)? {
        Ok(())
    } else {
        Err(Error::Verify)
    }
}

fn copy_verified(
    src: &Path,
    dst: &Path,
    files: &Manifest,
    template: Option<&Path>,
    p: &dyn Progress,
) -> Result<()> {
    for (rel, info) in files {
        let from = src.join(rel);
        let to = dst.join(rel);
        if let Some(target) = &info.link {
            #[cfg(unix)]
            {
                p.checkpoint("copy.link")?;
                std::os::unix::fs::symlink(target, &to)?;
            }
            #[cfg(not(unix))]
            let _ = target;
        } else if info.hash.is_none() {
            if rel.as_os_str().is_empty()
                && let Some(root) = template
            {
                work_directory(dst, root, p)?;
            } else {
                directory(&to, p)?;
            }
        } else {
            stream(&from, &to, p)?;
        }
    }
    for (rel, _) in files.iter().rev().filter(|(_, f)| f.link.is_none()) {
        p.checkpoint("copy.permissions")?;
        let (meta, to) = (fs::metadata(src.join(rel))?, dst.join(rel));
        #[cfg(unix)]
        {
            // Only root may give files away. Without it they are already ours.
            use std::os::unix::fs::MetadataExt;
            let _ = std::os::unix::fs::chown(&to, Some(meta.uid()), Some(meta.gid()));
        }
        fs::set_permissions(to, meta.permissions())?;
    }
    verify(dst, files)
}
