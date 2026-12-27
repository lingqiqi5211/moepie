//! Private sign-in inputs shared by the interactive and gateway hosts.
mod commit;
pub mod proxy;
pub use commit::{Connection, Receipt, Ticket, Warning};

/// Deliberately has no Debug, Display or serialization implementation.
pub struct Secret(pub Vec<u8>);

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
