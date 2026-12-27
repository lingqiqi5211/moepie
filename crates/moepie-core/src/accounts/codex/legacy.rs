//! 0.1.17 computed IDs before adding workspace suffixes. A shared old ID
//! cannot authorize either seat. Keep both raw rows intact until removal of
//! the penultimate member would make the survivor look unambiguous again.
use super::*;
use crate::{
    accounts::records::Row,
    providers::{ProviderFile, ProviderStore},
};
use std::collections::{HashMap, HashSet};

#[derive(Clone)]
pub(in crate::accounts) struct Alias {
    pub group: String,
    pub id: String,
    pub user: String,
}

pub(in crate::accounts) fn distinguish(rows: &mut [Row]) {
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    let mut names = HashSet::new();
    let mut ids = HashMap::new();
    for (i, r) in rows.iter().enumerate().filter(|(_, r)| r.agent() == ID) {
        let user = normalized(r.user());
        names.insert(user.clone());
        *ids.entry(normalized(&r.id())).or_insert(0usize) += 1;
        groups.entry(user).or_default().push(i);
    }
    for (base, indices) in groups.into_iter().filter(|(_, v)| v.len() > 1) {
        // Splitting only part of a selector collision would silently grant
        // the old selector to the unrelated row left behind.
        if ids.get(&rows[indices[0]].name_id()).copied() != Some(indices.len()) {
            continue;
        }
        let mut aliases = Vec::new();
        let mut unique = HashSet::new();
        for &i in &indices {
            let row = &rows[i];
            if row.id() != row.name_id() {
                break;
            }
            let Ok(saved) = row.saved(ID) else { break };
            let Ok(auth) = Record::read(&saved).and_then(|r| r.auth()) else {
                break;
            };
            let id = local_id(&auth.seat);
            let short: String = auth.account_id.chars().take(8).collect();
            let user = format!("{} · {short} ({id})", row.user());
            if !unique.insert(id.clone())
                || ids.contains_key(&id)
                || names.contains(&normalized(&user))
            {
                break;
            }
            aliases.push(Alias {
                group: base.clone(),
                id,
                user,
            });
        }
        if aliases.len() == indices.len() {
            for (i, alias) in indices.into_iter().zip(aliases) {
                rows[i].alias = Some(alias);
            }
        }
    }
}
// The generated suffix survives a restart with one row. Reserve its former
// name too, so a third workspace cannot inherit ambiguous preferences.
pub(super) fn original(user: &str) -> Option<&str> {
    let (base, suffix) = user.rsplit_once(" · ")?;
    let (_, id) = suffix.strip_suffix(')')?.rsplit_once(" (")?;
    (id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(base)
}

pub(crate) fn check(p: &ProviderSettings, user: &str) -> Result<(), Error> {
    let Some(base) = original(user) else {
        return Ok(());
    };
    let base = normalized(base);
    for key in [
        "accountModels",
        "accountModes",
        "accountProxies",
        "accountProxySources",
        "accountCaps",
        "accountWindowCaps",
    ] {
        if let Some(raw) = p.accounts.get(key).or_else(|| p.billing.get(key)) {
            let fields: HashMap<String, &RawValue> =
                serde_json::from_str(raw.get()).map_err(|_| Error::Conflict)?;
            if fields.keys().any(|name| normalized(name) == base) {
                return Err(Error::Conflict);
            }
        }
    }
    Ok(())
}
pub(super) fn checked(root: &Path, user: &str) -> Result<(), Error> {
    if original(user).is_none() {
        return Ok(());
    }
    let set = ProviderFile::open(&root.join("v2/providers.json"))
        .map_err(|_| Error::Storage)?
        .snapshot();
    if !eligible(&set) {
        return Err(Error::Conflict);
    }
    if let Some(p) = set.get(ID) {
        check(p, user)?;
    }
    Ok(())
}
pub(in crate::accounts) fn validate(
    p: &ProviderSettings,
    rows: &[Login],
) -> Result<(), AccountError> {
    if p.id == ID && rows.iter().any(|r| check(p, &r.user).is_err()) {
        return Err(AccountError::Conflict);
    }
    Ok(())
}
