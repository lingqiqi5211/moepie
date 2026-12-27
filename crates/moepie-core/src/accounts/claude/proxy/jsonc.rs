//! Offset-preserving edits for the three managed members of Claude Code's
//! settings.env. Validate the whole document with serde before and after.
use super::Error;
use serde::Deserialize;
use serde_json::{Value, value::RawValue};
use std::{
    collections::{BTreeMap, HashSet},
    ops::Range,
};

type Result<T> = std::result::Result<T, Error>;

// Blank comments and trailing commas in a copy only. The same byte offsets
// then address the user's input, including CRLFs, UTF-8 and escaped strings.
fn clean(raw: &[u8]) -> Result<(Vec<u8>, BTreeMap<usize, usize>)> {
    std::str::from_utf8(raw).map_err(|_| Error::InvalidData)?;
    let mut bytes = raw.to_vec();
    if bytes.starts_with(b"\xef\xbb\xbf") {
        bytes[..3].fill(b' ');
    }
    let mut i = 0;
    let mut comma = None;
    let mut trailing = BTreeMap::new();
    while i < bytes.len() {
        let start = i;
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i += 2;
                while i < bytes.len() && !matches!(bytes[i], b'\r' | b'\n') {
                    i += 1;
                }
                bytes[start..i].fill(b' ');
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                let end = bytes[i..]
                    .windows(2)
                    .position(|v| v == b"*/")
                    .ok_or(Error::InvalidData)?;
                i += end + 2;
                bytes[start..i].fill(b' ');
            }
            b'"' => {
                comma = None;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            b',' => {
                comma = Some(i);
                i += 1;
            }
            b'}' | b']' => {
                if let Some(at) = comma.take() {
                    if matches!(bytes[..at].trim_ascii_end().last(), Some(b'{' | b'[')) {
                        return Err(Error::InvalidData);
                    }
                    bytes[at] = b' ';
                    trailing.insert(i, at);
                }
                i += 1;
            }
            b' ' | b'\n' | b'\r' | b'\t' => i += 1,
            _ => {
                comma = None;
                i += 1;
            }
        }
    }
    serde_json::from_slice::<Value>(&bytes).map_err(|_| Error::InvalidData)?;
    Ok((bytes, trailing))
}

struct Member {
    key: String,
    name: Range<usize>,
    colon: usize,
    value: Range<usize>,
    comma: Option<usize>,
}

fn skip(bytes: &[u8], at: usize) -> usize {
    bytes.len() - bytes[at..].trim_ascii_start().len()
}

fn token<'a, T: Deserialize<'a>>(bytes: &'a [u8], at: usize) -> Result<(T, usize)> {
    let mut stream = serde_json::Deserializer::from_slice(&bytes[at..]).into_iter::<T>();
    let value = stream
        .next()
        .ok_or(Error::InvalidData)?
        .map_err(|_| Error::InvalidData)?;
    Ok((value, at + stream.byte_offset()))
}

fn members(bytes: &[u8], trailing: &BTreeMap<usize, usize>, start: usize) -> Result<Vec<Member>> {
    if bytes.get(start) != Some(&b'{') {
        return Err(Error::InvalidData);
    }
    let mut at = skip(bytes, start + 1);
    let mut seen = HashSet::new();
    let mut fields = Vec::new();
    while bytes.get(at) != Some(&b'}') {
        let (key, end) = token::<String>(bytes, at)?;
        if !seen.insert(key.clone()) {
            return Err(Error::InvalidData);
        }
        let colon = skip(bytes, end);
        let v = skip(bytes, colon + 1);
        let (_, next) = token::<&RawValue>(bytes, v)?;
        let after = skip(bytes, next);
        let comma = if bytes.get(after) == Some(&b',') {
            Some(after)
        } else {
            trailing.get(&after).copied()
        };
        fields.push(Member {
            key,
            name: at..end,
            colon,
            value: v..next,
            comma,
        });
        at = if bytes[after] == b',' {
            skip(bytes, after + 1)
        } else {
            after
        };
    }
    Ok(fields)
}

pub(super) fn ownership(raw: &[u8]) -> Result<super::Values> {
    let values = serde_json::from_slice(raw).map_err(|_| Error::InvalidData)?;
    // serde maps ordinarily keep the last duplicate. Ambiguous ownership
    // must not authorize a deletion, even if the final value matches.
    members(raw, &BTreeMap::new(), skip(raw, 0))?;
    Ok(values)
}

pub(super) fn patch(
    raw: &[u8],
    plan: impl FnOnce(&BTreeMap<String, Value>) -> Result<BTreeMap<String, Option<String>>>,
) -> Result<Vec<u8>> {
    let (bytes, trailing) = clean(raw)?;
    let start = skip(&bytes, 0);
    let root = members(&bytes, &trailing, start)?;
    let env = root.iter().find(|f| f.key == "env");
    let entries = match env {
        Some(field) => members(&bytes, &trailing, field.value.start)?,
        None => Vec::new(),
    };
    let mut values = BTreeMap::new();
    for field in &entries {
        let value =
            serde_json::from_slice(&bytes[field.value.clone()]).map_err(|_| Error::InvalidData)?;
        values.insert(field.key.clone(), value);
    }
    let mut changes = plan(&values)?;
    let mut edits: Vec<(Range<usize>, Vec<u8>)> = Vec::new();
    let mut kept = 0;
    for field in entries.iter().rev() {
        let change = changes.remove(&field.key);
        let remove = matches!(change, Some(None));
        if let Some(i) = field.comma
            && (remove || kept == 0 && bytes[i] == b',')
        {
            edits.push((i..i + 1, vec![]));
        }
        if remove {
            for range in [
                field.name.clone(),
                field.colon..field.colon + 1,
                field.value.clone(),
            ] {
                edits.push((range, vec![]));
            }
        } else {
            if let Some(Some(value)) = change {
                edits.push((
                    field.value.clone(),
                    serde_json::to_vec(&value).map_err(|_| Error::InvalidData)?,
                ));
            }
            kept += 1;
        }
    }
    if !changes.is_empty() {
        let mut text = serde_json::to_string(&changes).map_err(|_| Error::InvalidData)?;
        let at = if let Some(env) = env {
            text = text[1..text.len() - 1].to_owned();
            if kept > 0 {
                text.push(',');
            }
            env.value.start + 1
        } else {
            text = format!("\"env\":{text}");
            if !root.is_empty() {
                text.push(',');
            }
            start + 1
        };
        edits.push((at..at, text.into_bytes()));
    }
    edits.sort_by_key(|(range, _)| std::cmp::Reverse((range.start, range.end)));
    let mut output = raw.to_vec();
    for (range, value) in edits {
        output.splice(range, value);
    }
    clean(&output)?;
    Ok(output)
}
