//! Shared lifecycle and turn handling for the Claude subscription bridge.

mod destination;
mod early_tools;
mod history;
mod host;
mod images;
mod interactive;
mod interactive_ready;
mod launch;
mod limits;
mod messages;
mod native;
mod parked_tools;
mod print;
mod probe;
mod records;
mod reply;
mod runs;
mod screen;
mod sessions;
mod tool_channel;
mod tool_child;
mod tool_history;
mod tool_ids;
mod tool_round;
mod tool_wire;
mod transcript;
mod turns;
mod written;
#[cfg(windows)]
mod wsl;

pub(crate) use host::Attempt;
pub use host::{ChildProxy, Host, Invocation, Mode, Proxy, StartError, endpoint};
#[doc(hidden)]
pub use native::NativeHost;
#[doc(hidden)]
pub use tool_child::claude_tool_child;
pub(crate) use tool_ids::tool_result_ids;
