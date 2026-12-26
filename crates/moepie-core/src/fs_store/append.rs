use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
};

fn private_options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
}

/// Reserve a new private file or tighten the permissions of an existing one.
/// Never open and close an existing SQLite file here. On Unix that could
/// release another connection's process-wide POSIX locks on the same inode.
pub(crate) fn prepare_private(path: &Path) -> io::Result<bool> {
    match private_options().create_new(true).open(path) {
        Ok(_) => return Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    restrict_private(path)?;
    Ok(false)
}

/// Tighten an existing regular file without replacing it or creating a new one.
pub(crate) fn restrict_private(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Err(io::Error::other("expected a regular private file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o077 != 0 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

/// The caller serializes writers. An interrupted append can leave a prefix
/// of the bytes, which the caller must verify before resuming.
pub(crate) struct AppendFile(File);

impl AppendFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        prepare_private(path)?;
        Ok(Self(private_options().append(true).open(path)?))
    }

    pub fn len(&self) -> io::Result<i64> {
        self.0
            .metadata()?
            .len()
            .try_into()
            .map_err(io::Error::other)
    }

    pub fn matches(&mut self, offset: i64, expected: &[u8]) -> io::Result<bool> {
        self.0.seek(SeekFrom::Start(
            offset.try_into().map_err(io::Error::other)?,
        ))?;
        let mut actual = vec![0; expected.len()];
        self.0.read_exact(&mut actual)?;
        Ok(actual == expected)
    }

    pub fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.write_all(bytes)
    }

    /// A copy keeps the time of its original. Set it after the last append.
    pub fn set_modified(&self, time: std::time::SystemTime) -> io::Result<()> {
        self.0.set_modified(time)
    }

    pub fn sync(&self) -> io::Result<()> {
        self.0.sync_all()
    }
}
