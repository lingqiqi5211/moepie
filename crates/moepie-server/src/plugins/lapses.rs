use super::{Runtime, Stamp, stamp};
use moepie_core::plugins::{SignIn, listed::Published};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
pub(super) struct Lapses {
    file: Stamp,
    settled: BTreeMap<(String, String, String), SignIn>,
}

impl Lapses {
    pub async fn apply(&mut self, rows: Arc<Published>, runtime: &Runtime) -> bool {
        let notices = rows.take_sign_in();
        if notices.is_empty() {
            return false;
        }
        let root = runtime.root.clone();
        let clock = runtime.clock.clone();
        let mut state = std::mem::take(self);
        let Ok((next, changed)) = tokio::task::spawn_blocking(move || {
            let logins = root.join("logins.json");
            let current = stamp(&logins);
            if current != state.file {
                state.settled.clear();
                state.file = current;
            }
            let mut changed = false;
            for notice in notices {
                let key = (
                    notice.provider.clone(),
                    notice.account.clone(),
                    notice.binding().to_owned(),
                );
                if state.settled.get(&key) == Some(&notice.said) {
                    continue;
                }
                if let Ok(wrote) = rows.note_sign_in(&root, clock.clone(), &notice) {
                    if wrote {
                        state.settled.clear();
                        changed = true;
                        // Recheck on the next batch. A concurrent explicit edit
                        // may have replaced the file immediately after ours.
                        state.file = None;
                    }
                    state.settled.insert(key, notice.said);
                }
            }
            (state, changed)
        })
        .await
        else {
            return false;
        };
        *self = next;
        changed
    }
}
