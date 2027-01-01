//! Private, one-run control records between a Windows host and its Linux CLI.
//! Terminal bytes and Print stdout use a separate pipe from these records.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

pub const ACTION: &str = "--claude-wsl-supervisor";
pub const VERSION: &str = concat!("moepie-claude-wsl/5@", env!("CARGO_PKG_VERSION"));
/// After the initial Print line and optional corrective line, close child input.
pub const PRINT_FINISHED: u8 = 0;
pub const MAX_PRINT_CORRECTION: usize = 4096;
pub const MAX_COMPANION: u64 = 256 * 1024 * 1024;
pub const COMPANION_AMD64: u8 = 62;
pub const COMPANION_ARM64: u8 = 183;

pub fn snapshot_dir(nonce: &str) -> String {
    format!("/tmp/moepie-claude-{nonce}")
}

pub fn companion_elf(header: &[u8; 20], machine: u8) -> bool {
    header[..7] == [127, b'E', b'L', b'F', 2, 1, 1]
        && matches!(header[16], 2 | 3)
        && header[17..20] == [0, machine, 0]
}

pub const MAX_RECORD: usize = 4 * 1024 * 1024;
pub fn owner_file(nonce: &str) -> String {
    format!(".moepie-guest-owner-{nonce}")
}

pub const LOCK_DIR: &str = ".moepie-claude-locks";
pub const FENCE_FILE: &str = "guest-reply.json";

pub fn stopped_file(nonce: &str) -> String {
    format!("guest-stopped-{nonce}")
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fence {
    pub nonce: String,
    pub armed: bool,
}

pub fn guest_env(key: &str) -> bool {
    matches!(
        key,
        "ENABLE_CLAUDEAI_MCP_SERVERS"
            | "CLAUDE_CODE_DISABLE_AUTO_MEMORY"
            | "DISABLE_TELEMETRY"
            | "DISABLE_ERROR_REPORTING"
            | "DISABLE_AUTOUPDATER"
            | "CLAUDE_CODE_OAUTH_TOKEN"
            | "HTTP_PROXY"
            | "HTTPS_PROXY"
            | "http_proxy"
            | "https_proxy"
            | "NO_PROXY"
            | super::CLAUDE_TOOL_CHANNEL_ENV
    )
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    pub version: String,
    pub nonce: String,
    pub uid: u32,
    pub architecture: String,
    pub generation: Generation,
    pub helper: String,
    pub program: String,
}

#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Generation {
    pub boot_id: String,
    pub pid_namespace: u64,
}

impl Generation {
    pub fn valid(&self) -> bool {
        self.pid_namespace != 0
            && self.boot_id.len() == 36
            && self.boot_id.bytes().enumerate().all(|(i, byte)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    byte == b'-'
                } else {
                    byte.is_ascii_hexdigit()
                }
            })
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Locations {
    pub work: String,
    pub config: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Locate {
    pub paths: Locations,
    pub probe: Loopback,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Loopback {
    pub port: u16,
    pub challenge: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mapped {
    pub guest: Locations,
    pub host: Locations,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Launch {
    pub interactive: bool,
    pub arguments: Vec<String>,
    pub environment: Vec<(String, String)>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stopped {
    pub nonce: String,
    pub code: u8,
}

pub fn valid_nonce(nonce: &str) -> bool {
    nonce.len() == 43
        && nonce
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Native defaults permit discovery when no valid legacy setting disabled it.
pub fn settings_allow_wsl(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    struct Settings {
        #[serde(rename = "noWSLAgents", default)]
        no_wsl_agents: bool,
    }
    bytes.trim_ascii_start().starts_with(b"{")
        && serde_json::from_slice::<Settings>(bytes).is_ok_and(|s| !s.no_wsl_agents)
}

/// wsl.exe has produced both UTF-8 and UTF-16LE for the quiet lists.
pub fn distros(bytes: &[u8]) -> Option<Vec<String>> {
    let text = if bytes.starts_with(&[255, 254]) || bytes.contains(&0) {
        let bytes = bytes.strip_prefix(&[255, 254]).unwrap_or(bytes);
        let (words, trailing) = bytes.as_chunks::<2>();
        if !trailing.is_empty() {
            return None;
        }
        String::from_utf16(
            &words
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        )
        .ok()?
    } else {
        str::from_utf8(bytes.strip_prefix(&[239, 187, 191]).unwrap_or(bytes))
            .ok()?
            .to_owned()
    };
    let mut names = Vec::new();
    for name in text.lines().map(str::trim).filter(|name| !name.is_empty()) {
        if name.starts_with('-')
            || name.len() > 256
            || name.chars().any(char::is_control)
            || names
                .iter()
                .any(|prior: &String| prior.eq_ignore_ascii_case(name))
        {
            return None;
        }
        names.push(name.to_owned());
    }
    Some(names)
}

pub fn usable_distro(name: &str) -> bool {
    const DOCKER: &str = "docker-desktop";
    !name
        .get(..DOCKER.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(DOCKER))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BootstrapMiss {
    NoClaude,
    NoHelper,
}

impl BootstrapMiss {
    /// Only consulted if the control pipe closed without a single frame byte.
    pub fn from_exit(code: Option<i32>) -> Option<Self> {
        match code {
            Some(42) => Some(Self::NoClaude),
            Some(43) => Some(Self::NoHelper),
            _ => None,
        }
    }
}

pub fn prefer_default(names: &mut [String], default: Option<&str>) {
    if let Some(index) = names.iter().position(|name| Some(name.as_str()) == default) {
        names.swap(0, index);
    }
}

pub fn encode(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut frame = vec![0; 4];
    serde_json::to_writer(&mut frame, value).map_err(io::Error::other)?;
    let len = frame.len() - 4;
    if len > MAX_RECORD {
        return Err(io::ErrorKind::InvalidData.into());
    }
    frame[..4].copy_from_slice(&(len as u32).to_le_bytes());
    Ok(frame)
}

pub fn read<T: serde::de::DeserializeOwned>(input: &mut impl Read) -> io::Result<T> {
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > MAX_RECORD {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|_| io::ErrorKind::InvalidData.into())
}

pub fn write(output: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    output.write_all(&encode(value)?)?;
    output.flush()
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/wsl_wire.rs"]
mod tests;
