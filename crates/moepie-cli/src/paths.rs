use crate::beside;
use moepie_core::migrate::{Environment, Error, Result};
use std::path::{Component, Path, PathBuf};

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
