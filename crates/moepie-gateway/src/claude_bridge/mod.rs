//! Shared lifecycle and turn handling for the Claude subscription bridge.

mod early_tools;
mod history;
mod host;
mod interactive;
mod interactive_ready;
mod launch;
mod limits;
mod native;
mod probe;
mod records;
mod reply;
mod runs;
mod screen;
mod sessions;
mod tool_channel;
mod tool_child;
mod tool_round;
mod tool_wire;
mod transcript;
mod turns;

pub(crate) use history::tool_result_ids;
pub(crate) use host::Attempt;
pub use host::{ChildProxy, Host, Invocation, Mode, Proxy, StartError, endpoint};
#[doc(hidden)]
pub use native::NativeHost;
#[doc(hidden)]
pub use tool_child::claude_tool_child;
