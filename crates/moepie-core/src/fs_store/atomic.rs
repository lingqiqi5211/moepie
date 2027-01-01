use std::{
    ffi::OsString,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, SystemTime},
};

/// Who may read a file written here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Owner-only on Unix. On Windows, remove general grants on local ACL
    /// volumes while preserving access granted to specific accounts.
    Private,
    /// As the file allows now; a new one as the system makes them.
    Shared,
}

/// The file's bytes, or `None` when there is no such file. Any other failure is
/// an error: a file that can't be read is not an empty one.
pub fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match patiently(|| fs::read(path)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Read a regular file and its metadata from one handle. The protected store
/// uses literal paths so a symlink cannot bypass the directory's writer lock.
pub(crate) fn read_regular(path: &Path) -> io::Result<Option<(Vec<u8>, Metadata)>> {
    patiently(|| {
        let Some(named) = regular_metadata_once(path)? else {
            return Ok(None);
        };
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut options,
            libc::O_NOFOLLOW | libc::O_NONBLOCK,
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options
                .share_mode(7) // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
                .custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
        }
        let mut file = options.open(path)?;
        let before = file.metadata()?;
        check_regular(&before)?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let after = file.metadata()?;
        if after.len() != bytes.len() as u64
            || after.modified()? != before.modified()?
            || before.modified()? != named.modified()?
        {
            return Err(io::Error::other("file changed during read"));
        }
        Ok(Some((bytes, after)))
    })
}

pub(crate) fn regular_metadata(path: &Path) -> io::Result<Option<Metadata>> {
    patiently(|| regular_metadata_once(path))
}

fn regular_metadata_once(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            check_regular(&meta)?;
            Ok(Some(meta))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn check_regular(meta: &Metadata) -> io::Result<()> {
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(meta) & 0x0400 != 0 {
        return Err(ErrorKind::InvalidData.into());
    }
    if !meta.is_file() {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(())
}

/// The full path of an existing file, with its links followed.
///
/// `canonicalize` opens the file and asks Windows for its name. A file replaced
/// in between has none, or one in the deleted files of the volume, without any
/// error. So this looks up only the folder.
pub(crate) fn resolve(path: &Path) -> io::Result<PathBuf> {
    patiently(|| fs::metadata(path))?;
    let file = link_target(path)?;
    let Some(name) = file.file_name() else {
        return file.canonicalize();
    };
    let dir = match file.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    Ok(dir.canonicalize()?.join(name))
}

/// Replaces the file at `path` with `data`, whole or not at all, also when the
/// machine goes down meanwhile. A symlink stays and the file it names is
/// replaced. A file that already holds `data` is left alone, so nothing that
/// watches it wakes up.
pub fn write_atomic(path: &Path, data: &[u8], access: Access) -> io::Result<()> {
    let path = link_target(path)?;
    if read(&path)?.is_some_and(|now| now == data) && !open_to_others(&path, access) {
        return Ok(());
    }
    replace(&path, data, access, None, File::sync_all)
}

/// Replace the literal destination even when its bytes already match. When
/// supplied, the old timestamp is a strict lower bound on the new version.
pub(crate) fn replace_private(
    path: &Path,
    data: &[u8],
    modified_after: Option<SystemTime>,
) -> io::Result<()> {
    regular_metadata(path)?;
    replace(path, data, Access::Private, modified_after, File::sync_all)
}

fn replace(
    path: &Path,
    data: &[u8],
    access: Access,
    modified_after: Option<SystemTime>,
    sync: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<()> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    fs::create_dir_all(dir)?;

    let temp = write_temp(Temp::beside(path, Some(access))?, data, sync, |file| {
        #[cfg(unix)]
        set_mode(file, path, access)?;
        if let Some(previous) = modified_after {
            advance_modified(file, previous)?;
        }
        Ok(())
    })?;
    patiently(|| fs::rename(&temp.0, path))?;
    // The rename itself reaches the disk with the folder. The new file is in
    // place either way, so failing here fails nothing.
    #[cfg(unix)]
    let _ = File::open(dir).and_then(|dir| dir.sync_all());

    remove_stale_temps(path, dir);
    Ok(())
}

// Keep the tuple intact on every failure. Its first field must close before
// Temp::drop can remove an exclusively opened Windows file.
fn write_temp(
    mut pair: (File, Temp),
    data: &[u8],
    sync: impl FnOnce(&File) -> io::Result<()>,
    prepare: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<Temp> {
    pair.0.write_all(data)?;
    prepare(&pair.0)?;
    // A rename before sync can leave a full length file of zeroes after power loss.
    sync(&pair.0)?;
    drop(pair.0);
    Ok(pair.1)
}

/// Publish a complete private file only while the destination is absent.
/// A hard link fails atomically if another writer created it first.
pub(crate) fn create_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let temp = write_temp(Temp::create(path)?, data, File::sync_all, |_| Ok(()))?;
    patiently(|| fs::hard_link(&temp.0, path))?;
    #[cfg(unix)]
    let _ = File::open(dir).and_then(|dir| dir.sync_all());
    Ok(())
}

fn advance_modified(file: &File, previous: SystemTime) -> io::Result<()> {
    if file.metadata()?.modified()? > previous {
        return Ok(());
    }
    // Start close to the old timestamp, with room for coarser filesystems.
    for step in [Duration::from_millis(2), Duration::from_secs(2)] {
        let next = previous.checked_add(step).ok_or(ErrorKind::InvalidData)?;
        file.set_modified(next)?;
        if file.metadata()?.modified()? > previous {
            return Ok(());
        }
    }
    Err(io::Error::other("replacement timestamp did not advance"))
}

/// Check the prerequisites for an atomic replacement without touching the
/// target or following a backup link. Only a later rename can prove success.
pub(crate) fn probe_replace(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err(io::Error::other("not a regular file")),
        #[cfg(windows)]
        Ok(meta) if meta.permissions().readonly() => return Err(ErrorKind::PermissionDenied.into()),
        Ok(_) => {
            let mut options = File::options();
            options.read(true);
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                // Request DELETE as well as GENERIC_READ to detect an open
                // handle that denies FILE_SHARE_DELETE, without deleting.
                options.access_mode(0x0001_0000 | 0x8000_0000);
            }
            options.open(path)?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    with_probe(Temp::create(path)?, |file| {
        file.write_all(&[0])?;
        file.sync_all()
    })
}

// Tuple fields drop in declaration order, including on a failed write or sync.
// Keep the pair intact so the file closes before Temp tries to unlink it.
fn with_probe<F, Cleanup>(
    mut pair: (F, Cleanup),
    check: impl FnOnce(&mut F) -> io::Result<()>,
) -> io::Result<()> {
    check(&mut pair.0)
}

/// Windows refuses to open a file that is being replaced, and to replace one
/// that is open, for the few milliseconds either takes.
pub(super) fn patiently<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const TRIES: u32 = 50;
    let mut result = attempt();
    if cfg!(windows) {
        for _ in 0..TRIES {
            match &result {
                Err(e) if e.kind() == ErrorKind::PermissionDenied || is_sharing_violation(e) => {
                    thread::sleep(Duration::from_millis(10));
                    result = attempt();
                }
                _ => break,
            }
        }
    }
    result
}

pub(super) fn is_sharing_violation(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(32 | 33)) // SHARING_VIOLATION or LOCK_VIOLATION
}

