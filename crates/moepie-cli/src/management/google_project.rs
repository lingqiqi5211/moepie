use super::{SystemClock, failure, invalid};
use moepie_core::accounts::{antigravity, gemini, google_project::Edit};
use std::{io, path::Path, sync::Arc};

pub(super) fn run(root: &Path, args: &[String]) -> io::Result<String> {
    let [command, agent, email, project] = args else {
        return Err(invalid());
    };
    if command != "project" || !matches!(agent.as_str(), gemini::ID | antigravity::ID) {
        return Err(invalid());
    }
    Edit::open(root, Arc::new(SystemClock), agent, email)
        .and_then(|edit| edit.set(project))
        .map_err(|err| failure(1, err.to_string()))?;
    Ok(if project.trim().is_empty() {
        "Google Cloud project cleared.".into()
    } else {
        "Google Cloud project updated.".into()
    })
}
