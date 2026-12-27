use std::{ffi::OsStr, path::Path};

use moepie_core::proc::Command;

#[path = "../../support/home.rs"]
mod home;
pub use home::{TestSandbox, temp_dir};

const ROLE: &str = "MOEPIE_TEST_ROLE";

/// A link at `at` to the folder `target`.
pub fn link(target: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
    // A junction, which needs no privilege.
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/j"])
            .args([at, target])
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    );
}

impl TestSandbox {
    #[expect(clippy::new_without_default, reason = "it makes a folder")]
    pub fn new() -> Self {
        Self::create()
    }

    /// A command with this home for its own and none of the user's environment:
    /// no agent settings, keys, or desktop session. A program that follows the
    /// proxy variables reaches this computer only.
    pub fn command(&self, program: impl AsRef<OsStr>) -> Command {
        let mut command = Command::new(program).env_clear().current_dir(self.home());
        for (name, value) in self.environment() {
            command = command.env(name, value);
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
