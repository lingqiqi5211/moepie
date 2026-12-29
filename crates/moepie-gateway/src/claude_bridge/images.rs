//! A terminal paste containing an image is the path of a private file. Its
//! on-screen acknowledgement only paces input. The transcript authenticates
//! the actual turn, including its image blocks, before any reply is released.
use super::{
    StartError, launch::Workspace, native::Fault, screen::Screen, transcript::config_path,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use moepie_core::{
    fs_store::{Access, write_atomic},
    logins,
};
use serde_json::Value;
use std::{collections::BTreeMap, io, sync::Arc, time::Duration};
use tokio::{
    io::{self as async_io, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::watch,
};

pub(super) struct Files {
    _directory: Workspace,
    #[cfg(windows)]
    parent: Option<Arc<Workspace>>,
    paths: Vec<String>,
}

#[cfg(windows)]
impl Drop for Files {
    fn drop(&mut self) {
        // A guest may still be opening an unconfirmed paste. If there is
        // no stop receipt, leave it with the protected parent workspace.
        if self.parent.as_ref().is_some_and(|work| !work.reusable()) {
            self._directory.guest_owns_workspace(true);
        }
    }
}

pub(super) type Markers = (Vec<usize>, Vec<usize>);

#[derive(Default)]
pub(super) struct Paste {
    pub numbers: Vec<usize>,
    pub paths: Vec<String>,
}

fn invalid() -> StartError {
    StartError::InteractiveUnavailable(
        "the interactive request contains an image that cannot be pasted",
    )
}

pub(super) fn extension(mime: &str) -> Option<&'static str> {
    match mime {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

pub(super) fn inline(url: &str) -> Option<(&str, &str)> {
    let (mime, data) = url.strip_prefix("data:")?.split_once(";base64,")?;
    extension(mime)?;
    Some((mime, data))
}

pub(super) fn block(url: &str) -> Result<Value, StartError> {
    let (mime, data) = inline(url).ok_or_else(invalid)?;
    if data.is_empty() {
        return Err(invalid());
    }
    Ok(serde_json::json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}}))
}

pub(super) async fn stage(
    prompt: Value,
    work: &Arc<Workspace>,
) -> Result<(Value, Option<Files>), Fault> {
    if prompt.is_string() {
        return Ok((prompt, None));
    }
    let work = Arc::clone(work);
    tokio::task::spawn_blocking(move || {
        let files = Files::create(&prompt, &work)?;
        Ok((prompt, Some(files)))
    })
    .await
    .map_err(|_| Fault::Interrupted)?
}

impl Files {
    fn create(prompt: &Value, work: &Arc<Workspace>) -> Result<Self, Fault> {
        if !work.unchanged() {
            return Err(Fault::Interrupted);
        }
        // Forks share a workspace. Give each paste its own pinned directory
        // so an error or cancelled turn can only remove its own files.
        let nonce = logins::nonce().map_err(|_| Fault::Interrupted)?;
        let name = format!("images-{nonce}");
        let directory = Workspace::create(work.path().join(&name))?;
        let mut paths = Vec::new();
        let mut size = 0;
        for part in prompt.as_array().ok_or(Fault::Interrupted)? {
            if let Some(text) = part["text"].as_str() {
                size += text.len();
                continue;
            }
            let image = &part["source"];
            let ext = image["media_type"]
                .as_str()
                .and_then(extension)
                .ok_or_else(|| Fault::Start(invalid()))?;
            let file = format!("image-{}.{ext}", paths.len() + 1);
            let path = directory.real_path().join(&file);
            let paste = if let Some(guest) = work.guest_path() {
                // Path::join on the Windows host would insert backslashes.
                format!(
                    "{}/{name}/{file}",
                    guest.to_str().ok_or(Fault::Interrupted)?
                )
            } else {
                config_path(path.clone())
                    .into_os_string()
                    .into_string()
                    .map_err(|_| Fault::Interrupted)?
            };
            if paste.chars().any(char::is_control) {
                return Err(Fault::Interrupted);
            }
            size += paste.len();
            super::interactive::check_size(size).map_err(Fault::Start)?;
            let data = STANDARD
                .decode(image["data"].as_str().ok_or(Fault::Interrupted)?)
                .map_err(|_| Fault::Start(invalid()))?;
            if !directory.unchanged() {
                return Err(Fault::Interrupted);
            }
            write_atomic(&path, &data, Access::Private)?;
            paths.push(paste);
        }
        super::interactive::check_size(size).map_err(Fault::Start)?;
        Ok(Self {
            _directory: directory,
            #[cfg(windows)]
            parent: Some(Arc::clone(work)),
            paths,
        })
    }

