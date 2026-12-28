//! Private, one-run control records between a Windows host and its Linux CLI.
//! Terminal bytes and Print stdout use a separate pipe from these records.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};

pub const ACTION: &str = "--claude-wsl-supervisor";
pub const VERSION: &str = concat!("moepie-claude-wsl/1@", env!("CARGO_PKG_VERSION"));
pub const MAX_RECORD: usize = 4 * 1024 * 1024;
pub const OWNER_FILE: &str = ".moepie-guest-owner";
pub const STOPPED_FILE: &str = ".moepie-guest-stopped";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Ready {
    pub version: String,
    pub nonce: String,
    pub uid: u32,
    pub architecture: String,
    pub helper: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Locations {
    pub work: String,
    pub config: String,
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
        let words = bytes.chunks_exact(2);
        if !words.remainder().is_empty() {
            return None;
        }
        String::from_utf16(
            &words
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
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
