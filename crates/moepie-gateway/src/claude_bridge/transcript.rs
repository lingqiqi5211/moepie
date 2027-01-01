use super::{
    images::Paste,
    records::Record,
    reply::{Output, Reply},
};
use moepie_core::logins;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Read},
    path::{Path, PathBuf},
};
use tokio::{fs::File, io::AsyncReadExt};

#[path = "pasted.rs"]
mod pasted;

pub(super) struct Transcript {
    id: String,
    work: PathBuf,
    real_work: PathBuf,
    paths: [PathBuf; 2],
    opened: Option<(PathBuf, File, fs::File)>,
    pending: Vec<u8>,
    verified: bool,
    owned: bool,
    paste: Option<Paste>,
    check: pasted::Check,
    before: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    #[serde(rename = "type")]
    kind: String,
    subtype: Option<String>,
    session_id: String,
    uuid: Option<String>,
    parent_uuid: Option<String>,
    cwd: Option<PathBuf>,
    #[serde(default)]
    is_sidechain: bool,
    #[serde(default)]
    is_meta: bool,
    image_paste_ids: Option<Vec<usize>>,
    prompt_id: Option<String>,
    row_source: Option<String>,
    #[serde(default)]
    turn_companion: bool,
    #[serde(default)]
    is_api_error_message: bool,
    api_error_status: Option<u16>,
    api_error_params: Option<ApiErrorParams>,
    message: Option<Value>,
}

#[derive(Deserialize)]
struct ApiErrorParams {
    rate_limit_info: Option<Value>,
}

impl Transcript {
    pub(super) fn new(config: &Path, work: &Path) -> io::Result<Self> {
        let real_work = config_path(fs::canonicalize(work)?);
        Self::with_paths(config, work, &real_work)
    }

    #[cfg(windows)]
    pub(super) fn for_guest(config: &Path, work: &Path) -> io::Result<Self> {
        Self::with_paths(config, work, work)
    }

    fn with_paths(config: &Path, work: &Path, real_work: &Path) -> io::Result<Self> {
        let id = session_id()?;
        let project = |path: &Path| {
            let name = path
                .to_string_lossy()
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
                .collect::<String>();
            config
                .join("projects")
                .join(name)
                .join(format!("{id}.jsonl"))
        };
        let paths = [project(work), project(real_work)];
        Ok(Self {
            id,
            real_work: real_work.to_owned(),
            work: work.to_owned(),
            paths,
            opened: None,
            pending: Vec::new(),
            verified: false,
            owned: false,
            paste: None,
            check: pasted::Check::default(),
            before: None,
        })
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) fn fork(&mut self, from: &Saved) {
        self.before = Some(from.cut.clone());
    }

    pub(super) fn save(
        &mut self,
        prompt: &Value,
        model: &str,
        matches: impl FnOnce(&[u8]) -> bool,
    ) -> io::Result<Option<Saved>> {
        for path in &self.paths {
            if !plain_file(path)? {
                continue;
            }
            let file = pin(path)?;
            let (bytes, digest) = contents(&file)?;
            let mut reply = Some(Reply::new(model.to_owned(), false));
            let mut matched = false;
            let mut check = pasted::Check::default();
            let mut cut = None;
            for line in bytes.split(|byte| *byte == b'\n') {
                let Ok(row) = serde_json::from_slice::<Row>(line) else {
                    continue;
                };
                if row.session_id != self.id || row.is_sidechain {
                    continue;
                }
                let local = row
                    .cwd
                    .as_ref()
                    .is_some_and(|cwd| cwd == &self.work || cwd == &self.real_work);
                if row.is_meta {
                    if local && check.companion(&row, self.paste.as_ref()) {
                        matched = true;
                    }
                    continue;
                }
                match row.kind.as_str() {
                    "user" => {
                        matched = check.user(&row, prompt, self.paste.as_ref()) && local;
                        if !local {
                            check = pasted::Check::default();
                        }
                        reply = Some(Reply::new(model.to_owned(), false));
                        cut = None;
                    }
                    "assistant" if matched => {
                        let Some(message) = row.message else { continue };
                        cut = row.uuid.filter(|id| valid_id(id));
                        if let Some(current) = &mut reply
                            && current
                                .receive(Record::Assistant {
                                    message,
                                    sidechain: false,
                                })
                                .is_err()
                        {
                            reply = None;
                        }
                    }
                    _ => (),
                }
            }
            if !matched || !plain_file(path)? || !same_transcript(&file, path)? {
                continue;
            }
            let saved = Saved {
                path: path.clone(),
                file: Some(file),
                digest,
                id: self.id.clone(),
                cut: cut.clone().unwrap_or_default(),
            };
            self.opened.take();
            let Some(mut reply) = reply else {
                return Ok(None);
            };
            let Output::Finished(output) = reply.receive(Record::Result {
                subtype: "success".into(),
                is_error: false,
                api_error_status: None,
                result: None,
                errors: Vec::new(),
                structured_output: None,
            })?
            else {
                return Ok(None);
            };
            return Ok((cut.is_some() && matches(&output)).then_some(saved));
        }
        Ok(None)
    }

