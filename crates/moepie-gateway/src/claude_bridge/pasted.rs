//! The interactive editor may collapse pastes and move images to the end of
//! the user row. Compare against the ordered input, never against screen text.
use super::{Row, same_prompt, valid_id};
use crate::claude_bridge::images::Paste;
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader};
use serde_json::Value;
use std::io::Cursor;

/// Consume exactly one text paste. Claude Code 2.1.358 brackets a collapsed
/// paste with the same four-digit tag at each end. Do not strip tags from
/// caller text, or accept an arbitrary substring inside a larger message.
fn wrapped<'a>(input: &'a str, expected: &str, last: bool) -> Option<&'a str> {
    let input = input.strip_prefix("\n\n<pasted_content id=\"")?;
    let (id, body) = input.split_once("\">\n")?;
    if id.len() != 4 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let body = body.strip_prefix(expected)?;
    let body = if expected.ends_with('\n') {
        body
    } else {
        body.strip_prefix('\n')?
    };
    let body = body.strip_prefix(&format!("</pasted_content id=\"{id}\">\n"))?;
    if last {
        Some(body)
    } else {
        body.strip_prefix('\n')
    }
}

fn text_matches(mut actual: &str, parts: &[Value], numbers: &[usize]) -> bool {
    let mut ids = numbers.iter();
    let mut after_image = false;
    for (i, part) in parts.iter().enumerate() {
        let last = i + 1 == parts.len();
        if let Some(text) = part["text"].as_str() {
            let spaced = if after_image {
                actual.strip_prefix(' ')
            } else {
                Some(actual)
            };
            let plain = if text.starts_with(char::is_whitespace) {
                Some(actual)
            } else {
                spaced
            };
            let Some(rest) = plain
                .and_then(|s| s.strip_prefix(text))
                .or_else(|| spaced.and_then(|s| wrapped(s, text, last)))
            else {
                return false;
            };
            actual = rest;
            after_image = false;
        } else {
            let Some(id) = ids.next() else { return false };
            let space = if after_image { " " } else { "" };
            let Some(rest) = actual.strip_prefix(&format!("{space}[Image #{id}]")) else {
                return false;
            };
            actual = rest;
            after_image = true;
        }
    }
    actual.is_empty() && ids.next().is_none()
}

// No WebP decoder is linked. Read only the canvas in the first RIFF chunk
// (WebP container spec, VP8L section 2, RFC 6386 section 9.1).
fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let header = bytes.get(..20)?;
    let size = u32::from_le_bytes(header[4..8].try_into().ok()?) as usize;
    if &header[..4] != b"RIFF" || &header[8..12] != b"WEBP" || size != bytes.len() - 8 {
        return None;
    }
    let len = u32::from_le_bytes(header[16..20].try_into().ok()?) as usize;
    let data = bytes[20..].get(..len)?;
    match &header[12..16] {
        b"VP8 " if data.get(3..6)? == [0x9d, 0x01, 0x2a] && data[0] & 1 == 0 => {
            let [a, b, c, d]: [u8; 4] = data.get(6..10)?.try_into().ok()?;
            Some((
                u32::from(u16::from_le_bytes([a, b]) & 0x3fff),
                u32::from(u16::from_le_bytes([c, d]) & 0x3fff),
            ))
        }
        b"VP8L" if data.first() == Some(&0x2f) => {
            let bits = u32::from_le_bytes(data.get(1..5)?.try_into().ok()?);
            (bits >> 29 == 0).then_some((1 + (bits & 0x3fff), 1 + ((bits >> 14) & 0x3fff)))
        }
        b"VP8X" if len == 10 => {
            let edge = |i: usize| 1 + u32::from_le_bytes([data[i], data[i + 1], data[i + 2], 0]);
            Some((edge(4), edge(7)))
        }
        _ => None,
    }
}

struct ImageHeader {
    format: ImageFormat,
    size: usize,
    dimensions: (u32, u32),
}

