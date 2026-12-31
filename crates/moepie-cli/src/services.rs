//! User services and startup entries. No operation implicitly selects a home.
use crate::Paths;
use std::{
    io,
    path::{Path, PathBuf},
};

pub mod autostart;
pub mod daemon;
mod system;
pub mod uninstall;
pub use system::System;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    Mac,
    Windows,
    Android,
}
impl Os {
    /// For comparing only. Removal relies on it to see that two names, of which
    /// `followed` may have resolved one, lead to the same folder.
    fn key(self, path: &Path) -> PathBuf {
        let path = if path.is_absolute() {
            crate::real(path)
        } else {
            path.to_owned()
        };
        if matches!(self, Self::Windows | Self::Mac) {
            crate::plain(path)
                .components()
                .map(|part| part.as_os_str().to_string_lossy().to_lowercase())
                .collect()
        } else {
            path
        }
    }
    fn same(self, a: &Path, b: &Path) -> bool {
        self.key(a) == self.key(b)
    }
    fn within(self, path: &Path, parent: &Path) -> bool {
        self.key(path).starts_with(self.key(parent))
    }
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else if cfg!(target_os = "android") {
            Self::Android
        } else {
            Self::Linux
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Private,
    Executable,
}
#[derive(Debug, Default)]
pub struct Reply {
    pub success: bool,
    pub code: Option<i32>,
    pub text: String,
}
impl Reply {
    fn require(self) -> io::Result<String> {
        if self.success {
            Ok(self.text)
        } else {
            Err(io::Error::other(
                "The service manager rejected the request. Check the user session and service logs.",
            ))
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Registry<'a> {
    Read,
    /// Include the Run command even if StartupApproved currently disables it.
    ReadStored,
    Set(&'a str),
    Remove,
    Cleanup(&'a Path),
}

/// Owns the offline locks until removal or cancellation.
pub type Erase<'a> = Box<dyn FnOnce() -> io::Result<()> + 'a>;

/// Implementations must reject redirected writes.
pub trait Actions {
    fn read(&self, path: &Path) -> io::Result<Option<String>>;
    fn search_path(&self) -> Option<std::ffi::OsString>;
    fn executable(&self, path: &Path) -> io::Result<bool>;
    fn write(&self, path: &Path, text: &str, mode: Mode) -> io::Result<()>;
    fn validate_tls(&self, files: moepie_server::tls::Files) -> io::Result<()>;
    fn directory(&self, path: &Path) -> io::Result<()>;
    fn remove(&self, path: &Path) -> io::Result<()>;
    fn sync_parent(&self, path: &Path) -> io::Result<()>;
    fn registry(&self, name: &str, op: Registry<'_>) -> io::Result<String>;
    fn command(&self, program: &str, args: &[&str]) -> io::Result<Reply> {
        self.timed_command(program, args, std::time::Duration::from_secs(45))
    }
    fn timed_command(
        &self,
        program: &str,
        args: &[&str],
        limit: std::time::Duration,
    ) -> io::Result<Reply>;
    fn gateway(&self, root: &Path, wait: std::time::Duration) -> io::Result<Option<u32>>;
    fn leased(&self, root: &Path) -> io::Result<bool>;
    fn exclusive<'a>(
        &'a self,
        root: &'a Path,
        folders: &'a [PathBuf],
        wait: std::time::Duration,
    ) -> io::Result<Erase<'a>>;
}

pub struct User<'a> {
    pub paths: &'a Paths,
    pub root: &'a Path,
    pub os: Os,
    pub ops: &'a dyn Actions,
}
impl User<'_> {
    pub fn validate(&self) -> io::Result<()> {
        let env = self.paths.environment().map_err(io::Error::other)?;
        if ![
            env.beside.join("data"),
            env.config.join("moepie"),
            env.config.join("magpie"),
        ]
        .iter()
        .any(|r| r == self.root)
            || self.protected(self.root)
        {
            return Err(io::Error::other("unsafe application directory"));
        }
        Ok(())
    }
    fn protected(&self, dir: &Path) -> bool {
        let p = self.paths;
        [
            &p.home,
            &p.program,
            &p.config,
            &p.state,
            &p.app_data,
            &p.local,
            &p.cache,
        ]
        .into_iter()
        .chain(p.image.as_ref())
        .any(|base| self.os.within(base, dir))
    }
    /// Login programs generally start without the invoking shell's XDG overrides.
    /// Services explicitly carry XDG_CONFIG_HOME when installed with one.
    pub fn login_notice(&self, xdg: Option<&str>) -> io::Result<String> {
        let mut env = self.paths.environment().map_err(io::Error::other)?;
        env.config = crate::config_home(&env.home, xdg.map(Into::into));
        env.docker = None;
        let chosen = env.data_root().map_err(io::Error::other)?;
        if self.root == chosen {
            return Ok(String::new());
        }
        Ok(format!(
            "Warning: startup would select {} instead of {}. Check XDG_CONFIG_HOME in the login environment.\n",
            chosen.display(),
            self.root.display()
        ))
    }
    pub fn executable(&self) -> io::Result<&str> {
        self.validate()?;
        let p = self.paths;
        let image = p.image.as_deref().filter(|file| {
            file.is_absolute()
                && p.mount
                    .as_ref()
                    .is_some_and(|dir| dir.is_absolute() && p.program.starts_with(dir))
        });
        image
            .unwrap_or(&p.program)
            .to_str()
            .filter(|path| {
                !path.contains(['\n', '\r', '\0'])
                    && !path.contains("/AppTranslocation/")
                    && !path.contains("/go-build")
            })
            .ok_or_else(|| io::Error::other("Move moepie to a permanent location first."))
    }
    /// Keep app images intact. A package manager's link survives version upgrades.
    fn startup_program(&self) -> io::Result<String> {
        let current = self.executable()?;
        let fallback = || current.to_owned();
        if Path::new(current) != self.paths.program {
            return Ok(fallback());
        }
        let Some(search) = self.ops.search_path() else {
            return Ok(fallback());
        };
        let program = if self.os == Os::Windows {
            "moepie.exe"
        } else {
            "moepie"
        };
        for dir in std::env::split_paths(&search).filter(|p| p.is_absolute()) {
            let link = dir.join(program);
            let Some(name) = link.to_str().filter(|s| !s.contains(['\r', '\n', '\0'])) else {
                continue;
            };
            if link
                .canonicalize()
                .is_ok_and(|p| crate::plain(p) == self.paths.program)
            {
                return Ok(name.to_owned());
            }
        }
        Ok(fallback())
    }
    pub fn portable(&self) -> bool {
        self.root.file_name().is_some_and(|n| n == "data")
    }
    pub fn cache(&self) -> PathBuf {
        if self.portable() {
            self.root.join("cache")
        } else if self.os == Os::Windows && self.os.same(&self.paths.cache, &self.paths.local) {
            self.paths.local.join("moepie/cache")
        } else {
            self.paths.cache.join("moepie")
        }
    }
    /// Prepare the cache for startup. Status and uninstall only resolve its name.
    pub fn prepare_cache(&self) -> io::Result<PathBuf> {
        self.validate()?;
        let dir = self.cache();
        if self.protected(&dir) {
            return Err(io::Error::other("unsafe cache directory"));
        }
        self.ops.directory(&dir)?;
        #[cfg(windows)]
        moepie_core::fs_store::protect_root(&dir, &self.paths.home)?;
        Ok(dir)
    }
    pub fn logs(&self) -> PathBuf {
        if self.portable() {
            return self.root.join("logs");
        }
        match self.os {
            Os::Mac => self.paths.home.join("Library/Logs/moepie"),
            Os::Windows => self.paths.local.join("moepie/logs"),
            _ => self.paths.state.join("moepie"),
        }
    }
}

pub(super) fn xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
