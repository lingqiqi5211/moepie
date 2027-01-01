//! Project local answer times onto already authorized response copies.
use super::{ScopedCard, field};
use crate::Services;
use moepie_core::{clock::Timestamp, outage::Served};
use serde_json::json;

impl ScopedCard {
    fn local(&self) -> bool {
        field(&self.value, "from").is_empty() && !field(&self.value, "provider").contains('/')
    }

    fn answered(&self, served: &Served, now: Timestamp) -> Option<Timestamp> {
        if !self.local() {
            return None;
        }
        let provider = field(&self.value, "provider");
        let by_key = |id: &str| served.last(&Served::id(provider, "", id), now);
        // A redacted name can be empty even on a multi-key provider. Never
        // substitute another key's activity for the key behind this pin.
        if let Some(id) = &self.key_id {
            return by_key(id);
        }
        if let Some(owners) = &self.owners {
            return owners.iter().filter_map(|id| by_key(id)).max();
        }
        let user = field(&self.value, "user");
        served.last(&Served::id(provider, user, ""), now)
    }
}

pub(super) fn stamp(rows: &mut [ScopedCard], services: &Services, now: Timestamp, report: bool) {
    // Read a single snapshot. Never serialize JSON while holding the routing lock.
    let times = services.with(|_, served| {
        rows.iter()
            .map(|row| row.answered(served, now))
            .collect::<Vec<_>>()
    });
    let latest = times.iter().flatten().copied().max();
    for (row, time) in rows.iter_mut().zip(times) {
        let Some(fields) = row.value.as_object_mut() else {
            continue;
        };
        fields.remove("last");
        fields.remove("lastServedAt");
        if let Some(at) = time {
            fields.insert("lastServedAt".into(), json!(at.to_string()));
            if report && time == latest {
                fields.insert("last".into(), json!(true));
            }
        }
    }
}
