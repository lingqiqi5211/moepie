use crate::beside;
use moepie_core::migrate::{Environment, Error, Result};
use std::{
    env, io,
    path::{Component, Path, PathBuf},
};

/// The only process-environment adapter for application directories.
pub fn paths() -> io::Result<Paths> {
    let required = |key: &str| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| io::Error::other(format!("missing or relative {key}")))
    };
    let home = crate::followed(required(if cfg!(windows) {
        "USERPROFILE"
    } else {
        "HOME"
    })?);
    let config = crate::config_home(&home, env::var_os("XDG_CONFIG_HOME"));
    let xdg = |key: &str, fallback: &str| crate::xdg_home(&home, env::var_os(key), fallback);
    let cache = xdg("XDG_CACHE_HOME", ".cache");
    let state = xdg("XDG_STATE_HOME", ".local/state");
    let (app_data, local) = if cfg!(windows) {
        (
            crate::followed(required("APPDATA")?),
            crate::followed(required("LOCALAPPDATA")?),
        )
    } else {
        (config.clone(), cache.clone())
    };
    let program = crate::plain(env::current_exe()?.canonicalize()?);
    let app = |key: &str| {
        env::var_os(key)
            .filter(|v| cfg!(target_os = "linux") && !v.is_empty())
            .map(PathBuf::from)
    };
    let paths = Paths {
        home,
        config,
        app_data,
        cache,
        state,
        local,
        program,
        image: app("APPIMAGE")
            .map(std::path::absolute)
            .transpose()?
            .map(crate::followed),
        mount: app("APPDIR"),
    };
    paths.environment().map_err(io::Error::other)?;
    Ok(paths)
}

/// All defaults are resolved once, by the executable. Tests and alternate hosts
/// supply every path explicitly and never inherit process environment values.
#[derive(Clone, Debug)]
pub struct Paths {
    pub home: PathBuf,
    pub app_data: PathBuf,
    pub config: PathBuf,
    pub cache: PathBuf,
    pub state: PathBuf,
    pub local: PathBuf,
    pub program: PathBuf,
    pub image: Option<PathBuf>,
    pub mount: Option<PathBuf>,
}

impl Paths {
    /// Read-only resolution. Callers must still recover before opening stores.
    pub fn data_root(&self) -> io::Result<PathBuf> {
        self.environment()
            .and_then(|e| e.data().map(|(root, _)| root))
            .map_err(io::Error::other)
    }
    pub fn environment(&self) -> Result<Environment> {
        for path in [
            &self.home,
            &self.app_data,
            &self.config,
            &self.cache,
            &self.state,
            &self.local,
            &self.program,
        ] {
            if !path.is_absolute()
                || path.file_name().is_none()
                || path.components().any(|c| c == Component::ParentDir)
            {
                return Err(Error::Environment);
            }
        }
        let beside = beside(&self.program, self.image.as_deref(), self.mount.as_deref())
            .ok_or(Error::Environment)?;
        Ok(Environment {
            home: self.home.clone(),
            app_data: self.app_data.clone(),
            config: self.config.clone(),
            beside,
            docker: (cfg!(target_os = "linux") && self.config == Path::new("/config"))
                .then(|| self.config.clone()),
        })
    }
}
