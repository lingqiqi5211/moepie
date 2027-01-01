//! Server assembly shared by the CLI and future desktop shell. The gateway
//! listener serves only data-plane routes. No management methods are mounted.

pub mod assembly;
mod checkins;
mod gateway;
#[doc(hidden)]
pub mod handover;
#[doc(hidden)]
pub mod listen;
#[doc(hidden)]
pub mod live;
pub mod management;
mod openapi;
#[doc(hidden)]
pub mod outbound;
mod plugins;
#[doc(hidden)]
pub mod refresh;
#[doc(hidden)]
pub mod serve;
#[doc(hidden)]
pub mod signin;
#[doc(hidden)]
pub mod tls;
#[doc(hidden)]
pub mod wsl;

pub use gateway::{GoogleReading, Running, google_usage};
#[doc(hidden)]
pub use moepie_gateway::claude_bridge::claude_tool_child;
pub use openapi::{openapi, openapi_json};
#[doc(hidden)]
pub use plugins::{
    Login as PluginLogin, LoginError as PluginLoginError, LoginPage as PluginLoginPage,
    LoginTarget as PluginLoginTarget,
};
pub use serve::{DEFAULT_ADDR, healthcheck, local_addr, serve};

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/private/home.rs"]
mod test_home;
