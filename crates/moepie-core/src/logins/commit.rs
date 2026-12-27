//! Interactive sign-in uses the provider revision first, then the login lock.
use super::{
    Error,
    proxy::{Choice, Route, normalize},
};
use crate::{
    accounts::{AccountKey, Library, SavedLogin},
    clock::Timestamp,
    providers::{JsonFields, ProviderError, ProviderFile, ProviderSet, ProviderStore, store},
};
use serde_json::value::{RawValue, to_raw_value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// The adapter supplies the stable seat and final (disambiguated) workspace name.
/// The account store supplies the local ID. Never take one from the OAuth reply.
pub struct Connection {
    pub seat: String,
    pub user: String,
    pub fields: JsonFields,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Warning {
    #[error("Signed in, but the workspace proxy could not be saved.")]
    ProxyNotSaved,
}

pub struct Receipt {
    pub key: AccountKey,
    pub warning: Option<Warning>,
}

pub struct Ticket {
    library: Arc<Library>,
    target: AccountKey,
    revision: String,
    original: [u8; 32],
    route: Route,
}

fn digest(rows: &[SavedLogin]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for row in rows {
        let bytes = row.record.get().as_bytes();
        hash.update(bytes.len().to_be_bytes());
        hash.update(bytes);
    }
    hash.finalize().into()
}

fn owner<'a>(rows: &'a [SavedLogin], id: &str) -> Result<&'a str, Error> {
    let mut found = rows
        .iter()
        .filter(|r| r.login.key.id.eq_ignore_ascii_case(id));
    let row = found.next().ok_or(Error::Conflict)?;
    if found.next().is_some()
        || row.hidden
        || row.login.key.id != id
        || rows.iter().any(|r| {
            r.login.key != row.login.key && normalize(&r.login.user) == normalize(&row.login.user)
        })
    {
        return Err(Error::Conflict);
    }
    Ok(&row.login.user)
}

fn problem(e: ProviderError) -> Error {
    match e {
        ProviderError::Conflict | ProviderError::NotFound => Error::Revision,
        ProviderError::Busy => Error::Busy,
        _ => Error::Storage,
    }
}

impl Ticket {
    /// Empty target ID is reserved for an internal CLI addition. Management
    /// callers must first supply the ID of their existing target.
    pub fn begin(
        library: Arc<Library>,
        target: AccountKey,
        revision: String,
        choice: Option<Choice>,
    ) -> Result<Self, Error> {
        let file = ProviderFile::open(&library.sign_in_root().join("v2/providers.json"))
            .map_err(problem)?;
        let set = file.snapshot();
        let p = set.get(&target.provider).ok_or(Error::Missing)?;
        if !p.account_only || p.revision() != revision {
            return Err(Error::Revision);
        }
        let rows = library.sign_in_rows(&target.provider)?;
        let target_user = (!target.id.is_empty())
            .then(|| owner(&rows, &target.id))
            .transpose()?;
        let choice = match choice {
            Some(Choice::Account(id)) => Some(Choice::Account(owner(&rows, &id)?.to_owned())),
            other => other,
        };
        let route = Route::choose(p, target_user, choice)?;
        Ok(Self {
            library,
            target,
            revision,
            original: digest(&rows),
            route,
        })
    }

    pub fn route(&self) -> &Route {
        &self.route
    }

    /// Both callbacks run under the account lock: pure local identity decoding
    /// and a nonblocking atomic claim. No user interaction, locks or IO.
    pub fn commit(
        self,
        mut connection: Connection,
        now: Timestamp,
        seat: impl Fn(&SavedLogin) -> Result<String, Error>,
        claim: impl FnOnce() -> bool,
    ) -> Result<Receipt, Error> {
        let id = &self.target.provider;
        let path = self.library.sign_in_root().join("v2/providers.json");
        let file = ProviderFile::open(&path).map_err(problem)?;
        let set = file.snapshot();
        let (index, p) = set
            .providers
            .iter()
            .enumerate()
            .find(|(_, p)| p.id == *id)
            .ok_or(Error::Revision)?;
        if p.revision() != self.revision {
            return Err(Error::Revision);
        }
        let mut next = p.clone();
        self.route.apply(&mut next, &connection.user)?;
        let save = || {
            self.library.sign_in(
                id,
                now,
                |rows| {
                    self.prepare(rows, &mut connection, seat)
                        .map_err(|_| crate::accounts::Error::Conflict)
                },
                || {
                    claim()
                        .then_some(())
                        .ok_or(crate::accounts::Error::Conflict)
                },
            )
        };
        if p.revision() == next.revision() {
            // ProviderFile::update rewrites the file even on no change. For an
            // inherited route, take the same revision lock without a write.
            let path = store::target(&path).map_err(problem)?;
            let _guard = store::lock(&path).map_err(problem)?;
            let bytes = store::read(&path)
                .map_err(problem)?
                .ok_or(Error::Revision)?;
            let set = ProviderSet::parse(&bytes).map_err(problem)?;
            if set.get(id).is_none_or(|p| p.revision() != self.revision) {
                return Err(Error::Revision);
            }
            return Ok(Receipt {
                key: save()?,
                warning: None,
            });
        }
        // The update closure saves the login before ProviderFile validates its
        // candidate. Reject known configuration errors before entering it.
        next.validate_update(index).map_err(|_| Error::Revision)?;
        let mut result = None;
        let saved = file.update(id, &self.revision, |p| {
            p.accounts = next.accounts;
            result = Some(save());
            if matches!(result, Some(Err(_))) {
                return Err(ProviderError::Conflict);
            }
            Ok(())
        });
        match result {
            Some(row) => Ok(Receipt {
                key: row?,
                warning: saved.err().map(|_| Warning::ProxyNotSaved),
            }),
            None => Err(saved.err().map(problem).unwrap_or(Error::Storage)),
        }
    }

    fn prepare(
        &self,
        rows: &[SavedLogin],
        new: &mut Connection,
        seat: impl Fn(&SavedLogin) -> Result<String, Error>,
    ) -> Result<(Option<usize>, Box<RawValue>), Error> {
        let name = normalize(&new.user);
        if digest(rows) != self.original
            || new.seat.trim().is_empty()
            || name.is_empty()
            || new.user.chars().any(char::is_control)
            || new.fields.contains_key("id")
        {
            return Err(Error::Conflict);
        }
        let mut index = None;
        for (i, row) in rows.iter().enumerate() {
            let same_name = normalize(&row.login.user) == name;
            if seat(row)? == new.seat {
                if index.is_some()
                    || !same_name
                    || row.hidden
                    || (!self.target.id.is_empty() && row.login.key != self.target)
                {
                    return Err(Error::Conflict);
                }
                index = Some(i);
            } else if same_name {
                return Err(Error::Conflict);
            }
        }
        let fields = &mut new.fields;
        for (key, value) in [("agent", &self.target.provider), ("user", &new.user)] {
            fields.insert(key.into(), to_raw_value(value).map_err(|_| Error::Storage)?);
        }
        if index.is_none() {
            fields.insert(
                "on".into(),
                to_raw_value(&true).map_err(|_| Error::Storage)?,
            );
        }
        for key in ["lapsed", "refused", "hidden"] {
            fields.insert(key.into(), to_raw_value("").map_err(|_| Error::Storage)?);
        }
        Ok((index, to_raw_value(fields).map_err(|_| Error::Storage)?))
    }
}
