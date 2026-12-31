use super::Kind;
use crate::{
    clock::Timestamp,
    providers::{ProviderKey, ProviderSettings},
};
use sha2::{Digest, Sha256};

pub struct Ownership {
    pub id: String,
    pub key: String,
    pub owners: Vec<String>,
    pub user: String,
    pub legacy_user: String,
}

impl Ownership {
    pub fn selects(&self, wanted: &str) -> bool {
        let wanted = wanted.trim();
        wanted.is_empty() || same_name(wanted, self.user.trim()) || wanted == self.key
    }
}

pub fn key_tag(kind: Kind, key: &ProviderKey) -> String {
    let digest = format!("{:x}", Sha256::digest(key.secret().as_bytes()));
    format!("{} {}", kind.name(), &digest[..16])
}

pub fn key_owner(p: &ProviderSettings, key: &ProviderKey, now: Timestamp) -> Ownership {
    let single = p.enabled_keys(now).nth(1).is_none();
    let name = if single { String::new() } else { key_name(key) };
    let identity = key_name(key);
    let owners = p
        .keys
        .iter()
        .filter(|other| other.id == key.id || same_name(identity.trim(), key_name(other).trim()))
        .map(|other| other.id.clone())
        .collect();
    let user = if protected(p, &name) {
        String::new()
    } else {
        name.clone()
    };
    Ownership {
        id: key.id.clone(),
        key: key.legacy_fingerprint(),
        owners,
        user,
        legacy_user: name,
    }
}

pub fn reading_owners(
    p: &ProviderSettings,
    key: &ProviderKey,
    kind: Kind,
    now: Timestamp,
) -> Vec<String> {
    let mut owners = key_owner(p, key, now).owners;
    if super::Source::of(p, key, kind)
        .is_ok_and(|src| src.is_some_and(|src| src.uses_separate_credential()))
    {
        for id in super::account::owners(p, now) {
            if !owners.contains(&id) {
                owners.push(id);
            }
        }
    }
    owners
}

pub fn kept_owner(
    p: &ProviderSettings,
    tag: &str,
    user: &str,
    now: Timestamp,
) -> Option<Ownership> {
    let kind = match tag.split_once(' ').map(|(kind, _)| kind) {
        Some("plan") => Some(Kind::Plan),
        Some("balance") => Some(Kind::Balance),
        None if tag.is_empty() => None,
        _ => return None,
    };
    let key = match kind {
        Some(kind) => p.enabled_keys(now).find(|key| key_tag(kind, key) == tag)?,
        None => {
            let mut keys = p.enabled_keys(now);
            let key = keys.next()?;
            if keys.next().is_some() {
                return None;
            }
            key
        }
    };
    let mut owner = key_owner(p, key, now);
    if let Some(kind) = kind {
        owner.owners = reading_owners(p, key, kind, now);
    }
    if !same_name(user, &owner.legacy_user) {
        return None;
    }
    owner.user = if protected(p, user) {
        String::new()
    } else {
        user.to_owned()
    };
    Some(owner)
}

pub fn history_owner(p: &ProviderSettings, user: &str, now: Timestamp) -> Option<Ownership> {
    let mut owners = p
        .enabled_keys(now)
        .map(|k| key_owner(p, k, now))
        .filter(|owner| same_name(user, &owner.legacy_user));
    let mut first = owners.next()?;
    if owners.next().is_some() {
        first.key.clear();
    }
    if let Some(key) = p.enabled_keys(now).find(|key| key.id == first.id) {
        for kind in Kind::ALL {
            for id in reading_owners(p, key, kind, now) {
                if !first.owners.contains(&id) {
                    first.owners.push(id);
                }
            }
        }
    }
    Some(first)
}

fn key_name(key: &ProviderKey) -> String {
    key.label
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| legacy_mask(key.secret()))
}

fn protected(p: &ProviderSettings, name: &str) -> bool {
    p.keys
        .iter()
        .any(|key| same_name(name, key.secret()) || same_name(name, &legacy_mask(key.secret())))
}

pub(super) fn legacy_mask(secret: &str) -> String {
    let bytes = secret.as_bytes();
    if bytes.len() <= 8 {
        return "•".repeat(bytes.len());
    }
    let mut out = String::new();
    for (index, fragment) in [&bytes[..4], &bytes[bytes.len() - 4..]]
        .into_iter()
        .enumerate()
    {
        if index != 0 {
            out.push('…');
        }
        for chunk in fragment.utf8_chunks() {
            out.push_str(chunk.valid());
            for _ in chunk.invalid() {
                out.push('�');
            }
        }
    }
    out
}

fn same_name(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        return a.eq_ignore_ascii_case(b);
    }
    let mut right = b.chars();
    a.chars().all(|left| {
        right.next().is_some_and(|right| {
            left.to_lowercase().eq(right.to_lowercase())
                || left != 'ı'
                    && right != 'ı'
                    && left
                        .to_uppercase()
                        .flat_map(char::to_lowercase)
                        .eq(right.to_uppercase().flat_map(char::to_lowercase))
        })
    }) && right.next().is_none()
}
