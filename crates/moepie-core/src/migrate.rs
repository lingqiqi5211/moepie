//! In-place 0.1.x upgrade. All entry points are blocking. Resolve the user's
//! environment at the application boundary and pass it explicitly.
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("missing or unsafe migration directory")]
    Environment,
    #[error("invalid data pointer or missing target")]
    Pointer,
    #[error("resolve the previous data move before upgrading")]
    Moving,
    #[error("unsafe file or conflicting migration state")]
    Conflict,
    #[error("invalid migration input: {0}. Check the file and its backup.")]
    Config(&'static str),
    #[error("insufficient space for migration")]
    Space,
    #[error("the data folder must allow hard links and share a volume with its parent")]
    Volume,
    #[error("could not stop or isolate the running application")]
    Busy,
    #[error("migration storage failure")]
    Storage,
    #[error("usage import failed")]
    Usage,
    #[error("migration verification failed")]
    Verify,
    #[error("recovery required before startup")]
    Recovery,
    #[error("no upgrade to roll back")]
    NotUpgraded,
}

pub(crate) mod attribution;
pub use attribution::Attribution;
mod engine;
pub(crate) use engine::legacy_idle;
mod failed;
mod host;
pub use host::SystemHost;
mod ledger;
mod locate;
mod policy;
mod runtime;
pub use runtime::{Data, Lease};
mod checkin_settings;
pub use checkin_settings::CheckinSettings;
mod provider;
pub(crate) mod retired;
mod rollback;
mod tree;

impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Storage
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Use the policy importer's entire generation (including its backup decision).
/// Only the switch leaves this module. An unknown value never enables discovery.
pub(crate) fn account_discovery_off(root: &Path) -> Result<bool> {
    let settings: policy::Settings = provider::read(root, "settings.json", &mut Vec::new())?;
    match settings.no_account_discovery {
        None => Ok(false),
        Some(v) => v.as_bool().ok_or(Error::Config("settings.json")),
    }
}

/// Local installation preferences stay out of the gateway's published settings.
/// Select one complete legacy generation, just as for account discovery.
#[derive(Default, serde::Deserialize)]
#[serde(try_from = "provider::Object")]
pub(crate) struct PluginDownloads {
    pub mirror: bool,
    pub registry: Option<String>,
    pub github: Option<String>,
}

impl TryFrom<provider::Object> for PluginDownloads {
    type Error = Error;

    fn try_from(doc: provider::Object) -> Result<Self> {
        let invalid = |_| Error::Config("settings.json");
        let downloads = Self {
            mirror: doc.get("chinaMirror").map_err(invalid)?.unwrap_or_default(),
            registry: doc.get("npmRegistry").map_err(invalid)?,
            github: doc.get("githubToken").map_err(invalid)?,
        };
        policy::Settings::try_from(doc)?;
        Ok(downloads)
    }
}

impl PluginDownloads {
    pub fn read(root: &Path) -> std::io::Result<Self> {
        provider::read(root, "settings.json", &mut Vec::new()).map_err(std::io::Error::other)
    }
}

#[derive(Clone)]
pub struct Environment {
    pub home: PathBuf,
    pub app_data: PathBuf,
    pub config: PathBuf,
    /// Directory beside the resolved executable, application bundle or AppImage.
    pub beside: PathBuf,
    /// The volume parent, when running in a container.
    pub docker: Option<PathBuf>,
}

pub trait Locate {
    fn locate(&self) -> Result<Option<PathBuf>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    Legacy,
    Current,
}

/// `saved` is private, opaque and persisted before changing any startup item.
/// Operations must tolerate a retry after a power failure.
pub trait Host {
    fn available(&self, root: &Path) -> Result<u64>;
    fn startup(&self, root: &Path, version: Version) -> Result<Vec<u8>>;
    fn stop(&self, root: &Path, version: Version, saved: &[u8], limit: Duration) -> Result<()>;
    fn restore(&self, root: &Path, version: Version, saved: &[u8]) -> Result<()>;
    /// Forget what `stop` set aside, once that version no longer runs here.
    /// Left behind, it would make every later `startup` of it refuse.
    fn discard(&self, root: &Path, version: Version, saved: &[u8]) -> Result<()>;
}

/// Steps read the frozen input and write only inside the unpublished v2 tree.
pub trait Step {
    fn check(&self, source: &Path) -> Result<u64>;
    fn install(&self, source: &Path, v2: &Path) -> Result<()>;
    fn verify(&self, v2: &Path) -> Result<()>;
    /// Steps with a report can also explain decisions during a dry run.
    fn preview(&self, source: &Path, _notes: &mut Vec<String>) -> Result<u64> {
        self.check(source)
    }
    fn stage(&self, source: &Path, v2: &Path, _progress: &dyn Progress) -> Result<()> {
        self.install(source, v2)
    }
}

/// Register this slice as `Migration::steps` for startup and explicit imports.
/// The caller still supplies all locations and host operations.
pub fn standard_steps() -> &'static [&'static dyn Step] {
    &[&policy::Policy]
}

pub struct Credential {
    pub relative: PathBuf,
    pub previous_revision: u64,
    pub current_revision: u64,
    pub bytes: Vec<u8>,
}

pub trait Credentials {
    fn changes(&self, snapshot: &Path, current: &Path) -> Result<Vec<Credential>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Locate,
    Preview,
    Stop,
    Snapshot,
    Install,
    Verify,
    Mark,
    Rollback,
    Recover,
}

pub trait Progress {
    fn stage(&self, stage: Stage);
    fn usage(&self, bytes: u64, total: u64);
    /// A storage boundary. Names are constants, never paths or input values.
    fn checkpoint(&self, _operation: &'static str) -> Result<()> {
        Ok(())
    }
}

pub struct Migration<'a> {
    pub source: &'a dyn Locate,
    pub host: &'a dyn Host,
    pub progress: &'a dyn Progress,
    pub credentials: Option<&'a dyn Credentials>,
    pub steps: &'a [&'a dyn Step],
}

pub trait Upgrade {
    /// A preview never starts recovery, stops processes or creates files.
    fn import_legacy(&self, check_only: bool) -> Result<String>;
    fn recover(&self) -> Result<bool>;
    fn rollback(&self) -> Result<String>;
}
