//! Shared lifecycle and turn handling for the Claude subscription bridge.

mod host;
#[cfg(test)]
mod limits;
#[cfg(test)]
mod runs;
#[cfg(test)]
mod turns;

pub(crate) use host::Attempt;
pub use host::{ChildProxy, Host, Invocation, Mode, Proxy, StartError, endpoint};
