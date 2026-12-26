//! Blocking adapters for a signed-in user. Never run an executable named by
//! an imported file. Outputs and the opaque startup token stay private.
use super::*;
use crate::proc::Command as Tool;
use std::time::Instant;

pub struct SystemHost<'a> {
    pub paths: &'a Environment,
    #[cfg(windows)]
    pub system_root: PathBuf,
}

/// The last one is where NixOS keeps the same tools.
#[cfg(unix)]
const PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin:/run/current-system/sw/bin";

struct StartupState<'a> {
    version: Version,
    saved: &'a [u8],
}

impl SystemHost<'_> {
    /// Search the same fixed directories for user-service tools as the migration shell.
    #[cfg(unix)]
    pub fn service_tool(name: &str, executable: impl Fn(&Path) -> bool) -> Result<PathBuf> {
        if !matches!(name, "systemctl" | "loginctl" | "launchctl" | "id") {
            return Err(Error::Environment);
        }
        std::env::split_paths(PATH)
            .map(|dir| dir.join(name))
            .find(|path| executable(path))
            .ok_or(Error::Environment)
    }

    fn invoke(
        &self,
        root: &Path,
        action: &str,
        state: StartupState<'_>,
        limit: Duration,
    ) -> Result<Vec<u8>> {
        let since = Instant::now();
        let StartupState { version, saved } = state;
        let token = std::str::from_utf8(saved).map_err(|_| Error::Recovery)?;
        if token.len() > 256 || !token.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return Err(Error::Recovery);
        }
        #[cfg(windows)]
        let cmd = {
            if !self.system_root.is_absolute() {
                return Err(Error::Environment);
            }
            Tool::new(
                self.system_root
                    .join("System32/WindowsPowerShell/v1.0/powershell.exe"),
            )
            .args([
                "-NoProfile",
                "-NoLogo",
                "-NonInteractive",
                "-Command",
                include_str!("host.ps1"),
            ])
        };
        #[cfg(unix)]
        let cmd = Tool::new("/bin/sh")
            .args(["-c", include_str!("host.sh")])
            .env("PATH", PATH);
        let cmd = cmd
            .env("HOME", &self.paths.home)
            .env("APPDATA", &self.paths.app_data)
            .env("XDG_CONFIG_HOME", &self.paths.config)
            .env("M_ROOT", root)
            .env("M_BASE", &self.paths.beside)
            .env("M_ACTION", action)
            .env(
                "M_NAME",
                if version == Version::Legacy {
                    "magpie"
                } else {
                    "moepie"
                },
            )
            .env("M_SAVED", token)
            .env("M_SELF", std::process::id().to_string())
            .env(
                "M_CONTAINER",
                if self.paths.docker.is_some() {
                    "yes"
                } else {
                    "no"
                },
            );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let out = runtime
            .block_on(cmd.output(limit.saturating_sub(since.elapsed())))
            .map_err(|_| Error::Busy)?;
        if !out.status.success() {
            return Err(Error::Busy);
        }
        Ok(out.stdout.trim_ascii().to_owned())
    }
}
const QUERY: Duration = Duration::from_secs(10);
impl Host for SystemHost<'_> {
    fn available(&self, root: &Path) -> Result<u64> {
        // Not knowing the free space says nothing about a running program.
        let bytes = self
            .invoke(
                root,
                "space",
                StartupState {
                    version: Version::Legacy,
                    saved: &[],
                },
                QUERY,
            )
            .map_err(|e| if e == Error::Busy { Error::Storage } else { e })?;
        std::str::from_utf8(&bytes)
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or(Error::Storage)
    }
    fn startup(&self, root: &Path, version: Version) -> Result<Vec<u8>> {
        self.invoke(
            root,
            "read",
            StartupState {
                version,
                saved: &[],
            },
            QUERY,
        )
    }
    fn stop(&self, root: &Path, version: Version, saved: &[u8], limit: Duration) -> Result<()> {
        self.invoke(root, "stop", StartupState { version, saved }, limit)
            .map(drop)
    }
    fn restore(&self, root: &Path, version: Version, saved: &[u8]) -> Result<()> {
        self.invoke(root, "restore", StartupState { version, saved }, QUERY)
            .map(drop)
    }
    fn discard(&self, root: &Path, version: Version, saved: &[u8]) -> Result<()> {
        self.invoke(root, "discard", StartupState { version, saved }, QUERY)
            .map(drop)
    }
}
