//! Old enterprise logins stored the GitHub name without its verified site.
use super::Auth;
use crate::{
    accounts::{AccountKey, SavedLogin, normalized},
    logins::{
        Error,
        proxy::{Route, checked_entries},
    },
    providers::{JsonFields, ProviderSettings},
};
use serde_json::value::to_raw_value;
use std::collections::HashMap;

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct Alias {
    pub old: String,
    pub qualified: String,
}

pub(crate) fn aliases(rows: &[SavedLogin]) -> Result<HashMap<AccountKey, Alias>, Error> {
    let mut names = HashMap::<_, usize>::new();
    let mut ids = HashMap::<_, usize>::new();
    let mut candidates = Vec::new();
    for row in rows {
        let old = &row.login.user;
        *names.entry(normalized(old)).or_default() += 1;
        *ids.entry(row.login.key.id.to_ascii_lowercase())
            .or_default() += 1;
        if row.hidden || old.contains('@') {
            continue;
        }
        let Ok(auth) = Auth::saved(row) else { continue };
        if !auth.host().as_str().is_empty() {
            let qualified = auth.host().account_name(old);
            *names.entry(normalized(&qualified)).or_default() += 1;
            candidates.push((
                row.login.key.clone(),
                Alias {
                    old: old.clone(),
                    qualified,
                },
            ));
        }
    }
    if candidates.iter().any(|(key, alias)| {
        names[&normalized(&alias.old)] != 1
            || names[&normalized(&alias.qualified)] != 1
            || ids[&key.id.to_ascii_lowercase()] != 1
    }) {
        return Err(Error::Conflict);
    }
    Ok(candidates.into_iter().collect())
}

impl Alias {
    pub(crate) fn qualify(&self, p: &mut ProviderSettings) -> Result<(), Error> {
        for name in [
            "accountNames",
            "accountWeights",
            "accountModels",
            "accountModes",
            "accountProxies",
            "accountProxySources",
            "accountConcurrency",
        ] {
            self.move_entry(&mut p.accounts, name)?;
        }
        for name in ["accountCaps", "accountWindowCaps"] {
            self.move_entry(&mut p.billing, name)?;
        }
        Route::choose(p, Some(&self.qualified), None)?;
        Ok(())
    }

    fn move_entry(&self, fields: &mut JsonFields, name: &str) -> Result<(), Error> {
        let Some(raw) = fields.get(name).filter(|v| v.get() != "null") else {
            return Ok(());
        };
        let mut entries = checked_entries(raw)?;
        let find = |name: &str| {
            let name = normalized(name);
            entries.keys().find(|key| normalized(key) == name).cloned()
        };
        let target = find(&self.qualified);
        let Some(source) = find(&self.old) else {
            return Ok(());
        };
        let value = entries.remove(&source).expect("selected source entry");
        if let Some(target) = target {
            let decode = |v: &serde_json::value::RawValue| {
                serde_json::from_str::<serde_json::Value>(v.get())
            };
            // An existing qualified preference is authoritative. Conflicting
            // proxy values can change the credential's route, so stop the move.
            if matches!(name, "accountProxies" | "accountProxySources")
                && decode(&value).map_err(|_| Error::Storage)?
                    != decode(&entries[&target]).map_err(|_| Error::Storage)?
            {
                return Err(Error::Conflict);
            }
        } else {
            entries.insert(self.qualified.clone(), value);
        }
        fields.insert(
            name.into(),
            to_raw_value(&entries).map_err(|_| Error::Storage)?,
        );
        Ok(())
    }
}

/// `checked_user` comes from the snapshot, whose alias projection verifies
/// uniqueness against hidden and visible rows. The checkout checks its digest.
pub fn route(p: &ProviderSettings, row: &SavedLogin, checked_user: &str) -> Result<Route, Error> {
    if row.hidden {
        return Err(Error::Conflict);
    }
    let user = &row.login.user;
    if user == checked_user {
        return Route::choose(p, Some(user), None);
    }
    let auth = Auth::saved(row)?;
    if user.contains('@')
        || auth.host().as_str().is_empty()
        || auth.host().account_name(user) != checked_user
    {
        return Err(Error::Conflict);
    }
    let mut p = p.clone();
    Alias {
        old: user.clone(),
        qualified: checked_user.into(),
    }
    .qualify(&mut p)?;
    Route::choose(&p, Some(checked_user), None)
}
