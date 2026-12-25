use super::*;
use crate::routes::groups::{Group, Member, Snapshot};
use std::collections::HashSet;

/// Callers supply the current provider snapshot and stable account IDs. A
/// sign-in or provider-key label is resolved once, before taking the file lock.
pub struct AccountRef<'a> {
    pub provider: &'a str,
    pub id: &'a str,
    pub label: &'a str,
}

#[derive(Default)]
pub struct Accounts(pub(super) Vec<String>);

impl Accounts {
    pub fn resolve(input: &[String], known: &[AccountRef<'_>]) -> Result<Self, Error> {
        let mut out = vec![];
        for raw in input.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            let (p, id) = reference(raw)?;
            let mut matches = known.iter().filter(|r| same(p, r.provider));
            let r = matches
                .clone()
                .find(|r| same(id, r.id))
                .or_else(|| matches.find(|r| same(id, r.label)))
                .ok_or(Error::Invalid("unknown account"))?;
            out.push(format!("{}/{}", r.provider, r.id));
        }
        Ok(Self(clean(&out)?))
    }
}

fn reference(id: &str) -> Result<(&str, &str), Error> {
    id.split_once('/')
        .filter(|(p, m)| !p.is_empty() && !m.is_empty() && !id.ends_with('/') && id.len() <= 300)
        .ok_or(Error::Invalid("scope"))
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || (!a.is_ascii() && a.to_lowercase() == b.to_lowercase())
}

pub(super) fn clean(input: &[String]) -> Result<Vec<String>, Error> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for id in input.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        reference(id)?;
        if seen.insert(id.to_lowercase()) {
            if out.len() == 500 {
                return Err(Error::Invalid("scope size"));
            }
            out.push(id.into());
        }
    }
    Ok(out)
}

pub(super) fn held(k: &Key) -> Vec<String> {
    if !k.models.is_empty() || k.accounts.is_empty() {
        return k.models.clone();
    }
    let mut seen = HashSet::new();
    k.accounts
        .iter()
        .filter_map(|a| a.split_once('/'))
        .filter(|(p, _)| seen.insert(p.to_lowercase()))
        .map(|(p, _)| format!("{p}/*"))
        .collect()
}

// Only '*' has syntax. It can consume slashes and newlines too. Literal
// pieces avoid recompiling an expression for every entry in a model list.
fn glob(pattern: &str, id: &str) -> bool {
    if !pattern.contains('*') {
        return same(pattern, id);
    }
    let pattern = pattern.to_lowercase();
    let id = id.to_lowercase();
    let mut parts = pattern.split('*');
    let Some(mut rest) = id
        .strip_prefix(parts.next().unwrap_or_default())
        .and_then(|s| s.strip_suffix(parts.next_back().unwrap_or_default()))
    else {
        return false;
    };
    for literal in parts {
        let Some((_, tail)) = rest.split_once(literal) else {
            return false;
        };
        rest = tail;
    }
    true
}

pub(super) fn allowed(models: &[String], id: &str) -> bool {
    models.is_empty() || (!id.is_empty() && models.iter().any(|m| glob(m, id)))
}

pub(super) fn account(accounts: &[String], provider: &str, account: &str) -> bool {
    let mut named = false;
    for entry in accounts {
        if let Some((p, a)) = entry.split_once('/')
            && same(p, provider.trim())
        {
            if same(a, account.trim()) {
                return true;
            }
            named = true;
        }
    }
    !named
}

impl Identity {
    pub fn restricted(&self) -> bool {
        !self.models.is_empty() || !self.accounts.is_empty() || !self.blocked_providers.is_empty()
    }

    pub fn allows_account(&self, provider: &str, account_id: &str) -> bool {
        !self
            .blocked_providers
            .iter()
            .any(|p| same(p, provider.trim()))
            && account(&self.accounts, provider, account_id)
    }