/// The file at the end of the symlinks at `path`, there or not.
pub(super) fn link_target(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..40 {
        let Ok(next) = fs::read_link(&path) else {
            return Ok(path);
        };
        #[cfg(windows)]
        if from_folder(&next)
            && next
                .components()
                .any(|c| c == std::path::Component::ParentDir)
        {
            path = relative_target(&path, &next)?;
            continue;
        }
        // On Unix the filesystem must see every directory before `..`.
        path = path.parent().unwrap_or(Path::new("")).join(next);
    }
    Err(io::Error::other("too many symbolic links"))
}

/// Whether a link's target starts at the link's own folder. `is_relative` also
/// says so for `\dir`, which starts at the root of the volume.
#[cfg(windows)]
fn from_folder(target: &Path) -> bool {
    use std::path::Component;
    !matches!(
        target.components().next(),
        Some(Component::Prefix(_) | Component::RootDir)
    )
}

// Keep `..` out of Win32 normalization until Windows expands the link.
#[cfg(windows)]
fn verbatim(path: &Path) -> io::Result<PathBuf> {
    use std::path::{Component, Prefix};
    let path = std::path::absolute(path)?;
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return Err(ErrorKind::InvalidInput.into());
    };
    Ok(match prefix.kind() {
        Prefix::Disk(_) => {
            let mut raw = OsString::from(r"\\?\");
            raw.push(path);
            raw.into()
        }
        Prefix::UNC(server, share) => {
            let mut raw = PathBuf::from(r"\\?\UNC");
            raw.push(server);
            raw.push(share);
            raw.extend(path.components().skip(2));
            raw
        }
        _ => path,
    })
}

