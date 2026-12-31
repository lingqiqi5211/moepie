use super::{Read, Source};
use crate::{live::Frame, own::accounts::pin, plan::Readings};
use moepie_core::{
    clock::Timestamp,
    providers::ProviderSettings,
    quotas::{Card, LocatedCard, Store, user_key},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{cell::RefCell, collections::HashSet};

pub(in crate::own) struct Cached<'a> {
    pub frame: &'a Frame,
    pub accounts: &'a Readings,
    pub store: &'a Store,
    pub now: Timestamp,
    pub pending: RefCell<Vec<(String, String)>>,
}
impl Source for Cached<'_> {
    fn read(&self, query: Read<'_>) -> Vec<Value> {
        if let Read::History {
            since,
            provider,
            user,
        } = query
        {
            return self.store.history(since, provider, user, self.now);
        }
        let mut cards: Vec<_> = self
            .store
            .located(self.now, Some(self.frame.generation.serial))
            .into_iter()
            .filter_map(|row| self.card(row))
            .collect();
        let serving: HashSet<_> = cards
            .iter()
            .filter(|(card, _)| !card.off)
            .map(|(card, _)| card.provider.clone())
            .collect();
        for (card, _) in &mut cards {
            card.off &= serving.contains(&card.provider);
        }
        cards.sort_by_key(|(card, _)| match card.kind.as_str() {
            "plan" => 1,
            "balance" => 2,
            _ => 0,
        });
        cards
            .into_iter()
            .map(|(card, pin)| {
                let mut value = if matches!(query, Read::Cards) {
                    json!(card)
                } else {
                    card.report(self.now)
                };
                if let Some(pin) = pin {
                    value["pin"] = json!(pin);
                }
                value
            })
            .collect()
    }

    fn remote(&self, id: &str) -> bool {
        self.frame
            .generation
            .providers
            .get(id)
            .is_some_and(|p| p.is_remote())
    }

    fn refresh(&self, provider: &str, user: &str) {
        self.pending
            .borrow_mut()
            .push((provider.into(), user.into()));
    }
}

impl Cached<'_> {
    fn card(&self, row: LocatedCard) -> Option<(Card, Option<String>)> {
        let LocatedCard {
            tag,
            account_id,
            card: mut q,
        } = row;
        let (provider, tag) = tag.split_once('/')?;
        if q.provider.is_empty() {
            q.provider = provider.into();
        }
        if q.provider != provider
            || !q.from.is_empty()
            || q.gateway_key
            || self.accounts.unavailable_accounts.contains(provider)
        {
            return None;
        }
        let p = self.frame.generation.providers.get(provider)?;
        if !p.enabled || p.is_remote() {
            return None;
        }
        let id = if let Some(rows) = self.accounts.accounts.get(&p.id) {
            self.subscription(&mut q, rows, tag, &account_id)?
        } else if p.account_only {
            return None;
        } else {
            if let Some((kind @ ("plan" | "balance"), _)) = tag.split_once(' ') {
                q.kind = kind.into();
            }
            Some(key_pin(p, tag, &mut q.user, self.now)?)
        };
        if q.kind.is_empty() {
            q.kind = "subscription".into();
        }
        q.sanitize_error();
        Some((q, id.map(|id| pin(&p.id, &id))))
    }

    fn subscription(
        &self,
        q: &mut Card,
        rows: &[crate::plan::Account],
        tag: &str,
        account_id: &str,
    ) -> Option<Option<String>> {
        let user = user_key(&q.user);
        if !user.is_empty() && user != tag {
            return None;
        }
        let mut matched = rows
            .iter()
            .filter(|a| tag.is_empty() && rows.len() == 1 || user_key(&a.user) == tag)
            .peekable();
        let first = *matched.peek()?;
        let mut count = 0;
        let mut on = false;
        let mut has_seat = account_id.is_empty();
        for row in matched {
            count += 1;
            on |= row.current(self.now.as_millisecond());
            has_seat |= row.id == account_id;
        }
        if !has_seat {
            return None;
        }
        if q.user.is_empty() {
            q.user.clone_from(&first.user);
        }
        q.off = !on;
        q.kind = "subscription".into();
        if count == 1 {
            if !first.label.is_empty() && first.label != first.user {
                q.alias.clone_from(&first.label);
                q.named = true;
            }
            Some(Some(first.id.clone()))
        } else {
            q.alias.clear();
            q.named = false;
            Some(None)
        }
    }
}

fn key_pin(p: &ProviderSettings, tag: &str, user: &mut String, now: Timestamp) -> Option<String> {
    if let Some(("plan" | "balance", digest)) = tag.split_once(' ') {
        let key = p.enabled_keys(now).find(|key| {
            let candidate = format!("{:x}", Sha256::digest(key.secret().as_bytes()));
            candidate.get(..16) == Some(digest)
        })?;
        if p.enabled_keys(now).nth(1).is_none() {
            return user.is_empty().then(|| key.legacy_fingerprint());
        }
        let label = key.label.as_deref().filter(|label| !label.is_empty());
        let mask = legacy_mask(key.secret());
        if !same_name(user, label.unwrap_or(&mask)) {
            return None;
        }
        // The old mask identifies the entry on disk. The public pin is enough
        // to identify an unnamed key without exporting its prefix and suffix.
        if same_name(user, &mask) || same_name(user, key.secret()) {
            user.clear();
        }
        return Some(key.legacy_fingerprint());
    }
    // Other named tags (including AccessKeyID-based service plans) do not
    // identify a generic provider key in the old kept-card inventory.
    if !tag.is_empty() || !user.trim().is_empty() {
        return None;
    }
    let mut keys = p.enabled_keys(now);
    let key = keys.next()?;
    keys.next().is_none().then(|| key.legacy_fingerprint())
}

fn legacy_mask(secret: &str) -> String {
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
