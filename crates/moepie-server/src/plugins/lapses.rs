use super::{Runtime, Stamp, stamp};
use moepie_core::plugins::{SignIn, Snapshot, listed::Published, projection::MovedLapse};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
pub(super) struct Lapses {
    file: Stamp,
    settled: BTreeMap<(String, String, String), SignIn>,
    moved: Vec<MovedLapse>,
    replacement: Option<Snapshot>,
}

impl Lapses {
    pub fn listener_moved(&mut self, rows: &Published) {
        rows.carry_sign_in_for_move(&mut self.moved, self.replacement.take().as_ref());
    }

    pub fn replacement_started(&mut self, host: Option<Snapshot>) {
        self.replacement = host.filter(|_| self.has_moved());
        if self.replacement.is_none() {
            self.moved.clear();
        }
    }

    pub fn cancel_move(&mut self) {
        self.moved.clear();
        self.replacement = None;
    }

    pub fn has_moved(&self) -> bool {
        !self.moved.is_empty()
    }

    pub fn relisted(&mut self) {
        self.file = None;
        self.settled.clear();
    }

    pub async fn apply_moved(
        &mut self,
        rows: Arc<Published>,
        runtime: &Runtime,
        serving: impl Fn() -> bool + Send + 'static,
    ) -> bool {
        if self.moved.is_empty() {
            self.replacement = None;
            return false;
        }
        if !rows.answered() || !serving() {
            return false;
        }
        if self
            .replacement
            .as_ref()
            .is_none_or(|host| !rows.same_lapse_host(host))
        {
            self.cancel_move();
            return false;
        }
        let root = runtime.root.clone();
        let clock = runtime.clock.clone();
        let mut pending = std::mem::take(&mut self.moved);
        let Ok((pending, changed)) = tokio::task::spawn_blocking(move || {
            let mut changed = false;
            pending.retain(|notice| {
                match rows.note_moved_sign_in(&root, clock.clone(), notice, &serving) {
                    Ok(None) => true,
                    Ok(Some(wrote)) => {
                        changed |= wrote;
                        false
                    }
                    Err(_) => false,
                }
            });
            (pending, changed)
        })
        .await
        else {
            self.cancel_move();
            return false;
        };
        self.moved = pending;
        if self.moved.is_empty() {
            self.replacement = None;
        }
        if changed {
            self.relisted();
        }
        changed
    }

    pub async fn apply(
        &mut self,
        rows: Arc<Published>,
        runtime: &Runtime,
        serving: impl Fn() -> bool + Send + 'static,
    ) -> bool {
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
                if let Ok(wrote) = rows.note_sign_in(&root, clock.clone(), &notice, &serving) {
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
