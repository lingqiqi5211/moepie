//! Private stdio contract with one Bun plugin host. See docs/subsystems/plugin-host-coverage.md.
#![doc(hidden)]

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub mod bun;
mod credentials;
pub use credentials::{Change as AuthChange, Kind as AuthKind, Status as AuthStatus};
pub mod environment;
mod host;
pub mod listed;
pub mod loads;
mod pipes;
pub mod projection;
pub mod rpc;
mod startup;
pub mod store;
pub use host::{Failure, Host, Launch, Limits, Snapshot};
pub use pipes::{Logger, diagnostic, receive_frame};

pub const MAX_LINE_BYTES: usize = 32 << 20;
pub const INIT_TIMEOUT: Duration = Duration::from_secs(120);
pub const PLUGIN_TIMEOUT: Duration = Duration::from_secs(20);
pub const OPTIONS_TIMEOUT: Duration = Duration::from_secs(2);
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
pub const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);
pub const RENEWAL_TIMEOUT: Duration = Duration::from_secs(15);
pub const RETIRE_TIMEOUT: Duration = Duration::from_secs(600);
pub const MAX_CRASHES: usize = 3;
pub const MAX_LOG_LINE: usize = 4 << 20;
pub const MAX_REASON: usize = 2048;

pub type Id = NonZeroU32;
pub type Config = Map<String, Value>;
pub type ProviderOptions = BTreeMap<String, BTreeMap<String, bool>>;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub enum Version {
    #[serde(rename = "1")]
    V1,
}