fn header(part: &Value) -> Option<ImageHeader> {
    let src = &part["source"];
    if part["type"] != "image" || src["type"] != "base64" {
        return None;
    }
    let mime = src["media_type"].as_str()?;
    crate::claude_bridge::images::extension(mime)?;
    let format = ImageFormat::from_mime_type(mime)?;
    let bytes = STANDARD.decode(src["data"].as_str()?).ok()?;
    let size = bytes.len();
    let (w, h) = if format == ImageFormat::WebP {
        webp_dimensions(&bytes)?
    } else {
        ImageReader::with_format(Cursor::new(bytes), format)
            .into_dimensions()
            .ok()?
    };
    (w != 0 && h != 0).then_some(ImageHeader {
        format,
        size,
        dimensions: (w, h),
    })
}

// Claude Code 2.1.358 on Windows resized the long edge to 2000 and
// recompressed images above 512000 bytes even when their geometry fit.
// A plausible transformation still needs the local source row below.
fn transformed_image(original: &Value, observed: &Value) -> bool {
    let (Some(before), Some(after)) = (header(original), header(observed)) else {
        return false;
    };
    let (w, h) = before.dimensions;
    let (x, y) = after.dimensions;
    if w.max(h) <= 2000 {
        return (w, h) == (x, y)
            && before.size > 512_000
            && after.size < before.size
            && after.format == ImageFormat::Jpeg;
    }
    x.max(y) == 2000
        && (after.format == before.format || after.format == ImageFormat::Jpeg)
        && (u64::from(w) * u64::from(y)).abs_diff(u64::from(h) * u64::from(x))
            <= u64::from(w.max(h))
}

/// A changed image requires the editor's local companion row for the same
/// prompt and the exact, random paths handed to this particular child.
#[derive(Default)]
pub(super) struct Check {
    awaiting_sources: Option<String>,
}

impl Check {
    pub(super) fn user(&mut self, row: &Row, expected: &Value, paste: Option<&Paste>) -> bool {
        self.awaiting_sources = None;
        let Some(message) = &row.message else {
            return false;
        };
        let actual = &message["content"];
        let Some(paste) = paste else {
            return same_prompt(actual, expected);
        };
        let numbers = row.image_paste_ids.as_deref().unwrap_or_default();
        if numbers != paste.numbers || numbers.len() != paste.paths.len() {
            return false;
        }
        if numbers.is_empty() && same_prompt(actual, expected) {
            return true;
        }
        if let Some(text) = expected.as_str() {
            return numbers.is_empty()
                && super::text(actual).is_some_and(|s| wrapped(&s, text, true) == Some(""));
        }
        let (Some(parts), Some(blocks)) = (expected.as_array(), actual.as_array()) else {
            return false;
        };
        if numbers.is_empty()
            || blocks.len() != numbers.len() + 1
            || blocks[0]["type"] != "text"
            || !blocks[0]["text"]
                .as_str()
                .is_some_and(|s| text_matches(s, parts, numbers))
        {
            return false;
        }
        let mut transformed = false;
        let images = parts.iter().filter(|p| p["type"] == "image");
        for (expected, observed) in images.zip(&blocks[1..]) {
            if expected != observed {
                if !transformed_image(expected, observed) {
                    return false;
                }
                transformed = true;
            }
        }
        if transformed {
            self.awaiting_sources = row.prompt_id.clone().filter(|id| valid_id(id));
        }
        !transformed
    }

    pub(super) fn companion(&mut self, row: &Row, paste: Option<&Paste>) -> bool {
        let Some(id) = self.awaiting_sources.as_ref() else {
            return false;
        };
        if !row.is_meta
            || !row.turn_companion
            || row.kind != "user"
            || row.row_source.as_deref() != Some("local")
            || row.prompt_id.as_ref() != Some(id)
        {
            return false;
        }
        self.awaiting_sources = None;
        let (Some(paste), Some(message)) = (paste, &row.message) else {
            return false;
        };
        let Some(sources) = message["content"].as_array() else {
            return false;
        };
        sources.len() == paste.paths.len()
            && sources.iter().zip(&paste.paths).all(|(part, path)| {
                part["type"] == "text" && part["text"] == format!("[Image: source: {path}]")
            })
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_pasted.rs"]
mod tests;
