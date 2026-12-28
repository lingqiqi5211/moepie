//! Framed stdio-helper traffic. This endpoint has no HTTP or URL handling.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{io, time::Duration};

pub(super) const HELPER: &str = "--claude-tool-child";
pub(super) use moepie_core::proc::CLAUDE_TOOL_CHANNEL_ENV as CHANNEL;
pub(super) const MAX_FRAME: usize = 1024 * 1024;
pub(super) const MAX_CALLS: usize = 32;
pub(super) const MAX_ACTIVE: usize = 8;
pub(super) const HANDSHAKE: Duration = Duration::from_secs(3);
pub(super) const WAIT: Duration = Duration::from_secs(90);
pub(super) const PROOF: &[u8] = b"moepie claude tool child";

#[derive(Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(super) enum Request {
    List,
    Listed,
    Call {
        id: Option<String>,
        name: String,
        arguments: Value,
    },
}

pub(super) fn length(bytes: [u8; 4]) -> io::Result<usize> {
    let len = u32::from_be_bytes(bytes) as usize;
    if !(1..=MAX_FRAME).contains(&len) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(len)
}

pub(super) fn frame(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut bytes = vec![0; 4];
    serde_json::to_writer(&mut bytes, value)?;
    let header = u32::try_from(bytes.len() - 4)
        .map_err(|_| io::ErrorKind::InvalidData)?
        .to_be_bytes();
    length(header)?;
    bytes[..4].copy_from_slice(&header);
    Ok(bytes)
}

pub(super) fn decode(bytes: &[u8]) -> io::Result<[u8; 32]> {
    if bytes.len() != 64 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut tag = [0; 32];
    for (out, pair) in tag.iter_mut().zip(bytes.as_chunks::<2>().0) {
        let pair = std::str::from_utf8(pair).map_err(|_| io::ErrorKind::InvalidInput)?;
        *out = u8::from_str_radix(pair, 16).map_err(|_| io::ErrorKind::InvalidInput)?;
    }
    Ok(tag)
}