    pub(super) fn consumed(self) {
        // A verified user row proves that the editor read every image.
        #[cfg(windows)]
        {
            let mut files = self;
            drop(files.parent.take());
            drop(files);
        }
    }
}

pub(super) async fn drain(
    output: &mut (impl AsyncRead + Unpin),
    progress: Option<watch::Sender<Markers>>,
) -> io::Result<()> {
    if let Some(progress) = progress {
        let mut screen = Box::new(Screen::new());
        let mut buf = [0; 4096];
        while !progress.is_closed() {
            let read = output.read(&mut buf).await?;
            if read == 0 {
                return Ok(());
            }
            screen.receive(&buf[..read]);
            // Ink can redraw a single digit without repeating the closing bracket.
            drop(screen.take_answers());
            progress.send_if_modified(|last| {
                let current = screen.paste_markers();
                if current == *last {
                    return false;
                }
                *last = current;
                true
            });
        }
    }
    async_io::copy(output, &mut async_io::sink()).await?;
    Ok(())
}

fn occurrences(markers: &[usize], id: usize) -> usize {
    markers.iter().filter(|&&n| n == id).count()
}

fn added(before: &[usize], current: &[usize], last: usize) -> Option<usize> {
    current
        .iter()
        .copied()
        .rev()
        .find(|&n| n > last && occurrences(current, n) > occurrences(before, n))
}

fn closed(_: watch::error::RecvError) -> Fault {
    Fault::Start(StartError::InteractiveUnavailable(
        "Claude Code closed before accepting an image",
    ))
}

pub(super) async fn paste(
    input: &mut (impl AsyncWrite + Unpin),
    prompt: &Value,
    files: Option<&Files>,
    progress: Option<watch::Receiver<Markers>>,
) -> Result<Paste, Fault> {
    if let Some(text) = prompt.as_str() {
        input
            .write_all(format!("\x1b[200~{text}\x1b[201~\r").as_bytes())
            .await?;
        return Ok(Paste::default());
    }
    let paths = &files.ok_or(Fault::Interrupted)?.paths;
    let mut numbers = Vec::with_capacity(paths.len());
    let mut seen = progress.ok_or(Fault::Interrupted)?;
    for part in prompt.as_array().ok_or(Fault::Interrupted)? {
        let image = part["type"] == "image";
        let value = if image {
            paths.get(numbers.len()).ok_or(Fault::Interrupted)?.as_str()
        } else {
            part["text"].as_str().ok_or(Fault::Interrupted)?
        };
        let before = seen.borrow_and_update().clone();
        input
            .write_all(format!("\x1b[200~{value}\x1b[201~").as_bytes())
            .await?;
        let last = numbers.last().copied().unwrap_or_default();
        if image {
            let current = seen
                .wait_for(|now| added(&before.0, &now.0, last).is_some())
                .await
                .map_err(closed)?;
            numbers.push(added(&before.0, &current.0, last).ok_or(Fault::Interrupted)?);
        } else if numbers.len() < paths.len() {
            // Only a complete marker above the last attachment could be
            // mistaken for the next acknowledgement. Count new copies of
            // each literal, even across split redraws.
            let mut required = BTreeMap::new();
            for id in super::screen::image_numbers(value).filter(|&id| id > last) {
                *required
                    .entry(id)
                    .or_insert_with(|| occurrences(&before.0, id)) += 1;
            }
            if !required.is_empty() {
                seen.wait_for(|now| {
                    // While scrolling, the editor can paint the old folded
                    // tag a second time before erasing its previous row.
                    now.1.iter().any(|id| *id > last && !before.1.contains(id))
                        || required
                            .iter()
                            .all(|(&id, &count)| occurrences(&now.0, id) >= count)
                })
                .await
                .map_err(closed)?;
            }
        }
    }
    // As in 0.1.17, give the editor time to commit the final paste. Never
    // submit a second turn merely because the transcript is slow to appear.
    tokio::time::sleep(Duration::from_millis(150)).await;
    input.write_all(b"\r").await?;
    Ok(Paste {
        numbers,
        paths: paths.clone(),
    })
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_images.rs"]
mod tests;
