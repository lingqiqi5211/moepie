//! Private sign-in inputs shared by the interactive and gateway hosts.
mod commit;
pub mod proxy;
pub use commit::{Connection, Naming, Receipt, Ticket, Warning, Workspace};

/// Deliberately has no Debug, Display or serialization implementation.
pub struct Secret(pub Vec<u8>);

/// Opaque revision of the credential that triggered this operation.
#[derive(Clone, Eq, PartialEq, Hash)]
pub struct Observed {
    pub seat: String,
    mark: [u8; 32],
}
impl Observed {
    pub fn new(seat: String, credential: &[u8]) -> Result<Self, Error> {
        use sha2::{Digest, Sha256};
        if seat.trim().is_empty() || credential.is_empty() {
            return Err(Error::Conflict);
        }
        Ok(Self {
            seat,
            mark: Sha256::digest(credential).into(),
        })
    }
}

/// Cross-process exclusion for rotations only. Never substitute the login
/// writer lock or proceed without an OS lock on unsupported filesystems.
pub fn rotation_lock(
    root: &std::path::Path,
    wait: std::time::Duration,
) -> Result<crate::fs_store::FileLock, Error> {
    let guard = crate::fs_store::FileLock::take(&root.join("logins.json.renew.lock"), wait)
        .map_err(|_| Error::Busy)?;
    guard.cross_process().then_some(guard).ok_or(Error::Busy)
}

pub fn nonce() -> Result<String, Error> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| Error::Unavailable)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// Every error can be reported without identifying a user, address or credential.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("invalid or ambiguous account proxy")]
    Proxy,
    #[error("provider changed, reload and start again")]
    Revision,
    #[error("account changed, reload and start again")]
    Conflict,
    #[error("account storage unavailable")]
    Storage,
    #[error("login not found")]
    Missing,
    #[error("invalid sign-in callback")]
    Callback,
    #[error("sign-in canceled")]
    Canceled,
    #[error("sign-in expired")]
    Expired,
    #[error("request timed out")]
    Timeout,
    #[error("vendor request failed")]
    Network,
    #[error("sign-in refused")]
    Refused,
    #[error("sign-in unavailable")]
    Unavailable,
    #[error("device sign-in unavailable, use browser sign-in")]
    DeviceUnavailable,
    #[error("Upgrade the Antigravity CLI to 1.5.30 or later before signing in.")]
    AntigravityUpgrade,
    #[error(
        "Claude Code only provided a short link without a verifiable state. Run `claude auth login` in a terminal on this machine."
    )]
    ClaudeShortLink,
    #[error("account storage changed, private recovery copy retained")]
    Recovery,
    #[error("plugin credentials are busy, changes were not saved. Please try again")]
    AuthBusy,
    #[error("quit the previous Moepie version before saving plugin sign-ins")]
    AuthLegacy,
    #[error("plugin sign-ins require a file system with cross-process locking")]
    AuthUnsupported,
    #[error("too many pending operations")]
    Busy,
}

impl From<crate::accounts::Error> for Error {
    fn from(e: crate::accounts::Error) -> Self {
        use crate::accounts::Error as Account;
        match e {
            Account::Conflict | Account::NotFound => Self::Conflict,
            Account::Lock => Self::Busy,
            _ => Self::Storage,
        }
    }
}
