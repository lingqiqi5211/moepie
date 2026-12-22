use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use moepie_core::proc::Command;
use tempfile::TempDir;

const ROLE: &str = "MOEPIE_TEST_ROLE";

/// A home folder that is removed when the test ends.
///
/// Tests share one process, so this doesn't touch its environment: code under
/// test is given paths, and other programs are started through
/// [`TestSandbox::command`].
pub struct TestSandbox {
    home: Option<TempDir>,
}

impl TestSandbox {
    #[expect(clippy::new_without_default, reason = "it makes a folder")]
    pub fn new() -> Self {
        let home = tempfile::Builder::new()
            .prefix("moepie-test-")
            .tempdir()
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

    /// A command with this home for its own and none of the user's environment:
    /// no agent settings, keys, or desktop session. A program that follows the
    /// proxy variables reaches this computer only.
    pub fn command(&self, program: impl AsRef<OsStr>) -> Command {
        // nothing listens on the discard port
        const NOWHERE: &str = "http://127.0.0.1:9";
        let mut command = Command::new(program).env_clear().current_dir(self.home());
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
            command = command.env(name, self.path(folder));
        }
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            command = command.env(name, NOWHERE).env(name.to_lowercase(), NOWHERE);
        }
        for name in ["NO_PROXY", "no_proxy"] {
            command = command.env(name, "localhost,127.0.0.1,::1");
        }
        // what programs on Windows can't start without, and where they are found
        for name in ["PATH", "PATHEXT", "SystemRoot", "SystemDrive", "ComSpec"] {
            if let Some(value) = std::env::var_os(name) {
                command = command.env(name, value);
            }
        }
        command
    }

    /// This test program started again to run only its test `helper_program`,
    /// which looks at [`role`]. It stands for another moepie, or for an agent's
    /// program, on every system alike.
    pub fn helper(&self, role: &str) -> Command {
        let program = std::env::current_exe().expect("the path of this test program");
        self.command(program)
            .args(["helper_program", "--exact", "--nocapture"])
            .env(ROLE, role)
    }
}

/// What this process was started as by [`TestSandbox::helper`], if it was.
pub fn role() -> Option<String> {
    std::env::var(ROLE).ok()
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
