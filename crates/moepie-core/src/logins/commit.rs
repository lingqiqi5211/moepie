//! Interactive sign-in uses the provider revision first, then the login lock.
use super::{
    Error,
    proxy::{Choice, Route, normalize},
};
use crate::{
    accounts::{AccountKey, Library, SavedLogin},
    clock::Timestamp,
    providers::{JsonFields, ProviderError, ProviderFile, ProviderSettings, ProviderStore},
};
use serde_json::value::{RawValue, to_raw_value};
use sha2::{Digest, Sha256};
use std::sync::Arc;

/// A pure naming function sees only this source's workspace identities.
/// It runs synchronously under both locks. No storage handles or credentials.
pub struct Workspace<'a> {
    pub seat: String,
    pub user: &'a str,
    pub hidden: bool,
}
pub type Naming = fn(&[Workspace<'_>], &str, &str) -> Result<String, Error>;

/// The adapter supplies the stable seat and proposed workspace name.
/// The account store supplies the local ID. Never take one from the OAuth reply.
#[derive(Clone)]
pub struct Connection {
    pub seat: String,
    pub user: String,
    pub fields: JsonFields,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Warning {
    #[error("Signed in, but the workspace proxy could not be saved.")]
    ProxyNotSaved,
    #[error("Signed in, but the local login could not be activated.")]
    NotActivated,
    #[error(
        "Signed in, but the workspace proxy could not be saved and the local login could not be activated."
    )]
    ProxyNotSavedAndNotActivated,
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
    naming: Option<Naming>,
    pending: Option<ProviderSettings>,
    initially_on: bool,
    local_seats: Option<crate::accounts::codex::View>,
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
        Self::open(library, target, revision, choice, None)
    }
    /// Only an explicit local addition can create an absent provider.
    pub fn add_codex(library: Arc<Library>) -> Result<Self, Error> {
        Self::add_builtin(library, crate::accounts::codex::provider())
    }
    pub fn add_claude(library: Arc<Library>) -> Result<Self, Error> {
        Self::add_builtin(library, crate::accounts::claude::provider())
    }
    pub fn begin_virtual_antigravity(
        library: Arc<Library>,
        target: AccountKey,
        revision: Option<String>,
        choice: Option<Choice>,
    ) -> Result<Self, Error> {
        let draft = crate::accounts::antigravity::provider();
        if target.provider != draft.id {
            return Err(Error::Conflict);
        }
        Self::open(
            library,
            target,
            revision.unwrap_or_else(|| draft.revision()),
            choice,
            Some(draft),
        )
    }
    fn add_builtin(library: Arc<Library>, draft: ProviderSettings) -> Result<Self, Error> {
        let target = AccountKey {
            provider: draft.id.clone(),
            id: String::new(),
        };
        Self::open(library, target, draft.revision(), None, Some(draft))
    }
    fn open(
        library: Arc<Library>,
        target: AccountKey,
        revision: String,
        choice: Option<Choice>,
        pending: Option<ProviderSettings>,
    ) -> Result<Self, Error> {
        let file = ProviderFile::open(&library.sign_in_root().join("v2/providers.json"))
            .map_err(problem)?;
        let set = file.snapshot();
        if target.provider == crate::accounts::codex::ID
            && (!crate::accounts::codex::eligible(&set)
                || (pending.is_some() && set.get(&target.provider).is_some()))
        {
            return Err(Error::Revision);
        }
        if target.provider == crate::accounts::claude::ID
            && (!crate::accounts::claude::eligible(&set)
                || (pending.is_some() && set.get(&target.provider).is_some()))
        {
            return Err(Error::Revision);
        }
        if target.provider == crate::accounts::antigravity::ID
            && (!crate::accounts::antigravity::eligible(&set)
                || (pending.is_some() && set.get(&target.provider).is_some()))
        {
            return Err(Error::Revision);
        }
        let p = set
            .get(&target.provider)
            .or(pending.as_ref())
            .ok_or(Error::Missing)?;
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
            naming: None,
            pending,
            initially_on: true,
            local_seats: None,
        })
    }

    pub fn with_naming(mut self, naming: Option<Naming>) -> Self {
        self.naming = naming;
        self
    }

    pub fn route(&self) -> &Route {
        &self.route
    }

    /// Both callbacks run under the account lock: pure local identity decoding
    /// and a nonblocking atomic claim. No user interaction, locks or IO.
    pub fn commit(
        self,
        connection: Connection,
        now: Timestamp,
        seat: impl Fn(&SavedLogin) -> Result<String, Error>,
        claim: impl FnOnce() -> bool,
    ) -> Result<Receipt, Error> {
        self.apply(connection, now, seat, claim)
    }

    /// Run the same locked checks on both sides of the unlocked local write.
    /// The first pass deliberately stops at the last precondition, before disk commit.
    pub(crate) fn claim_codex(
        &mut self,
        connection: &Connection,
        now: Timestamp,
        (primary, local): (bool, crate::accounts::codex::View),
        claim: impl FnOnce() -> bool,
    ) -> Result<(), Error> {
        if self.target.provider != crate::accounts::codex::ID {
            return Err(Error::Conflict);
        }
        self.initially_on = !primary;
        self.local_seats = Some(local);
        self.naming = Some(crate::accounts::codex::naming);
        let mut won = None;
        let check = self.apply(
            connection.clone(),
            now,
            crate::accounts::codex::saved_seat,
            || {
                won = Some(claim());
                false
            },
        );
        match won {
            Some(true) => Ok(()),
            Some(false) => Err(Error::Canceled),
            None => Err(check.err().unwrap_or(Error::Storage)),
        }
    }
    fn apply(
        &self,
        mut connection: Connection,
        now: Timestamp,
        seat: impl Fn(&SavedLogin) -> Result<String, Error>,
        claim: impl FnOnce() -> bool,
    ) -> Result<Receipt, Error> {
        let id = &self.target.provider;
        let path = self.library.sign_in_root().join("v2/providers.json");
        let file = ProviderFile::open(&path).map_err(problem)?;
        let mut result = None;
        let saved = file.update_if_changed(id, &self.revision, self.pending.clone(), |p, index| {
            let mut issue = None;
            let row = self.library.sign_in(
                id,
                now,
                |agent, rows| {
                    let prepared =
                        self.prepare(agent, rows, &mut connection, seat)
                            .and_then(|record| {
                                self.proxy(p, index, &connection.user)?;
                                Ok(record)
                            });
                    prepared.map_err(|e| {
                        issue = Some(e);
                        crate::accounts::Error::Conflict
                    })
                },
                || {
                    claim()
                        .then_some(())
                        .ok_or(crate::accounts::Error::Conflict)
                },
            );
            result = Some(row.map_err(|e| issue.unwrap_or_else(|| e.into())));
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

    fn proxy(&self, p: &mut ProviderSettings, index: usize, name: &str) -> Result<(), Error> {
        if self.local_seats.is_some() {
            crate::accounts::codex::legacy::check(p, name)?;
        }
        self.route.apply(p, name)?;
        if p.revision() != self.revision {
            p.validate_update(index).map_err(|_| Error::Revision)?;
        }
        Ok(())
    }

    fn prepare(
        &self,
        agent: &str,
        rows: &[SavedLogin],
        new: &mut Connection,
        seat: impl Fn(&SavedLogin) -> Result<String, Error>,
    ) -> Result<(Option<usize>, Box<RawValue>), Error> {
        if digest(rows) != self.original
            || new.seat.trim().is_empty()
            || new.user.trim().is_empty()
            || new.user.chars().any(char::is_control)
            || new.fields.contains_key("id")
        {
            return Err(Error::Conflict);
        }
        let existing = rows
            .iter()
            .map(|row| {
                Ok(Workspace {
                    seat: seat(row)?,
                    user: &row.login.user,
                    hidden: row.hidden,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        if let Some(local) = &self.local_seats {
            new.user = local.name(rows, &new.seat, &new.user)?;
        } else if let Some(resolve) = self.naming {
            new.user = resolve(&existing, &new.seat, &new.user)?;
        }
        let name = normalize(&new.user);
        if name.is_empty() || new.user.chars().any(char::is_control) {
            return Err(Error::Conflict);
        }
        let mut index = None;
        for (i, row) in existing.iter().enumerate() {
            let same_name = normalize(row.user) == name;
            if row.seat == new.seat {
                if index.is_some()
                    || !same_name
                    || (!self.target.id.is_empty()
                        && (row.hidden || rows[i].login.key != self.target))
                {
                    return Err(Error::Conflict);
                }
                index = Some(i);
            } else if same_name {
                return Err(Error::Conflict);
            }
        }
        let different_seat = !self.target.id.is_empty() && index.is_none();
        if different_seat
            && matches!(
                agent,
                crate::accounts::claude::ID | crate::accounts::antigravity::ID
            )
        {
            return Err(Error::Conflict);
        }
        if different_seat && agent == crate::accounts::codex::ID {
            let target = rows
                .iter()
                .find(|row| row.login.key == self.target)
                .ok_or(Error::Conflict)?;
            if !self
                .local_seats
                .as_ref()
                .is_some_and(|local| local.can_add_from(target, &new.seat))
            {
                return Err(Error::Conflict);
            }
        }
        let fields = &mut new.fields;
        if agent == crate::accounts::antigravity::ID
            && let Some(i) = index
        {
            crate::accounts::antigravity::merge_login(&rows[i], fields)?;
        }
        for (key, value) in [("agent", agent), ("user", new.user.as_str())] {
            fields.insert(key.into(), to_raw_value(value).map_err(|_| Error::Storage)?);
        }
        if index.is_none() {
            if self.local_seats.is_some() {
                let id = crate::accounts::codex::local_id(&new.seat);
                fields.insert("id".into(), to_raw_value(&id).map_err(|_| Error::Storage)?);
            }
            fields.insert(
                "on".into(),
                to_raw_value(&self.initially_on).map_err(|_| Error::Storage)?,
            );
        }
        Ok((index, to_raw_value(fields).map_err(|_| Error::Storage)?))
    }
}
