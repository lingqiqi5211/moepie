//! Shared lifecycle and turn handling for the Claude subscription bridge.

mod host;
#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge.rs"]
mod tests;

pub(crate) use host::Attempt;
pub use host::{ChildProxy, Host, Invocation, Mode, Proxy, StartError, endpoint};