// Through a junction Windows interprets `..` from the alias. Through a
// directory symlink it uses the destination. Ask for the directory in the
// same reparse operation, without opening the replaceable file for its name.
#[cfg(windows)]
fn relative_target(link: &Path, next: &Path) -> io::Result<PathBuf> {
    use std::path::Component;
    let path = verbatim(link)?;
    // An earlier relative directory link consumes trailing dots first.
    // Expand one such link per iteration of the bounded link walk.
    let mut current = PathBuf::new();
    let mut parts = path.components();
    while let Some(part) = parts.next() {
        current.push(part);
        if !parts.as_path().as_os_str().is_empty()
            && matches!(part, Component::Normal(_))
            && let Ok(target) = fs::read_link(&current)
            && target.is_relative()
        {
            let dir = if from_folder(&target) {
                expanded(&current, &target)?
            } else {
                current.join(target)
            };
            return Ok(dir.join(parts.as_path()));
        }
    }
    expanded(&path, next)
}

#[cfg(windows)]
fn expanded(link: &Path, next: &Path) -> io::Result<PathBuf> {
    use std::path::Component;
    let mut probe = link.as_os_str().to_owned();
    // Remove the target's remaining names in the same expansion. They may
    // include a dangling leaf or a directory that write_atomic must create.
    let mut suffix = PathBuf::new();
    for component in next.components() {
        match component {
            Component::Normal(name) => suffix.push(name),
            Component::ParentDir => {
                suffix.pop();
            }
            Component::CurDir => {}
            _ => return Err(ErrorKind::InvalidInput.into()),
        }
    }
    for _ in suffix.components() {
        probe.push(r"\..");
    }
    Ok(fs::canonicalize(probe)?.join(suffix))
}

#[cfg(unix)]
fn open_to_others(path: &Path, access: Access) -> bool {
    use std::os::unix::fs::PermissionsExt;
    access == Access::Private
        && fs::metadata(path).is_ok_and(|now| now.permissions().mode() & 0o077 != 0)
}

#[cfg(windows)]
fn open_to_others(path: &Path, access: Access) -> bool {
    access == Access::Private && super::windows::exposed(path)
}

#[cfg(not(any(unix, windows)))]
fn open_to_others(_: &Path, _: Access) -> bool {
    false
}

#[cfg(unix)]
fn set_mode(file: &File, replaces: &Path, access: Access) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = match access {
        Access::Private => 0o600,
        Access::Shared => fs::metadata(replaces)
            .map(|now| now.permissions().mode() & 0o777)
            .unwrap_or(0o644),
    };
    file.set_permissions(fs::Permissions::from_mode(mode))
}

/// A new file beside the one it will replace, removed unless it was renamed.
struct Temp(PathBuf);

impl Temp {
    fn create(path: &Path) -> io::Result<(File, Temp)> {
        Self::beside(path, None)
    }

    fn beside(path: &Path, replace: Option<Access>) -> io::Result<(File, Temp)> {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        #[cfg(windows)]
        let create = |temp: &Path| {
            super::windows::create(
                temp,
                replace.map(|_| path),
                replace.unwrap_or(Access::Private),
            )
        };
        #[cfg(not(windows))]
        let create = |temp: &Path| {
            let _ = replace;
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            options.open(temp)
        };
        loop {
            let mut name = temp_prefix(path)?;
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            name.push(format!("{}-{count}.tmp", std::process::id()));
            let temp = path.with_file_name(name);
            match create(&temp) {
                Ok(file) => return Ok((file, Temp(temp))),
                // left by a crashed process that had this id
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn temp_prefix(path: &Path) -> io::Result<OsString> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "not a file name"))?;
    let mut prefix = OsString::from(".");
    prefix.push(name);
    prefix.push(".");
    Ok(prefix)
}

/// Removes what crashed writes of `path` left beside it. A write takes
/// milliseconds, so a file this old belongs to none still going on.
fn remove_stale_temps(path: &Path, dir: &Path) {
    const STALE: Duration = Duration::from_secs(10 * 60);
    let (Ok(prefix), Ok(entries)) = (temp_prefix(path), fs::read_dir(dir)) else {
        return;
    };
    let Some(prefix) = prefix.to_str() else {
        return;
    };
    // Cleanup is best effort. A large directory must not stall a write.
    for entry in entries.take(4096).flatten() {
        let name = entry.file_name();
        let ours = name
            .to_str()
            .and_then(|name| name.strip_prefix(prefix))
            .and_then(|rest| rest.strip_suffix(".tmp"))
            .and_then(|id| id.split_once('-'))
            .is_some_and(|(pid, count)| {
                pid.parse::<u32>()
                    .is_ok_and(|n| n != 0 && n.to_string() == pid)
                    && count.parse::<u64>().is_ok_and(|n| n.to_string() == count)
            });
        let age = || {
            let written = entry.metadata().and_then(|m| m.modified()).ok()?;
            SystemTime::now().duration_since(written).ok()
        };
        if ours
            && entry.file_type().is_ok_and(|ty| ty.is_file())
            && age().is_some_and(|age| age > STALE)
        {
            let _ = fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/atomic.rs"]
mod tests;
