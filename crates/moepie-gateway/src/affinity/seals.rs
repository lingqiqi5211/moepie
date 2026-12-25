//! In-memory only. Keep up to 4096 conversation/account pairs for 30 days
//! after their last refusal. Each holds at most 4096 distinct seal digests.
use super::{Affinity, LIMIT, Recent, policy::upstream};
use crate::{plan::Candidate, session::SessionKey};
use serde::Deserialize;
use serde_json::value::{RawValue, to_raw_value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    sync::Arc,
};

type Hash = [u8; 32];
type Owner = (SessionKey, Hash);
pub(super) type Refusals = Recent<Arc<Vec<Hash>>, Owner>;

#[derive(PartialEq, Eq, Clone, Copy)]
pub enum SealKind {
    Reasoning,
    Compaction,
}

fn owner(key: SessionKey, c: &Candidate) -> Owner {
    let mut h = Sha256::new();
    h.update((c.row.key.len() as u64).to_be_bytes());
    h.update(&c.row.key);
    h.update(upstream(c, &c.row.member.model));
    (key, h.finalize().into())
}

fn seal(item: &RawValue) -> Option<(SealKind, Hash)> {
    #[derive(Deserialize)]
    struct Item {
        r#type: String,
        encrypted_content: String,
    }
    let item: Item = serde_json::from_str(item.get()).ok()?;
    let kind = match item.r#type.as_str() {
        "reasoning" => SealKind::Reasoning,
        "compaction" | "compaction_summary" => SealKind::Compaction,
        _ => return None,
    };
    if item.encrypted_content.is_empty() {
        return None;
    }
    Some((kind, Sha256::digest(item.encrypted_content).into()))
}

impl Affinity {
    /// Record only the class of items removed for this retry.
    pub fn refused(&self, key: SessionKey, c: &Candidate, body: &[u8], refusal: (SealKind, i64)) {
        #[derive(Deserialize)]
        struct Request<'a> {
            #[serde(borrow)]
            input: Vec<&'a RawValue>,
        }
        let Ok(request) = serde_json::from_slice::<Request>(body) else {
            return;
        };
        let (kind, now) = refusal;
        let mut known = HashSet::new();
        let mut latest: Vec<_> = request
            .input
            .into_iter()
            .rev()
            .filter_map(seal)
            .filter_map(|(k, h)| (kind == k && known.insert(h)).then_some(h))
            .take(LIMIT)
            .collect();
        if latest.is_empty() {
            return;
        }
        let id = owner(key, c);
        let mut t = self.lock();
        if let Some(previous) = t.refused.get(id, now) {
            latest.extend(
                previous
                    .iter()
                    .copied()
                    .filter(|h| known.insert(*h))
                    .take(LIMIT - latest.len()),
            );
        }
        t.refused.put(id, now, Arc::new(latest));
    }

    /// None means send the original bytes. Unknown items, unsealed summaries
    /// and opaque numeric values are kept verbatim when rebuilding input.
    pub fn without_refused(
        &self,
        key: SessionKey,
        c: &Candidate,
        body: &[u8],
        now: i64,
    ) -> Option<Vec<u8>> {
        let id = owner(key, c);
        let previous = self.lock().refused.get(id, now)?.clone();
        let refused: HashSet<_> = previous.iter().copied().collect();
        let mut fields: BTreeMap<String, &RawValue> = serde_json::from_slice(body).ok()?;
        let mut items: Vec<&RawValue> = serde_json::from_str(fields.get("input")?.get()).ok()?;
        let count = items.len();
        items.retain(|item| !seal(item).is_some_and(|(_, h)| refused.contains(&h)));
        if items.len() == count {
            return None;
        }
        let kept = to_raw_value(&items).ok()?;
        fields.insert("input".into(), &kept);
        serde_json::to_vec(&fields).ok()
    }
}
