//! Shared lifecycle and turn handling for the Claude subscription bridge.

mod host;
mod interactive;
mod launch;
mod limits;
mod native;
mod records;
mod reply;
mod runs;
mod screen;
#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge.rs"]
mod tests;
mod transcript;

pub(crate) use host::Attempt;
pub use host::{ChildProxy, Host, Invocation, Mode, Proxy, StartError, endpoint};
#[doc(hidden)]
pub use native::NativeHost;
