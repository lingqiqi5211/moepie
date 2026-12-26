//! Listener-local reasoning for a tool loop. Retain neither keys nor prompts.
//! Expire after six hours on access, evict oldest replies at 4096 entries or
//! 32 MiB including call metadata. Any reused ID retires its entire reply.
use crate::{chat::Ask, lineage};
use axum::http::HeaderMap;
use moepie_core::providers::Provider;
use moepie_protocol::quirks;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::time::Instant;

const TTL: Duration = Duration::from_secs(6 * 3600);
const MAX: usize = 4096;
const BYTES: usize = 32 << 20;
const ONE: usize = 1 << 20;
pub(super) const WHOLE: usize = 8 << 20;
type Id = [u8; 32];
fn add(hash: &mut Sha256, value: &[u8]) {
    hash.update(value.len().to_be_bytes());
    hash.update(value);
}
// Take the digest before socket turns discard credentials. Do not put it in
// the headers forwarded to providers.
pub(crate) fn caller(headers: &HeaderMap) -> Id {
    let mut hash = Sha256::new();
    for key in [
        "authorization",
        "x-api-key",
        "api-key",
        "x-goog-api-key",
        "user-agent",
        "originator",
    ] {
        add(&mut hash, key.as_bytes());
        for value in headers.get_all(key) {
            add(&mut hash, value.as_bytes());
        }
    }
    hash.finalize().into()
}
fn scope(ask: &Ask<'_>, provider: &str, credential: Option<&str>) -> Id {
    let mut hash = Sha256::new();
    hash.update(ask.socket_caller.unwrap_or_else(|| caller(ask.headers)));
    add(&mut hash, provider.as_bytes());
    add(&mut hash, credential.unwrap_or_default().as_bytes());
    let mut explicit = false;
    for k in lineage::allowed()
        .filter(|k| *k != "x-codex-turn-metadata")
        .chain(["thread-id", "conversation_id"])
    {
        for v in ask.headers.get_all(k) {
            if !v.as_bytes().is_empty() {
                add(&mut hash, k.as_bytes());
                add(&mut hash, v.as_bytes());
                explicit |= lineage::session_header(k);
            }
        }
    }
    if !explicit {
        add(&mut hash, quirks::conversation_seed(ask.body).as_bytes());
    }
    hash.finalize().into()
}
fn key(scope: Id, id: &str) -> Id {
    Sha256::new()
        .chain_update(scope)
        .chain_update(id)
        .finalize()
        .into()
}

#[derive(Default, Clone)]
pub(super) struct Recall(Arc<Mutex<Store>>);
#[derive(Default)]
struct Store {
    seq: u64,
    bytes: usize,
    entries: BTreeMap<u64, Entry>,
    by_id: HashMap<Id, (Id, u64)>,
}
struct Entry {
    at: Instant,
    ids: Vec<Id>,
    text: Arc<str>,
}
impl Entry {
    fn cost(&self) -> usize {
        self.text.len() + self.ids.len() * 160 + 128
    }
}
impl Store {
    fn remove(&mut self, seq: u64) {
        if let Some(e) = self.entries.remove(&seq) {
            self.bytes -= e.cost();
            for id in e.ids {
                self.by_id.remove(&id);
            }
        }
    }
    fn expire(&mut self, now: Instant) {
        while let Some((&seq, e)) = self.entries.first_key_value() {
            if self.entries.len() <= MAX && self.bytes <= BYTES && now.duration_since(e.at) < TTL {
                break;
            }
            self.remove(seq);
        }
    }
    fn save(&mut self, now: Instant, text: Arc<str>, calls: HashMap<Id, Id>) {
        if text.len() > ONE || text.trim().is_empty() || calls.is_empty() {
            return;
        }
        self.seq += 1;
        let entry = Entry {
            at: now,
            ids: calls.keys().copied().collect(),
            text,
        };
        for (id, name) in calls {
            if let Some(&(_, old)) = self.by_id.get(&id) {
                self.remove(old);
            }
            self.by_id.insert(id, (name, self.seq));
        }
        self.bytes += entry.cost();
        self.entries.insert(self.seq, entry);
        self.expire(now);
    }
    fn get(&mut self, now: Instant, id: Id, name: Id) -> Option<Arc<str>> {
        self.expire(now);
        let &(expected, seq) = self.by_id.get(&id)?;
        (name == expected).then(|| self.entries[&seq].text.clone())
    }
}

pub(super) struct Tap {
    store: Recall,
    scope: Id,
    text: String,
    calls: HashMap<u64, (Id, Option<Id>)>,
    over: bool,
}
impl Recall {
    pub fn begin(&self, ask: &Ask<'_>, provider: &Provider) -> Tap {
        self.tap(scope(ask, &provider.id, provider.key()))
    }
    fn tap(&self, scope: Id) -> Tap {
        Tap {
            store: self.clone(),
            scope,
            text: String::new(),
            calls: HashMap::new(),
            over: false,
        }
    }
}
impl Tap {
    pub fn restore(&self, body: Vec<u8>, now: Instant) -> Vec<u8> {
        if self.store.0.lock().unwrap().entries.is_empty() {
            return body;
        }
        quirks::recall(body, |id, name| {
            let (id, name) = (key(self.scope, id), Sha256::digest(name).into());
            self.store.0.lock().unwrap().get(now, id, name)
        })
    }
    pub fn observe(&mut self, v: &Value) {
        if self.over {
            return;
        }
        for choice in v["choices"].as_array().into_iter().flatten() {
            if choice["index"].as_u64().unwrap_or_default() != 0 {
                continue;
            }
            let m = choice.get("delta").unwrap_or(&choice["message"]);
            let part = m["reasoning_content"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| m["reasoning"].as_str())
                .unwrap_or_default();
            if part.len() > ONE - self.text.len() {
                self.over = true;
                return;
            }
            self.text.push_str(part);
            for (pos, c) in m["tool_calls"].as_array().into_iter().flatten().enumerate() {
                let slot = c["index"].as_u64().unwrap_or(pos as u64);
                let id = c["id"].as_str().unwrap_or_default();
                if !id.is_empty() {
                    self.calls
                        .entry(slot)
                        .or_insert_with(|| (key(self.scope, id), None));
                    if self.calls.len() > MAX {
                        self.over = true;
                        return;
                    }
                }
                if let Some((_, name @ None)) = self.calls.get_mut(&slot)
                    && let Some(s) = c["function"]["name"].as_str().filter(|s| !s.is_empty())
                {
                    *name = Some(Sha256::digest(s).into());
                }
            }
        }
    }
    pub fn restart_stream(&mut self) {
        // The decoder never published calls without a name. Their indices
        // can be reused by unrelated calls on the next connection.
        self.calls.retain(|_, (_, name)| name.is_some());
    }
    pub fn finish(self, now: Instant) {
        if self.over || self.calls.is_empty() {
            return;
        }
        let calls = self
            .calls
            .into_values()
            .filter_map(|(id, name)| Some((id, name?)))
            .collect();
        let text = self.text.into();
        self.store.0.lock().unwrap().save(now, text, calls);
    }
}

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/recall.rs"]
mod tests;