    pub(super) fn pasted(&mut self, paste: Paste) {
        self.verified = false;
        self.check = pasted::Check::default();
        self.paste = Some(paste);
    }

    pub(super) fn verified(&self) -> bool {
        self.verified
    }

    pub(super) async fn records(&mut self, prompt: &Value) -> io::Result<Vec<Record>> {
        if self.opened.is_none() {
            for path in &self.paths {
                if plain_file(path)? {
                    let pin = fs::File::open(path)?;
                    let reader = File::from_std(pin.try_clone()?);
                    self.opened = Some((path.clone(), reader, pin));
                    break;
                }
            }
        }
        let mut bytes = [0; 8192];
        // An inline image can span hundreds of reads. Drain to a full row
        // or EOF without waiting for the next polling tick per chunk.
        loop {
            let Some((_, file, _)) = &mut self.opened else {
                return Ok(Vec::new());
            };
            let read = file.read(&mut bytes).await?;
            if read == 0 {
                return Ok(Vec::new());
            }
            if self.pending.len() + read > moepie_protocol::reply::LIMIT {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let end = bytes[..read]
                .iter()
                .rposition(|&b| b == b'\n')
                .map(|index| self.pending.len() + index);
            self.pending.extend_from_slice(&bytes[..read]);
            let Some(end) = end else { continue };
            let mut complete = std::mem::take(&mut self.pending);
            self.pending = complete.split_off(end + 1);
            let mut records = Vec::new();
            for line in complete[..end].split(|&b| b == b'\n') {
                if let Some(record) = self.row(line, prompt, &mut records)? {
                    records.push(record);
                }
            }
            // Empty means EOF to a caller whose PTY has already closed.
            // A verified user row may end exactly at the buffer boundary.
            if !records.is_empty() {
                return Ok(records);
            }
        }
    }

    fn row(
        &mut self,
        line: &[u8],
        prompt: &Value,
        records: &mut Vec<Record>,
    ) -> io::Result<Option<Record>> {
        let Ok(row) = serde_json::from_slice::<Row>(line) else {
            return Ok(None);
        };
        if let Some(before) = &self.before {
            if row.uuid.as_ref() == Some(before) {
                self.before = None;
                return Ok(None);
            }
            if row.kind == "user" && row.parent_uuid.as_ref() == Some(before) {
                self.before = None;
            } else {
                return Ok(None);
            }
        }
        if row.session_id != self.id || row.is_sidechain {
            return Ok(None);
        }
        if row.is_meta {
            if !self.verified
                && row
                    .cwd
                    .as_ref()
                    .is_some_and(|cwd| cwd == &self.work || cwd == &self.real_work)
                && self.check.companion(&row, self.paste.as_ref())
            {
                self.verified = true;
                self.owned = true;
            }
            return Ok(None);
        }
        if let Some(cwd) = row.cwd.as_ref()
            && cwd != &self.work
            && cwd != &self.real_work
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        match row.kind.as_str() {
            "user" => {
                if !self.verified {
                    if row.cwd.is_none() {
                        self.check = pasted::Check::default();
                    } else {
                        self.verified = self.check.user(&row, prompt, self.paste.as_ref());
                        self.owned |= self.verified;
                    }
                }
                Ok(None)
            }
            "assistant" if self.verified && row.is_api_error_message => {
                if let Some(info) = row
                    .api_error_params
                    .and_then(|params| params.rate_limit_info)
                    && let Ok(rate_limit_info) = serde_json::from_value(info)
                {
                    records.push(Record::RateLimitEvent { rate_limit_info });
                }
                Ok(Some(Record::Result {
                    subtype: "error_during_execution".into(),
                    is_error: true,
                    api_error_status: row.api_error_status,
                    result: None,
                    errors: row
                        .message
                        .as_ref()
                        .and_then(|message| message["content"].as_array())
                        .into_iter()
                        .flatten()
                        .filter(|block| block["type"] == "text")
                        .filter_map(|block| block["text"].as_str().map(str::to_owned))
                        .collect(),
                    structured_output: None,
                }))
            }
            "assistant" if self.verified => Ok(row.message.map(|message| Record::Assistant {
                message,
                sidechain: false,
            })),
            "system" if self.verified && row.subtype.as_deref() == Some("turn_duration") => {
                Ok(Some(Record::Result {
                    subtype: "success".into(),
                    is_error: false,
                    api_error_status: None,
                    result: None,
                    errors: Vec::new(),
                    structured_output: None,
                }))
            }
            _ => Ok(None),
        }
    }
}

impl Drop for Transcript {
    fn drop(&mut self) {
        if let Some((path, reader, handle)) = self.opened.take()
            && self.owned
            && plain_file(&path).unwrap_or(false)
            && matches!(same_transcript(&handle, &path), Ok(true))
        {
            // Only the exact random filename read and verified for this turn.
            drop(reader);
            drop(handle);
            remove_transcript(&path);
        }
    }
}

fn same_prompt(observed: &Value, expected: &Value) -> bool {
    observed == expected
        || text(observed)
            .zip(text(expected))
            .is_some_and(|(a, b)| a == b)
}

fn text(content: &Value) -> Option<String> {
    if let Some(text) = content.as_str() {
        return Some(text.to_owned());
    }
    content
        .as_array()?
        .iter()
        .map(|part| {
            (part["type"] == "text")
                .then(|| part["text"].as_str())
                .flatten()
        })
        .collect::<Option<String>>()
}

fn plain_file(path: &Path) -> io::Result<bool> {
    for (index, part) in path.ancestors().take(3).enumerate() {
        let metadata = match fs::symlink_metadata(part) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if metadata.file_attributes() & 0x0400 != 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
        let expected = if index == 0 {
            metadata.is_file()
        } else {
            metadata.is_dir()
        };
        if !expected || metadata.file_type().is_symlink() {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    Ok(true)
}

pub(super) fn same_transcript(file: &fs::File, path: &Path) -> io::Result<bool> {
    let open = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok((open.dev(), open.ino()) == (named.dev(), named.ino()))
    }
    #[cfg(windows)]
    Ok(open.created()? == named.created()? && open.len() == named.len())
}

pub(super) fn config_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(path) = path.to_str().and_then(|value| value.strip_prefix(r"\\?\")) {
        if let Some(path) = path.strip_prefix("UNC\\") {
            return PathBuf::from(format!("\\\\{path}"));
        }
        return PathBuf::from(path);
    }
    path
}

pub(super) struct Saved {
    path: PathBuf,
    file: Option<fs::File>,
    digest: [u8; 32],
    pub id: String,
    pub cut: String,
}

impl Saved {
    pub(super) fn unchanged(&self) -> bool {
        let Some(file) = &self.file else { return false };
        plain_file(&self.path).unwrap_or(false)
            && same_transcript(file, &self.path).unwrap_or(false)
            && fs::File::open(&self.path)
                .and_then(|named| contents(&named))
                .is_ok_and(|(_, digest)| digest == self.digest)
            && same_transcript(file, &self.path).unwrap_or(false)
    }
}

impl Drop for Saved {
    fn drop(&mut self) {
        if self.unchanged() {
            drop(self.file.take());
            remove_transcript(&self.path);
        }
    }
}

fn remove_transcript(path: &Path) {
    if fs::remove_file(path).is_ok()
        && let Some(project) = path.parent()
    {
        // A resumed workspace can contain earlier sessions or concurrent
        // forks. Only remove the project directory when it is empty.
        let _ = fs::remove_dir(project);
    }
}

fn pin(path: &Path) -> io::Result<fs::File> {
    #[cfg(unix)]
    {
        fs::File::open(path)
    }
    #[cfg(windows)]
    {
        moepie_core::fs_store::pin_file_for_read(path)
    }
}

fn contents(file: &fs::File) -> io::Result<(Vec<u8>, [u8; 32])> {
    let limit = moepie_protocol::reply::LIMIT;
    let mut bytes = Vec::new();
    file.take((limit + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let digest = Sha256::digest(&bytes).into();
    Ok((bytes, digest))
}

fn valid_id(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, byte)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn session_id() -> io::Result<String> {
    let nonce = logins::nonce().map_err(io::Error::other)?;
    let bytes = Sha256::digest(nonce.as_bytes());
    let group = |index| u16::from_be_bytes([bytes[index], bytes[index + 1]]);
    Ok(format!(
        "{:04x}{:04x}-{:04x}-{:04x}-{:04x}-{:04x}{:04x}{:04x}",
        group(0),
        group(2),
        group(4),
        (group(6) & 0x0fff) | 0x4000,
        (group(8) & 0x3fff) | 0x8000,
        group(10),
        group(12),
        group(14)
    ))
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_transcript.rs"]
mod tests;
