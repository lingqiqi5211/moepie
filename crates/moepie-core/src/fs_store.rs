//! The only place that writes files (R-IO-02).
//!
//! [`write_atomic`] replaces one file whole. [`StateFile`] keeps a JSON value on
//! top of it and never takes a file it can't read for an empty one (R-IO-01).
//! Everything here blocks: async code calls it through `spawn_blocking`.

mod append;
mod atomic;
mod lock;
mod signatures;
pub use signatures::Signatures;
mod state;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{create_private_dir, directory as protect_directory};
#[cfg(not(windows))]
pub(crate) fn create_private_dir(
    path: &std::path::Path,
    _template: Option<&std::path::Path>,
) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}
#[cfg(windows)]
pub use windows::protect_root;

pub(crate) use append::{AppendFile, open_private_for_read, prepare_private, restrict_private};
pub use atomic::{Access, read, write_atomic};
pub(crate) use atomic::{
    create_private, probe_replace, read_regular, regular_metadata, replace_private, resolve,
};
pub use lock::FileLock;
pub use state::{Loaded, StateFile, StoreError};

/// Create a fresh process workspace without copying named grants from a template.
/// Existing paths fail. Remote and non-ACL Windows volumes use their own defaults.
#[doc(hidden)]
pub fn create_private_workspace(path: &std::path::Path) -> std::io::Result<()> {
    create_private_dir(path, None)
}

/// Append one diagnostic to a private log without replacing existing records.
pub fn append_private(path: &std::path::Path, record: &[u8]) -> std::io::Result<()> {
    AppendFile::open(path)?.append(record)
}

/// Read an existing directory while preventing its deletion or rename.
#[cfg(windows)]
#[doc(hidden)]
pub fn pin_directory_for_read(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let directory = std::fs::OpenOptions::new()
        .access_mode(1) // FILE_LIST_DIRECTORY
        .share_mode(3) // FILE_SHARE_READ | FILE_SHARE_WRITE
        .custom_flags(0x0200_0000 | 0x0020_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
        .open(path)?;
    let info = directory.metadata()?;
    if !info.is_dir() || info.file_attributes() & 0x0400 != 0 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(directory)
}

/// Read an existing file while preventing its deletion or rename.
#[cfg(windows)]
#[doc(hidden)]
pub fn pin_file_for_read(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    pin_file(path, 3) // FILE_SHARE_READ | FILE_SHARE_WRITE
}

/// Keep the bytes and name of an existing regular file fixed while reading it.
#[cfg(windows)]
#[doc(hidden)]
pub fn pin_immutable_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::MetadataExt;
    let file = pin_file(path, 1)?; // FILE_SHARE_READ
    let info = file.metadata()?;
    if !info.is_file() || info.file_attributes() & 0x0400 != 0 {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

#[cfg(windows)]
fn pin_file(path: &std::path::Path, share: u32) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(share)
        .custom_flags(0x0020_0000) // OPEN_REPARSE_POINT
        .open(path)
}

/// Open an existing lock directory for timestamp updates. Refuse reparse
/// points and deny deletion until the heartbeat owner closes the handle.
#[cfg(windows)]
pub(crate) fn directory_for_heartbeat(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    let handle = std::fs::OpenOptions::new()
        // Attribute-only opens do not participate in Windows share checks.
        // FILE_LIST_DIRECTORY pins this directory against rename and deletion.
        .access_mode(0x001 | 0x080 | 0x100) // LIST_DIRECTORY | READ_ATTRIBUTES | WRITE_ATTRIBUTES
        .share_mode(3) // FILE_SHARE_READ | FILE_SHARE_WRITE
        .custom_flags(0x0200_0000 | 0x0020_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT
        .open(path)?;
    let info = handle.metadata()?;
    if !info.is_dir() || info.file_attributes() & 0x400 != 0 {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(handle)
}
