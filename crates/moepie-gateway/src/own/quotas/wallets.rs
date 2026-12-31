use super::{Scope, cached::Cached};
use moepie_core::{
    providers::ProviderSettings,
    quotas::{LocatedCard, key},
};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(in crate::own) struct Groups(HashMap<String, Leader>);

struct Leader {
    id: String,
    user: String,
}

impl Groups {
    pub(in crate::own) fn of(
        source: &Cached<'_>,
        p: &ProviderSettings,
        rows: &[LocatedCard],
        scope: Option<&Scope<'_>>,
    ) -> Self {
        let now = source.now;
        let by_tag: HashMap<_, _> = rows
            .iter()
            .filter(|row| {
                row.card.provider == p.id && row.card.kind == "balance" && row.card.from.is_empty()
            })
            .map(|row| (row.tag.as_str(), row))
            .collect();
        let candidates: Vec<_> = p
            .enabled_keys(now)
            .filter_map(|k| {
                let tag = key::key_tag(key::Kind::Balance, k);
                let row = by_tag.get(format!("{}/{}", p.id, tag).as_str())?;
                let owner = key::kept_owner(p, &tag, &row.card.user, now)?;
                if !row.account_id.is_empty() && row.account_id != owner.id
                    || scope.is_some_and(|scope| !scope.key(&p.id, &owner.owners))
                {
                    return None;
                }
                Some((owner, &row.card))
            })
            .collect();
        let cards: Vec<_> = candidates.iter().map(|(_, card)| *card).collect();
        let result = source.store.balance_groups(&cards);
        Self(
            result
                .into_iter()
                .zip(&candidates)
                .filter_map(|(group, (owner, _))| {
                    let (leader, _) = &candidates[group?];
                    Some((
                        owner.id.clone(),
                        Leader {
                            id: leader.id.clone(),
                            user: leader.user.clone(),
                        },
                    ))
                })
                .collect(),
        )
    }

    pub(super) fn public_leader(&self, id: &str) -> Option<&str> {
        self.0.get(id).map(|leader| leader.user.as_str())
    }

    pub(in crate::own) fn selection(
        &self,
        p: &ProviderSettings,
        now: moepie_core::clock::Timestamp,
        user: &str,
    ) -> HashSet<String> {
        let leaders: HashSet<_> = p
            .enabled_keys(now)
            .filter_map(|k| {
                let leader = self.0.get(&k.id)?;
                (k.id == leader.id && key::key_owner(p, k, now).selects(user)).then_some(&leader.id)
            })
            .collect();
        self.0
            .iter()
            .filter(|(_, leader)| leaders.contains(&leader.id))
            .map(|(id, _)| id.clone())
            .collect()
    }
}
