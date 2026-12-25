use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, SystemTime},
};

/// Who may read a file written here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// Only this user, whatever the file allowed before. Unix only: on Windows
    /// the folder's permissions decide.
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
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    fs::create_dir_all(dir)?;

    let (mut file, temp) = Temp::create(&path)?;
    file.write_all(data)?;
    #[cfg(unix)]
    set_mode(&file, &path, access)?;
    // On the disk before it is renamed: a machine that went down between the two
    // left files at their full length with every byte zero.
    file.sync_all()?;
    drop(file);
    patiently(|| fs::rename(&temp.0, &path))?;
    // The rename itself reaches the disk with the folder. The new file is in
    // place either way, so failing here fails nothing.
    #[cfg(unix)]
    let _ = File::open(dir).and_then(|dir| dir.sync_all());

    remove_stale_temps(&path, dir);
    Ok(())
}

/// Windows refuses to open a file that is being replaced, and to replace one
/// that is open, for the few milliseconds either takes.
fn patiently<T>(mut attempt: impl FnMut() -> io::Result<T>) -> io::Result<T> {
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

fn is_sharing_violation(e: &io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    e.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
}

/// The file at the end of the symlinks at `path`, there or not.
pub(super) fn link_target(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..40 {
        match fs::read_link(&path) {
            // joined as it is: cleaning a ".." away would step out of the wrong
            // folder when the one before it is a link too
            Ok(next) => path = path.parent().unwrap_or(Path::new("")).join(next),
            Err(_) => return Ok(path),
        }
    }
    Err(io::Error::other("too many symbolic links"))
}

#[cfg(unix)]
fn open_to_others(path: &Path, access: Access) -> bool {
    use std::os::unix::fs::PermissionsExt;
    access == Access::Private
        && fs::metadata(path).is_ok_and(|now| now.permissions().mode() & 0o077 != 0)
}

#[cfg(not(unix))]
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
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        loop {
            let mut name = temp_prefix(path)?;
            let count = COUNT.fetch_add(1, Ordering::Relaxed);
            name.push(format!("{}-{count}.tmp", std::process::id()));
            let temp = path.with_file_name(name);
            match options.open(&temp) {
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
