//! Cleanup ownership for a companion verified by the guest bootstrap.
use super::wire;
use crate::fs_store::{Access, write_atomic};
use nix::unistd::getuid;
use std::{
    env, fs,
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(super) struct Snapshot {
    directory: PathBuf,
    pin: fs::File,
    retired: bool,
}

impl Snapshot {
    pub(super) fn claim(nonce: &str) -> io::Result<Self> {
        let uid = getuid().as_raw();
        if uid == 0 || !wire::valid_nonce(nonce) {
            return Err(ErrorKind::InvalidData.into());
        }
        let directory = PathBuf::from(wire::snapshot_dir(nonce));
        Self::verify(directory, &env::current_exe()?.canonicalize()?, nonce, uid)
    }

    fn verify(directory: PathBuf, running: &Path, nonce: &str, uid: u32) -> io::Result<Self> {
        let pin = fs::File::open(&directory)?;
        let path = directory.join("moepie");
        let held = pin.metadata()?;
        let named = fs::symlink_metadata(&directory)?;
        let payload = fs::symlink_metadata(&path)?;
        if !held.is_dir()
            || held.uid() != uid
            || held.mode() & 0o7777 != 0o700
            || !same_dir(&held, &named)
            || !payload.is_file()
            || payload.uid() != uid
            || payload.mode() & 0o7777 != 0o500
            || running != path
        {
            return Err(ErrorKind::InvalidData.into());
        }
        let claim = directory.join("claimed");
        if !fs::symlink_metadata(&claim).is_err_and(|error| error.kind() == ErrorKind::NotFound) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        write_atomic(&claim, nonce.as_bytes(), Access::Private)?;
        Ok(Self {
            directory,
            pin,
            retired: true,
        })
    }

    pub(super) fn starting(&mut self) {
        self.retired = false;
    }

    pub(super) fn reaped(&mut self) {
        self.retired = true;
    }
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        let owned = self.pin.metadata().and_then(|held| {
            fs::symlink_metadata(&self.directory).map(|named| same_dir(&held, &named))
        });
        if self.retired
            && matches!(owned, Ok(true))
            && fs::remove_file(self.directory.join("moepie")).is_ok()
        {
            let _ = fs::remove_file(self.directory.join("claimed"));
            let _ = fs::remove_dir(&self.directory);
        }
    }
}

fn same_dir(held: &fs::Metadata, named: &fs::Metadata) -> bool {
    named.is_dir() && held.dev() == named.dev() && held.ino() == named.ino()
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/wsl_snapshot.rs"]
mod tests;