    fn allows(&self, groups: &Snapshot, id: &str) -> bool {
        allowed(&self.models, id)
            || (id.starts_with("group/auto-")
                && (allowed(&self.models, &groups.public_ref(id))
                    || self.models.iter().any(|m| {
                        m.starts_with("auto/")
                            && !m.contains('*')
                            && same(&groups.canonical_ref(m), id)
                    })))
    }

    pub fn allows_model(&self, groups: &Snapshot, provider: &str, model: &str) -> bool {
        let id = format!("{provider}/{model}");
        if self.allows(groups, &id) {
            return true;
        }
        let names = groups.model_ids();
        if names.is_empty() || !groups.takes_model_ids(provider) {
            return false;
        }
        let prefix = format!("{provider}/");
        let listed = |own: &str| {
            names
                .range(prefix.clone()..)
                .take_while(|(k, _)| k.starts_with(&prefix))
                .find(|(k, v)| {
                    k.len() > prefix.len() && v.trim() == own && k[prefix.len()..] != *own
                })
                .map(|(k, _)| k)
        };
        if let Some(own) = names.get(&id).map(|v| v.trim()).filter(|v| !v.is_empty())
            && listed(own) == Some(&id)
        {
            return self.allows(groups, &format!("{prefix}{own}"));
        }
        listed(model).is_some_and(|alias| self.allows(groups, alias))
    }

    /// Check model and nested group scope. The root group is not in Member.path.
    pub fn allows_member(&self, groups: &Snapshot, m: &Member) -> bool {
        self.allows_model(groups, &m.provider, &m.model)
            || m.path.iter().any(|v| self.allows(groups, v))
            // A parent may list a found group as auto/<model>. `via` has the
            // groups that `path` went through, never a model with that name.
            || m.path.iter().zip(&m.via).any(|(v, g)| {
                v.trim_start().starts_with("auto/")
                    && self.allows(groups, &format!("group/{}", g.id))
            })
    }

    /// `allows` takes a found group's auto/<model> too, unless a provider
    /// called auto owns those ids.
    pub fn names_group(&self, groups: &Snapshot, g: &Group) -> bool {
        !g.id.is_empty() && self.allows(groups, &format!("group/{}", g.id))
    }

    /// Visibility requires the whole group unless the key names it directly.
    /// The caller also checks that a permitted credential serves an entry.
    pub fn allows_group(&self, groups: &Snapshot, g: &Group, members: &[Member]) -> bool {
        !self.restricted()
            || self.names_group(groups, g)
            || (!members.is_empty() && members.iter().all(|m| self.allows_member(groups, m)))
    }

    /// Run for every expanded candidate, including held and unlisted ones.
    /// Pass a root only for a member actually reached through that group.
    pub fn allows_candidate(
        &self,
        groups: &Snapshot,
        root: Option<&Group>,
        m: &Member,
        account_id: &str,
    ) -> bool {
        self.allows_account(&m.provider, account_id)
            && (root.is_some_and(|g| self.names_group(groups, g)) || self.allows_member(groups, m))
    }
}

impl KeyStore {
    /// Move literal entries only. A user glob keeps its original meaning.
    pub fn move_model(&self, from: &str, to: &str) -> Result<usize, Error> {
        reference(from)?;
        reference(to)?;
        if from.contains('*') || to.contains('*') {
            return Err(Error::Invalid("model rename"));
        }
        self.replace_scope(from, to, false)
    }

    pub fn replace_account(&self, provider: &str, from: &str, to: &str) -> Result<usize, Error> {
        self.replace_scope(
            &format!("{provider}/{from}"),
            &format!("{provider}/{to}"),
            true,
        )
    }

    fn replace_scope(&self, from: &str, to: &str, accounts: bool) -> Result<usize, Error> {
        reference(from)?;
        reference(to)?;
        self.change(None, |keys| {
            let mut moved = 0;
            for r in keys {
                let items = if accounts {
                    &mut r.key.accounts
                } else {
                    &mut r.key.models
                };
                if let Some(item) = items.iter_mut().find(|v| same(v, from))
                    && item != to
                {
                    *item = to.into();
                    *items = clean(items)?;
                    moved += 1;
                }
            }
            Ok(moved)
        })
    }
}
