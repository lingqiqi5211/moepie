//! Resolve exactly one identity. A relative path or missing file never
//! silently falls through to a different account.
use super::client::VertexError;
use std::{
    env,
    path::{Path, PathBuf},
};

const ADC: &str = "application_default_credentials.json";
#[derive(Clone, Default)]
pub struct CredentialPaths {
    pub home: Option<PathBuf>,
    pub app_data: Option<PathBuf>,
    pub google_credentials: Option<PathBuf>,
    pub cloud_sdk: Option<PathBuf>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Provider,
    Environment,
    Gcloud,
}
impl CredentialPaths {
    pub fn from_environment() -> Self {
        let var = |name| {
            env::var_os(name)
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        };
        Self {
            home: env::home_dir(),
            app_data: var("APPDATA"),
            google_credentials: var("GOOGLE_APPLICATION_CREDENTIALS"),
            cloud_sdk: var("CLOUDSDK_CONFIG"),
        }
    }
    fn expand(&self, path: &Path) -> Result<PathBuf, VertexError> {
        let path = if let Ok(rest) = path.strip_prefix("~") {
            self.home.as_ref().ok_or(VertexError::Path)?.join(rest)
        } else {
            path.to_owned()
        };
        path.is_absolute().then_some(path).ok_or(VertexError::Path)
    }
    fn gcloud(&self) -> Result<PathBuf, VertexError> {
        if let Some(dir) = &self.cloud_sdk {
            return self.expand(dir);
        }
        let base = if cfg!(windows) {
            self.app_data.clone()
        } else {
            self.home.as_ref().map(|h| h.join(".config"))
        };
        Ok(self.expand(&base.ok_or(VertexError::Path)?)?.join("gcloud"))
    }
    pub fn resolve(&self, given: &str) -> Result<(PathBuf, Source), VertexError> {
        if !given.is_empty() {
            return Ok((self.expand(Path::new(given))?, Source::Provider));
        }
        if let Some(file) = &self.google_credentials {
            return Ok((self.expand(file)?, Source::Environment));
        }
        Ok((self.gcloud()?.join(ADC), Source::Gcloud))
    }
    pub(super) fn advice(&self, file: &Path, impersonating: bool) -> &'static str {
        if let Ok(root) = self.gcloud() {
            if file == root.join(ADC) {
                return if impersonating {
                    "sign in again with gcloud auth application-default login --impersonate-service-account=<account>"
                } else {
                    "sign in again with gcloud auth application-default login"
                };
            }
            if file.file_name().is_some_and(|s| s == "adc.json")
                && file.parent().and_then(Path::parent) == Some(&root.join("legacy_credentials"))
            {
                return "sign in again with gcloud auth login <account>";
            }
        }
        "sign in again and replace the selected credentials file"
    }
}
