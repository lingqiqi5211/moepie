use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use tempfile::TempDir;

/// Where tests keep their folders. The default one on macOS is behind a link,
/// `/var`, and the data folder may not be.
pub fn temp_dir() -> PathBuf {
    let dir = std::env::temp_dir();
    if cfg!(windows) {
        return dir;
    }
    dir.canonicalize().expect("a temporary folder")
}

/// A home folder that is removed when the test ends.
///
/// Tests share one process, so this doesn't touch its environment: code under
/// test is given paths, and other programs are started through
/// an isolated environment.
pub struct TestSandbox {
    home: Option<TempDir>,
}

impl TestSandbox {
    pub(crate) fn create() -> Self {
        let home = tempfile::Builder::new()
            .prefix("moepie-test-")
            .tempdir_in(temp_dir())
            .expect("a temporary folder");
        fs::create_dir(home.path().join("tmp")).expect("a folder in it");
        Self { home: Some(home) }
    }

    pub fn home(&self) -> &Path {
        self.home.as_ref().expect("taken only by drop").path()
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.home().join(relative)
    }

    /// Paths and proxy settings shared by unit tests and the black-box runner.
    pub fn environment(&self) -> Vec<(OsString, OsString)> {
        const NOWHERE: &str = "http://127.0.0.1:9";
        // HOME does not isolate the macOS login keychain. A black-box child
        // must never opt into host accounts, even with a stray CODEX_HOME.
        let mut env = vec![("MOEPIE_TEST_NO_HOST_ACCOUNTS".into(), "1".into())];
        for (name, folder) in [
            ("HOME", ""),
            ("USERPROFILE", ""),
            ("XDG_CONFIG_HOME", ".config"),
            ("XDG_CACHE_HOME", ".cache"),
            ("XDG_DATA_HOME", ".local/share"),
            ("XDG_STATE_HOME", ".local/state"),
            ("APPDATA", "AppData/Roaming"),
            ("LOCALAPPDATA", "AppData/Local"),
            ("TMPDIR", "tmp"),
            ("TMP", "tmp"),
            ("TEMP", "tmp"),
        ] {
            env.push((name.into(), self.path(folder).into_os_string()));
        }
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            env.push((name.into(), NOWHERE.into()));
            env.push((name.to_lowercase().into(), NOWHERE.into()));
        }
        for name in ["NO_PROXY", "no_proxy"] {
            env.push((name.into(), "localhost,127.0.0.1,::1".into()));
        }
        // what programs on Windows can't start without, and where they are found
        for name in ["PATH", "PATHEXT", "SystemRoot", "SystemDrive", "ComSpec"] {
            if let Some(value) = std::env::var_os(name) {
                env.push((name.into(), value));
            }
        }
        env
    }
}

impl Drop for TestSandbox {
    /// A program just killed holds its files a moment longer on Windows. One
    /// that was never stopped holds them for good, and fails the test.
    fn drop(&mut self) {
        let path = self.home.take().expect("dropped once").keep();
        let start = Instant::now();
        while let Err(e) = fs::remove_dir_all(&path) {
            if start.elapsed() > Duration::from_secs(10) {
                if thread::panicking() {
                    return;
                }
                panic!("{} can't be removed: {e}", path.display());
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}
