//! Immutable completed turns can be forked after their child and D1 lease
//! have been returned. Each branch has a new CLI session in the same workspace.
use super::{
    Invocation, Proxy,
    history::{History, Scope, Settings},
    launch::{self, Workspace},
    transcript,
};
use moepie_core::accounts::claude::Run;
use moepie_protocol::{
    Protocol,
    ir::{Content, Role},
    reply::{ReplyMeta, Translation},
};
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{task::JoinHandle, time::Instant};

const KEEP: Duration = Duration::from_secs(5 * 60);
const CAPACITY: usize = 64;

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/claude_bridge_sessions.rs"]
mod tests;

#[derive(Clone, Eq, PartialEq)]
struct Key {
    scope: Scope,
    settings: Settings,
    history: History,
}

impl Key {
    fn at(call: &Invocation, history: History) -> Self {
        Self {
            scope: Scope::of(call),
            settings: Settings::of(&call.request),
            history,
        }
    }
}

#[derive(Default)]
pub(super) struct Shelf(Mutex<State>);

#[derive(Default)]
struct State {
    entries: VecDeque<Entry>,
    epoch: Arc<()>,
    closed: bool,
}

struct Entry {
    key: Key,
    saved: Arc<Saved>,
    due: Instant,
    expiry: JoinHandle<()>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.expiry.abort();
    }
}

type Identity = Box<dyn Fn(&Run) -> bool + Send + Sync>;

pub(super) struct Saved {
    pub work: Arc<Workspace>,
    pub file: transcript::Saved,
    identity: Identity,
    proxy: Weak<dyn Proxy>,
}

impl Saved {
    pub(super) fn new(
        work: Arc<Workspace>,
        file: transcript::Saved,
        identity: impl Fn(&Run) -> bool + Send + Sync + 'static,
        call: &Invocation,
    ) -> Self {
        Self {
            file,
            work,
            identity: Box::new(identity),
            proxy: Arc::downgrade(&call.proxy),
        }
    }

    fn verified(&self, call: &Invocation, run: &Run) -> bool {
        self.proxy
            .upgrade()
            .is_some_and(|proxy| Arc::ptr_eq(&proxy, &call.proxy))
            && (self.identity)(run)
            && self.work.reusable()
            && self.file.unchanged()
    }
}

pub(super) struct Publication {
    shelf: Arc<Shelf>,
    key: Key,
    saved: Saved,
    epoch: Arc<()>,
}

impl Publication {
    pub(super) fn publish(self) {
        self.shelf.put(self.key, self.saved, &self.epoch);
    }
}

impl Shelf {
    pub(super) fn pending(
        self: &Arc<Self>,
        call: &Invocation,
        history: History,
        saved: Saved,
        epoch: Arc<()>,
    ) -> Publication {
        Publication {
            shelf: self.clone(),
            key: Key::at(call, history),
            saved,
            epoch,
        }
    }

    pub(super) fn epoch(&self) -> Arc<()> {
        self.0.lock().unwrap().epoch.clone()
    }

    pub(super) fn find(&self, call: &Invocation, run: &Run) -> Option<Arc<Saved>> {
        self.find_at(call, run, |work| work.guest_path().is_none())
    }

    #[cfg(windows)]
    pub(super) fn find_guest(
        &self,
        call: &Invocation,
        run: &Run,
        guest: &super::wsl::Identity,
    ) -> Option<Arc<Saved>> {
        self.find_at(call, run, |work| work.matches_guest(guest))
    }

    fn find_at(
        &self,
        call: &Invocation,
        run: &Run,
        accepts: impl Fn(&Workspace) -> bool,
    ) -> Option<Arc<Saved>> {
        let (last, prefix) = call.request.turns.split_last()?;
        if prefix.is_empty() || last.role != Role::User || !eligible(call) {
            return None;
        }
        let key = Key::at(call, History::of(prefix));
        let saved = self
            .0
            .lock()
            .unwrap()
            .entries
            .iter()
            .find(|entry| {
                entry.key == key && entry.due > Instant::now() && accepts(&entry.saved.work)
            })?
            .saved
            .clone();
        saved.verified(call, run).then_some(saved)
    }

    fn put(self: &Arc<Self>, key: Key, saved: Saved, epoch: &Arc<()>) {
        let saved = Arc::new(saved);
        let due = Instant::now() + KEEP;
        let mut state = self.0.lock().unwrap();
        if state.closed || !Arc::ptr_eq(epoch, &state.epoch) {
            return;
        }
        let entries = &mut state.entries;
        let expiry = tokio::spawn({
            let shelf = Arc::downgrade(self);
            let saved = Arc::downgrade(&saved);
            async move {
                tokio::time::sleep_until(due).await;
                if let Some(shelf) = shelf.upgrade() {
                    let mut state = shelf.0.lock().unwrap();
                    let entries = &mut state.entries;
                    let at = entries
                        .iter()
                        .position(|entry| saved.as_ptr() == Arc::as_ptr(&entry.saved));
                    let expired = at.and_then(|at| entries.remove(at));
                    drop(state);
                    drop(expired);
                }
            }
        });
        let replaced = entries
            .iter()
            .position(|entry| entry.key == key)
            .and_then(|at| entries.remove(at));
        let oldest = (entries.len() >= CAPACITY).then(|| entries.pop_front());
        entries.push_back(Entry {
            key,
            saved,
            due,
            expiry,
        });
        drop(state);
        drop((replaced, oldest));
    }

    pub(super) fn clear(&self) {
        self.reset(false);
    }

    pub(super) fn close(&self) {
        self.reset(true);
    }

    fn reset(&self, close: bool) {
        let mut state = self.0.lock().unwrap();
        state.closed |= close;
        state.epoch = Arc::new(());
        let entries = std::mem::take(&mut state.entries);
        drop(state);
        drop(entries);
    }
}

pub(super) fn eligible(call: &Invocation) -> bool {
    !launch::has_tools(&call.request)
        && call.request.format.is_none()
        && call.request.turns.iter().all(|turn| {
            turn.parts.iter().all(|part| {
                matches!(part.content, Content::Text(_) | Content::Image { .. })
                    && part.cache.is_none()
            })
        })
}

pub(super) struct Evidence {
    read: Translation,
    body: Vec<u8>,
    failed: bool,
}

impl Evidence {
    pub(super) fn new(call: &Invocation) -> Self {
        Self {
            read: Translation::new(
                Protocol::Messages,
                Protocol::Messages,
                ReplyMeta::new(&call.model, "", 0),
                false,
            ),
            body: Vec::new(),
            failed: false,
        }
    }

    pub(super) fn add(&mut self, bytes: &[u8]) {
        if !self.failed && self.read.read(Some(bytes), &mut self.body).is_err() {
            self.failed = true;
        }
    }

    pub(super) fn complete(&self, call: &Invocation) -> Option<History> {
        if self.failed || !self.read.complete() {
            return None;
        }
        let reply: Value = serde_json::from_slice(&self.body).ok()?;
        let blocks = reply["content"].as_array()?;
        if blocks.is_empty() || blocks.iter().any(|block| block["type"] != "text") {
            return None;
        }
        History::of(&call.request.turns).assistant(&reply)
    }
}
