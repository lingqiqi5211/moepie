//! Private Gemini Code Assist grants in the 0.1.x saved login format.
use super::{SavedLogin, StoredSource, disk::Disk, records::source_rows};
use crate::{
    clock::{Clock, Timestamp},
    logins::{Connection, Error, Observed},
    providers::{JsonFields, ProviderSet, ProviderSettings},
};
use serde::{Deserialize, Serialize};
use serde_json::{
    Value,
    value::{RawValue, to_raw_value},
};
use std::{collections::BTreeMap, path::Path, sync::Arc};

pub const ID: &str = "gemini";

#[derive(Clone, Default, Deserialize, Serialize)]
pub struct Auth {
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default, rename = "expiry_date")]
    pub expiry_ms: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub project: String,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Row {
    auth: Option<Auth>,
    refused: Option<String>,
    held: Option<bool>,
    #[serde(rename = "accessOnly")]
    access_only: Option<bool>,
}

impl Auth {
    pub fn saved(row: &SavedLogin) -> Result<Self, Error> {
        seat(row)?;
        let saved: Row = serde_json::from_str(row.record.get()).map_err(|_| Error::Storage)?;
        if row.hidden || saved.held == Some(true) {
            return Err(Error::Conflict);
        }
        if saved.refused.as_deref().is_some_and(|s| !s.is_empty()) || row.login.lapsed.is_some() {
            return Err(Error::Refused);
        }
        let auth = saved.auth.ok_or(Error::Missing)?;
        if saved.access_only == Some(true) || auth.refresh_token.trim().is_empty() {
            return Err(Error::Missing);
        }
        if auth
            .other
            .get("client")
            .is_some_and(|client| !client.is_null() && client.as_str() != Some(""))
        {
            return Err(Error::Conflict);
        }
        Ok(auth)
    }

    pub fn live_at(&self, now: Timestamp) -> bool {
        self.expiry_ms > now.as_millisecond() && !self.access_token.trim().is_empty()
    }

    pub fn observed(&self, user: &str) -> Result<Observed, Error> {
        // Project edits and unknown fields are separate from the OAuth grant.
        let bytes = serde_json::to_vec(&(&self.refresh_token, &self.access_token, self.expiry_ms))
            .map_err(|_| Error::Storage)?;
        Observed::new(identity(user)?, &bytes)
    }

    pub fn raw(&self) -> Result<Box<RawValue>, Error> {
        to_raw_value(self).map_err(|_| Error::Storage)
    }

    pub fn connection(&self, user: String, plan: &str) -> Result<Connection, Error> {
        let mut fields = JsonFields::new();
        fields.insert("auth".into(), self.raw()?);
        if !plan.is_empty() {
            fields.insert(
                "plan".into(),
                to_raw_value(plan).map_err(|_| Error::Storage)?,
            );
        }
        Ok(Connection {
            seat: identity(&user)?,
            user,
            fields,
        })
    }
}

pub fn seat(row: &SavedLogin) -> Result<String, Error> {
    if row.login.agent != ID || row.login.key.provider != ID {
        return Err(Error::Conflict);
    }
    identity(&row.login.user)
}

fn identity(user: &str) -> Result<String, Error> {
    if !super::antigravity::valid_user(user) {
        return Err(Error::Storage);
    }
    Ok(user.to_ascii_lowercase())
}

pub(crate) fn merge_login(old: &SavedLogin, fields: &mut JsonFields) -> Result<(), Error> {
    let Some(previous) = fields.get_mut("auth") else {
        return Err(Error::Storage);
    };
    let mut next: Auth = serde_json::from_str(previous.get()).map_err(|_| Error::Storage)?;
    let stored: Row = serde_json::from_str(old.record.get()).map_err(|_| Error::Storage)?;
    if let Some(auth) = stored.auth
        && next.project.is_empty()
    {
        next.project = auth.project;
    }
    *previous = next.raw()?;
    Ok(())
}

pub fn provider() -> ProviderSettings {
    let mut provider = ProviderSettings::new(ID);
    provider.account_only = true;
    provider
}

pub fn eligible(set: &ProviderSet) -> bool {
    set.providers
        .iter()
        .filter(|p| p.id.eq_ignore_ascii_case(ID))
        .all(|p| {
            p.id == ID && p.enabled && p.account_only && p.preset.is_none() && p.keys.is_empty()
        })
}

pub fn has_saved(
    root: &Path,
    clock: Arc<dyn Clock>,
    previously_found: bool,
) -> Result<bool, super::Error> {
    let disk = Disk::new(root, clock);
    if disk.disabled()? {
        return Ok(false);
    }
    let file = disk.current().or_else(|error| {
        if previously_found {
            Err(error)
        } else {
            disk.backup()
        }
    })?;
    let rows = source_rows(&file.rows, &StoredSource(ID.into()))?;
    Ok(rows.iter().any(|row| !row.hidden && seat(row).is_ok()))
}
