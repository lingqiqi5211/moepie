use super::{Read, ScopedCard, Source, wallets::Groups};
use crate::{live::Frame, own::accounts::pin, plan::Readings};
use moepie_core::{
    clock::Timestamp,
    quotas::{Card, LocatedCard, SeatCard, Store, key, user_key},
};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/quota_ledger_access.rs"]
mod tests;

pub(in crate::own) struct Cached<'a> {
    pub frame: &'a Frame,
    pub accounts: &'a Readings,
    pub store: &'a Store,
    pub ledger: Option<&'a dyn moepie_core::quotas::windows::Ledger>,
    pub now: Timestamp,
    pub peers: &'a [Value],
    pub unrestricted: bool,
    pub pending: RefCell<Vec<(String, String)>>,
}
impl Source for Cached<'_> {
    fn read(&self, query: Read<'_>) -> Vec<Value> {
        self.scoped(query)
            .into_iter()
            .map(|row| row.value)
            .collect()
    }

    fn scoped(&self, query: Read<'_>) -> Vec<ScopedCard> {
        if let Read::History {
            since,
            provider,
            user,
        } = query
        {
            return self
                .store
                .history(since, provider, "", self.now)
                .into_iter()
                .filter_map(|value| self.history(value, user))
                .collect();
        }
        let mut rows: Vec<_> = self
            .visible(&query)
            .into_iter()
            .map(
                |LocalCard {
                     card,
                     pin,
                     owners,
                     account_id,
                     ..
                 }| {
                    let value = if matches!(query, Read::Cards) {
                        json!(card)
                    } else {
                        card.report(self.now)
                    };
                    let mut row = ScopedCard::new(value, owners);
                    if let Some(pin) = pin {
                        row.value["pin"] = json!(pin);
                        if row.owners.is_some() {
                            row.key_id = Some(account_id);
                        }
                    }
                    row
                },
            )
            .collect();
        if matches!(query, Read::Live) && !self.peers.is_empty() {
            rows.extend(
                self.peers
                    .iter()
                    .cloned()
                    .map(|value| ScopedCard::new(value, None)),
            );
            rows.sort_by_key(|row| match row.value["kind"].as_str() {
                Some("plan") => 1,
                Some("balance") => 2,
                _ => 0,
            });
        }
        rows
    }

    fn remote(&self, id: &str) -> bool {
        self.frame
            .generation
            .providers
            .get(id)
            .is_some_and(|p| p.is_remote())
    }

    fn refresh_owners(&self, id: &str, user: &str) -> Option<Vec<String>> {
        if user.trim().is_empty() || self.accounts.accounts.contains_key(id) {
            return None;
        }
        let p = self.frame.generation.providers.get(id)?;
        if p.account_only || p.is_remote() {
            return None;
        }
        let owners: Vec<_> = p
            .enabled_keys(self.now)
            .map(|k| key::key_owner(p, k, self.now))
            .filter(|owner| owner.selects(user))
            .flat_map(|owner| owner.owners)
            .collect();
        if !owners.is_empty() {
            return Some(owners);
        }
        // Team labels come from the account plan, not from a provider key.
        key::account::Source::of(p)
            .filter(|src| src.vendor == key::account::Vendor::Tencent)
            .map(|_| key::account::owners(p, self.now))
    }

    fn refresh(&self, provider: &str, user: &str) {
        self.pending
            .borrow_mut()
            .push((provider.into(), user.into()));
    }
}

struct LocalCard {
    card: Card,
    account_id: String,
    pin: Option<String>,
    owners: Option<Vec<String>>,
    legacy_user: String,
    glm: bool,
}