// Options and configuration can contain credentials. Do not derive Debug on payloads.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plugin {
    pub spec: String,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Config>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Init {
    pub plugins: Vec<Plugin>,
    pub directory: String,
    pub config: Config,
    pub prefer: BTreeMap<String, String>,
    pub provider_options: ProviderOptions,
    pub serial: bool,
    pub heavy_mb: u32,
    /// Process environment only. A listener move requires a new host, even
    /// for a plugin that captured the address at module import time.
    #[serde(skip)]
    pub gateway: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Import,
    Config,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum PiIncompatibility {
    #[serde(rename = "pi-zcode@0.1.4")]
    ZcodeSharedFile,
    #[serde(rename = "@rahularya01/pi-cursor@1.4.39")]
    CursorSharedFile,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Outcome {
    pub spec: String,
    pub provides: Vec<String>,
    pub ok: bool,
    pub reason: Option<String>,
    #[serde(
        rename = "piIncompatibility",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub pi_incompatibility: Option<PiIncompatibility>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "camelCase", deny_unknown_fields)]
pub enum ToHost {
    AuthReserved {
        v: Version,
        id: Id,
        ticket: Id,
        granted: bool,
    },
    AuthResult {
        v: Version,
        id: Id,
        serial: Id,
        status: AuthStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        previous: Option<rpc::AuthVersion>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<rpc::AuthVersion>,
    },
    Prompt {
        v: Version,
        id: Id,
        params: rpc::login::Form,
    },
    Validate {
        v: Version,
        id: Id,
        params: rpc::login::Form,
        field: String,
        value: String,
    },
    Authorize {
        v: Version,
        id: Id,
        params: rpc::login::Form,
    },
    ApiKey {
        v: Version,
        id: Id,
        params: rpc::login::Form,
        key: String,
    },
    Callback {
        v: Version,
        id: Id,
        handle: String,
        reply: rpc::login::Callback,
    },
    CommitLogin {
        v: Version,
        id: Id,
        handle: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        guard: Option<rpc::login::WriteGuard>,
    },
    CancelLogin {
        v: Version,
        id: Id,
        handle: String,
    },
    SignOut {
        v: Version,
        id: Id,
        params: rpc::Target,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        guard: Option<rpc::login::WriteGuard>,
    },
    RetireLogins {
        v: Version,
        id: Id,
    },
    Providers {
        v: Version,
        id: Id,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        proxies: rpc::Proxies,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bindings: Option<rpc::Proxies>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        global: Option<rpc::ProxyPolicy>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        inventory: bool,
    },
    Usage {
        v: Version,
        id: Id,
        params: rpc::Target,
    },
    Checkin {
        v: Version,
        id: Id,
        params: rpc::Target,
    },
    LegacyCheckin {
        v: Version,
        id: Id,
        params: rpc::Target,
        tag: String,
    },
    Fetch {
        v: Version,
        id: Id,
        params: Box<rpc::Fetch>,
        window: usize,
        #[serde(rename = "bodyBytes", skip_serializing_if = "Option::is_none")]
        body_bytes: Option<usize>,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
    },
    Upload {
        v: Version,
        id: Id,
        offset: usize,
        data: String,
    },
    Credit {
        v: Version,
        id: Id,
        n: usize,
    },
    Init {
        v: Version,
        id: Id,
        params: Init,
    },
    Expire {
        v: Version,
        id: Id,
        index: usize,
        phase: Phase,
    },
    Ping {
        v: Version,
        id: Id,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    AuthBusy,
    AuthLegacy,
    AuthUnsupported,
    AuthUnknown,
    Unsupported,
    AccountChanged,
    InvalidRequest,
    Proxy,
    Refused,
    Interrupted,
    InvalidState,
    LoadFailed,
    ConfigFailed,
    Cancelled,
    Internal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SignIn {
    Expired,
    Kept,
    Renewed,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
pub enum FromHost {
    SaveAuth {
        v: Version,
        id: Id,
        serial: Id,
        kind: AuthKind,
        change: Box<AuthChange>,
        before: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ticket: Option<Id>,
    },
    CancelAuth {
        v: Version,
        id: Id,
        serial: Id,
    },
    ReserveAuth {
        v: Version,
        id: Id,
        ticket: Id,
        key: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<String>,
    },
    ReleaseAuth {
        v: Version,
        id: Id,
        ticket: Id,
    },
    Prompt {
        v: Version,
        id: Id,
        question: Option<rpc::login::Question>,
    },
    Validated {
        v: Version,
        id: Id,
        valid: bool,
    },
    Challenge {
        v: Version,
        id: Id,
        handle: String,
        method: rpc::login::Method,
        url: String,
        opened: bool,
        paste: bool,
        expires: u64,
        instructions: String,
    },
    Prepared {
        v: Version,
        id: Id,
        handle: String,
        account: String,
    },
    Saved {
        v: Version,
        id: Id,
        account: String,
    },
    Ack {
        v: Version,
        id: Id,
    },
    Auth {
        v: Version,
        provider: String,
        account: String,
        binding: String,
    },
    SignIn {
        v: Version,
        provider: String,
        account: String,
        binding: String,
        said: SignIn,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proof: Option<rpc::SignInProof>,
    },
    Providers {
        v: Version,
        id: Id,
        providers: Vec<rpc::Provider>,
    },
    Usage {
        v: Version,
        id: Id,
        reading: Box<rpc::Reading>,
    },
    Checkin {
        v: Version,
        id: Id,
        reward: rpc::Reward,
    },
    LegacyCheckin {
        v: Version,
        id: Id,
        reward: rpc::LegacyReward,
    },
    Received {
        v: Version,
        id: Id,
        #[serde(rename = "nextOffset")]
        next_offset: usize,
    },
    Head {
        v: Version,
        id: Id,
        status: u16,
        headers: BTreeMap<String, String>,
        #[serde(rename = "signIn", skip_serializing_if = "Option::is_none")]
        sign_in: Option<SignIn>,
        #[serde(rename = "shapeRefused", default)]
        shape_refused: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proof: Option<rpc::SignInProof>,
    },
    Chunk {
        v: Version,
        id: Id,
        data: String,
    },
    End {
        v: Version,
        id: Id,
    },
    Initialized {
        v: Version,
        id: Id,
        plugins: Vec<Outcome>,
    },
    Progress {
        v: Version,
        id: Id,
        index: usize,
        phase: Phase,
        done: bool,
    },
    Pong {
        v: Version,
        id: Id,
    },
    Renewing {
        v: Version,
        count: u32,
    },
    Heavy {
        v: Version,
        count: u32,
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
        reason: Option<String>,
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
