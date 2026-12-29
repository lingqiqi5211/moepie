use super::{failure, invalid};
use moepie_core::{
    accounts::import::{self, File, ImportError, Outcome, Provider},
    clock::{Clock, Timestamp},
};
use std::{
    fmt::Write as _,
    fs,
    io::{self, Read},
    path::Path,
    sync::Arc,
};

struct At(Timestamp);
impl Clock for At {
    fn now(&self) -> Timestamp {
        self.0
    }
}

pub(super) fn run(
    root: &Path,
    now: Timestamp,
    args: &[String],
    ask: impl FnOnce() -> io::Result<String>,
) -> io::Result<String> {
    let [_, provider, tail @ ..] = args else {
        return Err(invalid());
    };
    let provider = match provider.to_ascii_lowercase().as_str() {
        "codex" | "chatgpt" => Provider::Codex,
        "claude" | "cc" => Provider::Claude,
        _ => return Err(invalid()),
    };
    moepie_core::accounts::discovery_disabled(root)
        .and_then(|off| {
            if off {
                Err(moepie_core::accounts::Error::DiscoveryOff)
            } else {
                Ok(())
            }
        })
        .map_err(|problem| failure(1, problem.to_string()))?;
    let (paths, yes) = selected_files(provider, tail)?;
    if !yes {
        crate::output(match provider {
            Provider::Codex => {
                "Codex exports are kept access token only. Import a fresh export when the access token expires.\n"
            }
            Provider::Claude => {
                "Claude Code may renew a saved sign-in when you use it later. That can sign the source app out.\n"
            }
        })?;
        if !matches!(ask()?.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            return Err(failure(1, "import canceled"));
        }
    }
    let inputs = read_files(&paths)?;
    let files: Vec<_> = inputs
        .iter()
        .map(|input| input.as_deref().map_or(File::Unreadable, File::Content))
        .collect();
    let report = import::files(root, Arc::new(At(now)), provider, &files)
        .map_err(|problem| failure(1, problem.to_string()))?;
    let mut output = String::new();
    let mut any = false;
    for row in report.rows {
        let coordinate = match row.entry {
            Some(entry) => format!("File {}, entry {entry}", row.file),
            None => format!("File {}", row.file),
        };
        let (state, key) = match row.outcome {
            Outcome::Added(key) => ("added", key),
            Outcome::Updated(key) => ("updated", key),
            Outcome::Exists(key) => ("exists", key),
            Outcome::Refused(issue) => {
                let _ = writeln!(output, "{coordinate}: {issue}");
                continue;
            }
        };
        any = true;
        let _ = writeln!(output, "{coordinate}: {state} {}", super::safe(&key.pin()));
    }
    if report.provider_not_saved {
        output.push_str("Accounts were saved. Provider settings or aliases could not be saved.\n");
    }
    if any {
        Ok(output)
    } else {
        Err(failure(1, output.trim_end()))
    }
}

fn selected_files(provider: Provider, args: &[String]) -> io::Result<(Vec<&Path>, bool)> {
    let mut paths = Vec::new();
    let mut options = true;
    let mut yes = false;
    for arg in args {
        match arg.as_str() {
            "--" if options => options = false,
            "--yes" | "-y" if options => yes = true,
            "--access-only" if options && provider == Provider::Codex => (),
            value if options && value.starts_with('-') => return Err(invalid()),
            path => paths.push(Path::new(path)),
        }
    }
    if paths.is_empty() || paths.len() > import::MAX_FILES {
        let issue = if paths.is_empty() {
            ImportError::NoFiles
        } else {
            ImportError::Limit
        };
        return Err(failure(1, issue.to_string()));
    }
    Ok((paths, yes))
}

fn read_files(paths: &[&Path]) -> io::Result<Vec<Option<String>>> {
    let mut remaining = import::MAX_BYTES;
    let mut inputs = Vec::with_capacity(paths.len());
    for path in paths {
        let input = read_selected(path, remaining).ok();
        if let Some(bytes) = &input {
            remaining = remaining
                .checked_sub(bytes.len())
                .ok_or_else(|| failure(1, ImportError::Limit.to_string()))?;
        }
        inputs.push(input.and_then(|bytes| String::from_utf8(bytes).ok()));
    }
    Ok(inputs)
}

fn read_selected(path: &Path, remaining: usize) -> io::Result<Vec<u8>> {
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next()
        && !matches!(
            prefix.kind(),
            std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)
        )
    {
        return Err(invalid());
    }
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(invalid());
    }
    let file = fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take((remaining + 1) as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}
