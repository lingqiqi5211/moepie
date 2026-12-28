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

pub(crate) use append::{AppendFile, prepare_private, restrict_private};
pub use atomic::{Access, read, write_atomic};
pub(crate) use atomic::{probe_replace, resolve};
pub(crate) use lock::ExclusiveMarker;
pub use lock::FileLock;
pub use state::{Loaded, StateFile, StoreError};

/// Append one diagnostic to a private log without replacing existing records.
pub fn append_private(path: &std::path::Path, record: &[u8]) -> std::io::Result<()> {
    AppendFile::open(path)?.append(record)
}
