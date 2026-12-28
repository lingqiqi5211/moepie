//! The legacy client-shapes.json is shared by the listener and management CLI.
use crate::fs_store::{Access, FileLock, write_atomic};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    path::Path,
    time::Duration,
};

const FILE: &str = "client-shapes.json";
const CLIENT: &str = "claude-code";
const MAX_FILE: usize = 128 * 1024;
const HEADERS: [(&str, &str); 4] = [
    ("user-agent", "User-Agent"),
    ("x-app", "X-App"),
    ("x-stainless-lang", "X-Stainless-Lang"),
    ("x-stainless-package-version", "X-Stainless-Package-Version"),
];
type Shape = BTreeMap<String, Vec<String>>;
type Shapes = BTreeMap<String, Shape>;

fn version(value: &str) -> bool {
    value.len() <= 24
        && value.split('.').all(|field| {
            !field.is_empty() && field.len() <= 6 && field.bytes().all(|b| b.is_ascii_digit())
        })
}

fn approved(name: &str, value: &str) -> bool {
    match name {
        "user-agent" => value
            .strip_prefix("claude-cli/")
            .is_some_and(|value| version(value.strip_suffix(" (external, cli)").unwrap_or(value))),
        "x-app" => value == "cli",
        "x-stainless-lang" => value == "js",
        "x-stainless-package-version" => version(value),
        _ => false,
    }
}

/// Only invariant client features may leave the gateway or be reused from disk.
pub fn filter(headers: &HeaderMap) -> Option<HeaderMap> {
    let mut shape = HeaderMap::new();
    for (name, _) in HEADERS {
        let mut values = headers.get_all(name).iter();
        if let Some(value) = values.next()
            && values.next().is_none()
            && value.to_str().is_ok_and(|v| approved(name, v))
        {
            shape.insert(HeaderName::from_static(name), value.clone());
        }
    }
    shape.contains_key("user-agent").then_some(shape)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid client shapes file")
}

fn read(root: &Path) -> io::Result<Shapes> {
    let file = match File::open(root.join(FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Shapes::new()),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_FILE {
        return Err(invalid());
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

pub fn load_claude(root: &Path) -> io::Result<Option<HeaderMap>> {
    let mut shapes = read(root)?;
    let Some(shape) = shapes.remove(CLIENT) else {
        return Ok(None);
    };
    let mut headers = HeaderMap::new();
    for (name, values) in shape {
        let Some((name, _)) = HEADERS
            .into_iter()
            .find(|(known, _)| name.eq_ignore_ascii_case(known))
        else {
            continue;
        };
        // Duplicate spellings or arrays of multiple values are ambiguous.
        if headers.contains_key(name) || values.len() != 1 {
            return Ok(None);
        }
        if let Ok(value) = HeaderValue::from_str(&values[0]) {
            headers.insert(HeaderName::from_static(name), value);
        }
    }
    Ok(filter(&headers))
}

pub fn save_claude(root: &Path, headers: &HeaderMap) -> io::Result<()> {
    let Some(headers) = filter(headers) else {
        return Ok(());
    };
    let shape: Shape = HEADERS
        .into_iter()
        .filter_map(|(name, canonical)| {
            let value = headers.get(name)?.to_str().ok()?;
            Some((canonical.to_owned(), vec![value.to_owned()]))
        })
        .collect();
    let guard = FileLock::take(&root.join("client-shapes.json.lock"), Duration::ZERO)?;
    if !guard.cross_process() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let mut shapes = read(root)?;
    if shapes.get(CLIENT) == Some(&shape) {
        return Ok(());
    }
    shapes.insert(CLIENT.to_owned(), shape);
    let bytes = serde_json::to_vec_pretty(&shapes).map_err(|_| invalid())?;
    if bytes.len() > MAX_FILE {
        return Err(invalid());
    }
    write_atomic(&root.join(FILE), &bytes, Access::Private)
}
