use super::records::Record;
use moepie_core::logins;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tokio::{fs::File, io::AsyncReadExt};

pub(super) struct Transcript {
    id: String,
    work: PathBuf,
    real_work: PathBuf,
    paths: [PathBuf; 2],
    opened: Option<(PathBuf, File, fs::File)>,
    pending: Vec<u8>,
    verified: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    #[serde(rename = "type")]
    kind: String,
    subtype: Option<String>,
    session_id: String,
    cwd: Option<PathBuf>,
    #[serde(default)]
    is_sidechain: bool,
    #[serde(default)]
    is_meta: bool,
    #[serde(default)]
    is_api_error_message: bool,
    api_error_status: Option<u16>,
    message: Option<Value>,
}

impl Transcript {
    pub(super) fn new(config: &Path, work: &Path) -> io::Result<Self> {
        let id = session_id()?;
        let real_work = config_path(fs::canonicalize(work)?);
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
        let paths = [project(work), project(&real_work)];
        Ok(Self {
            id,
            real_work,
            work: work.to_owned(),
            paths,
            opened: None,
            pending: Vec::new(),
            verified: false,
        })
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) async fn records(&mut self, prompt: &str) -> io::Result<Vec<Record>> {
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
        let Some((_, file, _)) = &mut self.opened else {
            return Ok(Vec::new());
        };
        let mut bytes = [0; 8192];
        let read = file.read(&mut bytes).await?;
        if self.pending.len() + read > moepie_protocol::reply::LIMIT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let end = bytes[..read]
            .iter()
            .rposition(|&b| b == b'\n')
            .map(|index| self.pending.len() + index);
        self.pending.extend_from_slice(&bytes[..read]);
        let Some(end) = end else {
            return Ok(Vec::new());
        };
        let mut complete = std::mem::take(&mut self.pending);
        self.pending = complete.split_off(end + 1);
        let mut records = Vec::new();
        for line in complete[..end].split(|&b| b == b'\n') {
            if let Some(record) = self.row(line, prompt)? {
                records.push(record);
            }
        }
        Ok(records)
    }

    fn row(&mut self, line: &[u8], prompt: &str) -> io::Result<Option<Record>> {
        let Ok(row) = serde_json::from_slice::<Row>(line) else {
            return Ok(None);
        };
        if row.session_id != self.id || row.is_sidechain || row.is_meta {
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
                let text = row.message.as_ref().and_then(prompt_text);
                if !self.verified && text.as_deref() == Some(prompt) && row.cwd.is_some() {
                    self.verified = true;
                }
                Ok(None)
            }
            "assistant" if self.verified && row.is_api_error_message => Ok(Some(Record::Result {
                subtype: "error_during_execution".into(),
                is_error: true,
                api_error_status: row.api_error_status,
                structured_output: None,
            })),
            "assistant" if self.verified => Ok(row.message.map(|message| Record::Assistant {
                message,
                sidechain: false,
            })),
            "system" if self.verified && row.subtype.as_deref() == Some("turn_duration") => {
                Ok(Some(Record::Result {
                    subtype: "success".into(),
                    is_error: false,
                    api_error_status: None,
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
            && self.verified
            && plain_file(&path).unwrap_or(false)
            && matches!(same_transcript(&handle, &path), Ok(true))
        {
            // Only the exact random filename read and verified for this turn.
            drop(reader);
            drop(handle);
            let _ = fs::remove_file(path);
        }
    }
}

fn prompt_text(message: &Value) -> Option<String> {
    let content = &message["content"];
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

fn same_transcript(file: &fs::File, path: &Path) -> io::Result<bool> {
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

fn config_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Some(path) = path.to_str().and_then(|value| value.strip_prefix(r"\\?\")) {
        if let Some(path) = path.strip_prefix("UNC\\") {
            return PathBuf::from(format!("\\\\{path}"));
        }
        return PathBuf::from(path);
    }
    path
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