impl Cached<'_> {
    fn visible(&self, query: &Read<'_>) -> Vec<LocalCard> {
        let located = self
            .store
            .located(self.now, Some(self.frame.generation.serial));
        let groups = self.wallet_groups(&located);
        let mut cards: Vec<_> = located
            .into_iter()
            .filter_map(|row| self.card(row, &groups))
            .collect();
        self.add_balance_notices(&mut cards);
        let serving: HashSet<_> = cards
            .iter()
            .filter(|row| !row.card.off)
            .map(|row| row.card.provider.clone())
            .collect();
        for row in &mut cards {
            row.card.off &= serving.contains(&row.card.provider);
        }
        cards.sort_by_key(|row| match row.card.kind.as_str() {
            "plan" => 1,
            "balance" => 2,
            _ => 0,
        });
        let hidden = if self.unrestricted {
            self.store.reconcile_seats(
                &mut cards
                    .iter_mut()
                    .map(|row| SeatCard {
                        card: &mut row.card,
                        legacy_user: &row.legacy_user,
                        glm: row.glm,
                    })
                    .collect::<Vec<_>>(),
            )
        } else {
            Default::default()
        };
        if self.unrestricted && matches!(query, Read::Kept | Read::Live) {
            self.window_totals(&mut cards, &hidden);
        }
        cards
            .into_iter()
            .enumerate()
            .filter(|(index, _)| !hidden.contains(index))
            .map(|(_, row)| row)
            .collect()
    }

    pub(in crate::own) fn alert_cards(&self) -> Vec<Card> {
        self.visible(&Read::Cards)
            .into_iter()
            .map(|row| row.card)
            .collect()
    }

    fn window_totals(&self, cards: &mut [LocalCard], hidden: &std::collections::BTreeSet<usize>) {
        use moepie_core::quotas::windows::{Report, Target};
        let Some(ledger) = self.ledger else { return };
        let report = Report {
            ledger,
            prices: self.frame.generation.prices.as_ref(),
            store: self.store,
            now: self.now,
        };
        let mut targets = cards
            .iter_mut()
            .enumerate()
            .filter(|(i, _)| !hidden.contains(i))
            .map(|(_, row)| Target {
                card: &mut row.card,
                id: &row.account_id,
            })
            .collect::<Vec<_>>();
        // An unreadable ledger leaves the original quota readings available.
        let _ = report.fill(&mut targets);
    }

    fn add_balance_notices(&self, cards: &mut Vec<LocalCard>) {
        for p in &self.frame.generation.providers.providers {
            if !p.enabled
                || p.account_only
                || p.is_remote()
                || self.accounts.accounts.contains_key(&p.id)
                || self.accounts.unavailable_accounts.contains(&p.id)
                || p.enabled_keys(self.now).next().is_none()
            {
                continue;
            }
            if let Some(mut card) = key::balance_notice(p) {
                cards.retain(|c| c.card.provider != p.id || c.card.kind != "balance");
                key::scrub_card(p, &mut card);
                cards.push(LocalCard {
                    card,
                    account_id: String::new(),
                    pin: None,
                    owners: Some(key::account::owners(p, self.now)),
                    legacy_user: String::new(),
                    glm: false,
                });
            }
        }
    }

    fn history(&self, mut value: Value, wanted: &str) -> Option<ScopedCard> {
        let id = value["provider"].as_str()?;
        let p = self.frame.generation.providers.get(id)?;
        if !p.enabled || p.is_remote() || self.accounts.unavailable_accounts.contains(id) {
            return None;
        }
        let user = value["user"].as_str().unwrap_or_default();
        if p.account_only || self.accounts.accounts.contains_key(id) {
            return (wanted.trim().is_empty() || user_key(wanted) == user_key(user))
                .then_some(ScopedCard::new(value, None));
        }
        if key::account::Source::of(p).is_some() {
            if !wanted.trim().is_empty() && user_key(wanted) != user_key(user) {
                return None;
            }
            if !key::public_label(p, user) {
                value["user"] = json!("");
            }
            key::scrub_value(p, &mut value);
            return Some(ScopedCard::new(
                value,
                Some(key::account::owners(p, self.now)),
            ));
        }
        let owner = key::history_owner(p, user, self.now)?;
        if !owner.selects(wanted) {
            return None;
        }
        if !owner.key.is_empty() {
            value["pin"] = json!(pin(id, &owner.key));
        }
        value["user"] = json!(owner.user);
        key::scrub_value(p, &mut value);
        Some(ScopedCard::new(value, Some(owner.owners)))
    }

    fn wallet_groups(&self, rows: &[LocatedCard]) -> HashMap<&str, Groups> {
        if !self.unrestricted {
            return HashMap::new();
        }
        let providers: HashSet<_> = rows
            .iter()
            .filter(|r| r.card.kind == "balance" && r.card.wide_balance)
            .map(|r| r.card.provider.as_str())
            .collect();
        self.frame
            .generation
            .providers
            .providers
            .iter()
            .filter(|p| providers.contains(p.id.as_str()))
            .map(|p| (p.id.as_str(), Groups::of(self, p, rows, None)))
            .collect()
    }

    fn card(&self, row: LocatedCard, groups: &HashMap<&str, Groups>) -> Option<LocalCard> {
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
        let legacy_user = q.user.clone();
        let mut glm = false;
        let mut stable_id = account_id.clone();
        let (id, owners) = if let Some(rows) = self.accounts.accounts.get(&p.id) {
            (self.subscription(&mut q, rows, tag, &account_id)?, None)
        } else if p.account_only {
            return None;
        } else if let Some(cloud) =
            key::account::Source::of(p).filter(|cloud| cloud.matches_tag(tag))
        {
            if !account_id.is_empty() && account_id != cloud.cache_id() {
                return None;
            }
            q.kind = "plan".into();
            key::scrub_card(p, &mut q);
            (None, Some(key::account::owners(p, self.now)))
        } else {
            if let Some((kind @ ("plan" | "balance"), _)) = tag.split_once(' ') {
                q.kind = kind.into();
            }
            let owner = key::kept_owner(p, tag, &q.user, self.now)?;
            if !account_id.is_empty() && account_id != owner.id {
                return None;
            }
            glm = q.kind == "plan"
                && p.keys
                    .iter()
                    .find(|k| k.id == owner.id)
                    .and_then(|k| key::Source::of(p, k, key::Kind::Plan).ok().flatten())
                    .is_some_and(|source| source.is_glm());
            stable_id = owner.id.clone();
            q.user = owner.user;
            q.shared_balance = groups
                .get(provider)
                .filter(|_| q.kind == "balance")
                .and_then(|group| group.public_leader(&owner.id))
                .unwrap_or_default()
                .to_owned();
            key::scrub_card(p, &mut q);
            (Some(owner.key), Some(owner.owners))
        };
        if q.kind.is_empty() {
            q.kind = "subscription".into();
        }
        q.sanitize_error();
        Some(LocalCard {
            account_id: if owners.is_none() {
                id.clone().unwrap_or_default()
            } else {
                stable_id
            },
            card: q,
            pin: id.map(|id| pin(&p.id, &id)),
            owners,
            legacy_user,
            glm,
        })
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
        if user.is_empty() {
            q.user.clone_from(&first.user);
        }
        q.off = !on;
        q.kind = "subscription".into();
        if count == 1 {
            self.store.project_daily(q, &first.id, self.now);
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
