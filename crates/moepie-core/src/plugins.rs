//! Private stdio contract with one Bun plugin host. See docs/subsystems/plugin-host-coverage.md.
#![doc(hidden)]

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const MAX_LINE_BYTES: usize = 32 << 20;
pub const INIT_TIMEOUT: Duration = Duration::from_secs(20);
pub const CONFIG_TIMEOUT: Duration = Duration::from_secs(20);
pub const CONFIG_BATCH_TIMEOUT: Duration = Duration::from_secs(40);
pub const OPTIONS_TIMEOUT: Duration = Duration::from_secs(2);
pub const ABORT_GRACE: Duration = Duration::from_millis(250);
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

pub type Id = NonZeroU32;
pub type Config = Map<String, Value>;
pub type ProviderOptions = BTreeMap<String, BTreeMap<String, bool>>;

#[derive(Serialize, Deserialize)]
pub enum Version {
    #[serde(rename = "1")]
    V1,
}

// Options and configuration can contain credentials. Do not derive Debug on payloads.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Init {
    pub spec: String,
    pub target: String,
    pub directory: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Config>,
    pub provider_options: ProviderOptions,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "camelCase", deny_unknown_fields)]
pub enum ToHost {
    Init {
        v: Version,
        id: Id,
        params: Init,
    },
    Configure {
        v: Version,
        id: Id,
        config: Config,
    },
    SetProviderOptions {
        v: Version,
        id: Id,
        options: ProviderOptions,
    },
    /// One-way. The ID belongs to the call being cancelled.
    Abort {
        v: Version,
        id: Id,
    },
    Shutdown {
        v: Version,
        id: Id,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidState,
    LoadFailed,
    ConfigFailed,
    Cancelled,
    Internal,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum FromHost {
    Initialized {
        v: Version,
        id: Id,
        provides: Vec<String>,
        #[serde(rename = "hasConfig")]
        has_config: bool,
    },
    Configured {
        v: Version,
        id: Id,
        config: Config,
    },
    OptionsSet {
        v: Version,
        id: Id,
    },
    Stopped {
        v: Version,
        id: Id,
    },
    Error {
        v: Version,
        id: Id,
        code: ErrorCode,
    },
    /// Unsolicited model load readings, unrelated to the lifecycle of an RPC.
    Load {
        v: Version,
        provider: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        account: Option<String>,
        loads: BTreeMap<String, f64>,
    },
}
