use super::{MIB, codec::Detail};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};
use tokio::time::Instant;

const CAPACITY: usize = 256 * MIB;
const ENTRIES: usize = 8192;
const IDLE: Duration = Duration::from_secs(3600);

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) struct Key([u8; 32]);

impl Key {
    pub(super) fn new(url: &str, detail: Detail) -> Self {
        let mut hash = Sha256::new();
        hash.update([u8::from(detail == Detail::Original)]);
        hash.update(url);
        Self(hash.finalize().into())
    }
}

type Value = Option<Arc<str>>;

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<Key, (Instant, Value)>,
    order: BTreeSet<(Instant, Key)>,
    bytes: usize,
}

impl Cache {
    pub(super) fn get(&mut self, key: Key, now: Instant) -> Option<Value> {
        let (used, value) = self.entries.get_mut(&key)?;
        self.order.remove(&(*used, key));
        *used = now;
        self.order.insert((now, key));
        Some(value.clone())
    }

    pub(super) fn put(&mut self, key: Key, now: Instant, value: Value) {
        let bytes = value.as_ref().map_or(0, |v| v.len());
        if bytes > CAPACITY || self.entries.contains_key(&key) {
            return;
        }
        while self.bytes + bytes > CAPACITY || self.entries.len() >= ENTRIES {
            self.evict();
        }
        self.bytes += bytes;
        self.order.insert((now, key));
        self.entries.insert(key, (now, value));
    }

    pub(super) fn prune(&mut self, now: Instant) {
        while self
            .order
            .first()
            .is_some_and(|(used, _)| now.duration_since(*used) >= IDLE)
        {
            self.evict();
        }
    }

    fn evict(&mut self) {
        if let Some((_, key)) = self.order.pop_first() {
            if let Some((_, Some(value))) = self.entries.remove(&key) {
                self.bytes -= value.len();
            }
        }
    }
}
