//! Explicit, offline account imports. Credentials stay within the account store.
mod candidate;
mod parse;
mod store;

use super::{AccountKey, Error, Library, StoredSource};
use crate::{
    clock::{Clock, Timestamp},
    providers::{ProviderError, ProviderFile, ProviderStore},
};
use candidate::Candidate;
use std::{collections::HashMap, path::Path, sync::Arc};

pub const MAX_FILES: usize = 200;
pub const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_ENTRIES: usize = 200;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Provider {
    Codex,
    Claude,
}

impl Provider {
    pub fn id(self) -> &'static str {
        match self {
            Self::Codex => super::codex::ID,
            Self::Claude => super::claude::ID,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Issue {
    #[error("the selected file could not be read as UTF-8")]
    Unreadable,
    #[error("the file is empty or contains no accounts")]
    Empty,
    #[error("the export is not valid JSON")]
    InvalidJson,
    #[error("unsupported account export format")]
    UnsupportedFormat,
    #[error("unsupported account export version")]
    UnsupportedVersion,
    #[error("encrypted export needs to be decrypted before import")]
    Encrypted,
    #[error("invalid account entry")]
    InvalidEntry,
    #[error("the account belongs to a different provider")]
    WrongProvider,
    #[error("this entry is an API key")]
    ApiKey,
    #[error("the export does not include the required credentials")]
    MissingCredential,
    #[error("the export does not identify an account offline")]
    MissingIdentity,
    #[error("the export or saved account has conflicting identity data")]
    IdentityConflict,
    #[error("the access token has expired")]
    Expired,
    #[error("this credential is already present in the selected files")]
    Duplicate,
    #[error("the saved sign-in was kept")]
    SavedSignIn,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ImportError {
    #[error("select at least one account export file")]
    NoFiles,
    #[error("account import exceeds the limit of 200 files or entries and 4 MiB total")]
    Limit,
    #[error(transparent)]
    Storage(#[from] Error),
    #[error("the selected subscription provider is unavailable or changed")]
    Provider,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Outcome {
    Added(AccountKey),
    Updated(AccountKey),
    Exists(AccountKey),
    Refused(Issue),
}

#[derive(Debug, Eq, PartialEq)]
pub struct ResultRow {
    /// One-based file position in the request. The file name is never echoed.
    pub file: usize,
    /// One-based account position within the file. A file failure has no entry.
    pub entry: Option<usize>,
    pub outcome: Outcome,
}

struct Planned {
    file: usize,
    entry: Option<usize>,
    candidate: Result<Candidate, Issue>,
}

impl Planned {
    fn result(&self, outcome: Outcome) -> ResultRow {
        ResultRow {
            file: self.file,
            entry: self.entry,
            outcome,
        }
    }
}

pub enum File<'a> {
    Content(&'a str),
    Unreadable,
}

pub struct Report {
    pub rows: Vec<ResultRow>,
    /// Login records were saved, but provider configuration or aliases could not be saved.
    pub provider_not_saved: bool,
}

/// Import selected exports into the named Moepie data root. Only Moepie's
/// account and provider stores are opened. No vendor client is constructed.
pub fn files(
    root: &Path,
    clock: Arc<dyn Clock>,
    provider: Provider,
    contents: &[File<'_>],
) -> Result<Report, ImportError> {
    if super::discovery_disabled(root)? {
        return Err(Error::DiscoveryOff.into());
    }
    let now = clock.now();
    let plan = plan(provider, contents, now)?;
    if plan.iter().all(|row| row.candidate.is_err()) {
        return Ok(Report {
            rows: plan
                .iter()
                .filter_map(|row| {
                    row.candidate
                        .as_ref()
                        .err()
                        .map(|issue| row.result(Outcome::Refused(*issue)))
                })
                .collect(),
            provider_not_saved: false,
        });
    }
    let file =
        ProviderFile::open(&root.join("v2/providers.json")).map_err(|_| ImportError::Provider)?;
    let config = file.snapshot();
    let (eligible, draft) = match provider {
        Provider::Codex => (super::codex::eligible(&config), super::codex::provider()),
        Provider::Claude => (super::claude::eligible(&config), super::claude::provider()),
    };
    if !eligible {
        return Err(ImportError::Provider);
    }
    let id = provider.id();
    let revision = config.get(id).unwrap_or(&draft).revision();
    let pending = config.get(id).is_none().then_some(draft);
    let library = Library::new(root, clock, vec![Arc::new(StoredSource(id.into()))])?;
    let needs_provider = pending.is_some();
    let mut committed = None;
    let saved = file.update_if_changed(id, &revision, pending, |settings, _, _| {
        committed = Some(store::commit(&library, provider, &plan, now, settings));
        match &committed {
            Some(Ok(rows)) if !needs_provider || accepted(rows) => Ok(()),
            _ => Err(ProviderError::Conflict),
        }
    });
    let rows = committed.ok_or(ImportError::Provider)??;
    Ok(Report {
        provider_not_saved: saved.is_err() && accepted(&rows),
        rows,
    })
}

fn accepted(rows: &[ResultRow]) -> bool {
    rows.iter()
        .any(|row| !matches!(row.outcome, Outcome::Refused(_)))
}

fn plan(
    provider: Provider,
    contents: &[File<'_>],
    now: Timestamp,
) -> Result<Vec<Planned>, ImportError> {
    if contents.is_empty() {
        return Err(ImportError::NoFiles);
    }
    if contents.len() > MAX_FILES
        || contents
            .iter()
            .try_fold(MAX_BYTES, |remaining, file| match file {
                File::Content(text) => remaining.checked_sub(text.len()),
                File::Unreadable => Some(remaining),
            })
            .is_none()
    {
        return Err(ImportError::Limit);
    }
    let mut plan = Vec::new();
    for (index, input) in contents.iter().enumerate() {
        let file = index + 1;
        let parsed = match input {
            File::Content(text) => parse::document(text),
            File::Unreadable => Err(Issue::Unreadable),
        };
        match parsed {
            Ok(document) if !parse::rows(&document).is_empty() => {
                let entries = parse::rows(&document);
                if entries.len() > MAX_ENTRIES - plan.len() {
                    return Err(ImportError::Limit);
                }
                for (i, value) in entries.iter().enumerate() {
                    let candidate = parse::entry(provider, value)
                        .and_then(|entry| Candidate::new(provider, entry, now));
                    plan.push(Planned {
                        file,
                        entry: Some(i + 1),
                        candidate,
                    });
                }
            }
            failure => {
                if plan.len() == MAX_ENTRIES {
                    return Err(ImportError::Limit);
                }
                plan.push(Planned {
                    file,
                    entry: None,
                    candidate: Err(failure.err().unwrap_or(Issue::Empty)),
                });
            }
        }
    }
    deduplicate(provider, &mut plan);
    Ok(plan)
}

fn deduplicate(provider: Provider, plan: &mut [Planned]) {
    let mut primary = HashMap::new();
    let mut access = HashMap::new();
    let mut issues = vec![None; plan.len()];
    for (index, row) in plan.iter().enumerate() {
        let Ok(candidate) = &row.candidate else {
            continue;
        };
        let (key, extra) = candidate::credential_keys(provider, &candidate.patch);
        let claim = (index, candidate.seat.as_str());
        let group = primary.entry(key).or_insert_with(Vec::new);
        if !group.is_empty() {
            issues[index] = Some(Issue::Duplicate);
        }
        group.push(claim);
        if let Some(token) = extra {
            access.entry(token).or_insert_with(Vec::new).push(claim);
        }
    }
    // Check every claim before discarding duplicates. A later entry may
    // contradict the first owner through either token, even across files.
    for group in primary.values().chain(access.values()) {
        if group.iter().any(|(_, seat)| *seat != group[0].1) {
            for &(index, _) in group {
                issues[index] = Some(Issue::IdentityConflict);
            }
        }
    }
    for (row, issue) in plan.iter_mut().zip(issues) {
        if let Some(issue) = issue {
            row.candidate = Err(issue);
        }
    }
}
