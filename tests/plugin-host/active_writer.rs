//! Hold the real system lock across host starts and reloads.
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, Write},
    path::PathBuf,
    time::{Duration, SystemTime},
};

pub(super) struct ActiveWriter {
    path: PathBuf,
    owner: &'static [u8],
    file: File,
}

impl ActiveWriter {
    pub(super) fn hold(path: PathBuf, owner: &'static [u8]) -> Self {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 3);
        let mut file = options.open(&path).unwrap();
        file.try_lock().unwrap();
        file.set_len(0).unwrap();
        file.write_all(owner).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(20))
            .unwrap();
        Self { path, owner, file }
    }

    pub(super) fn assert_held(&self) {
        let named = fs::symlink_metadata(&self.path).unwrap();
        let held = self.file.metadata().unwrap();
        assert!(named.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!((named.dev(), named.ino()), (held.dev(), held.ino()));
        }
        #[cfg(windows)]
        assert_eq!(named.created().unwrap(), held.created().unwrap());
        // On Windows the held range excludes reads through a second handle.
        let mut file = &self.file;
        let mut bytes = Vec::new();
        file.rewind().unwrap();
        file.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, self.owner);
    }

    pub(super) fn release(self) {
        self.assert_held();
        self.file.unlock().unwrap();
        assert_eq!(fs::read(&self.path).unwrap(), self.owner);
    }
}
