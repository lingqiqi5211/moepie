//! Per-listener HTTP history. A socket also has two private handles, even
//! when its POST says store:false. Only stored POST replies enter this index.
use crate::access::BODY_LIMIT;
use crate::state::Credential as Route;
use axum::{
    body::{Body, Bytes},
    http::StatusCode,
    response::Response,
};
use futures_util::StreamExt;
use moepie_core::providers::Provider;
use moepie_protocol::continuation::{Event, Events, Input, Items, Response as Reply};
use serde_json::value::RawValue;
use std::{
    collections::{BTreeMap, HashMap},
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const CAP: usize = 256 << 20;
const TTL: Duration = Duration::from_secs(6 * 3600);
const REPLY_MAX: usize = 64 << 20;

impl Route {
    fn of(p: &Provider) -> Option<Self> {
        let url = p.responses.as_ref()?;
        let host = url.host_str()?;
        if !moepie_protocol::quirks::stores_responses(
            host,
            url.path(),
            p.chat.as_ref().and_then(|u| u.host_str()),
        ) {
            return None;
        }
        Some(Self::new(
            &p.id,
            p.key().unwrap_or_default().as_bytes(),
            url,
        ))
    }
}

type Key = (Option<IpAddr>, Arc<str>, Option<Arc<str>>);
fn key(peer: IpAddr, id: &str) -> Key {
    ((!peer.is_loopback()).then_some(peer), id.into(), None)
}

struct Entry {
    input: Vec<Items>,
    route: Option<Route>,
    created: Instant,
    order: u64,
}
#[derive(Default)]
struct Store {
    entries: HashMap<Key, Entry>,
    lru: BTreeMap<u64, Key>,
    serial: u64,
    // Count a segment until its last cached reference is evicted. In-flight
    // requests can outlive their cache entry and later reinsert that segment.
    uses: HashMap<usize, usize>,
    bytes: usize,
}
impl Store {
    fn remove(&mut self, k: &Key) {
        let Some(t) = self.entries.remove(k) else {
            return;
        };
        self.lru.remove(&t.order);
        self.bytes -= Self::metadata(k, &t);
        for segment in t.input {
            let addr = segment.bytes().as_ptr() as usize;
            let n = self.uses.get_mut(&addr).expect("indexed segment");
            *n -= 1;
            if *n == 0 {
                self.uses.remove(&addr);
                self.bytes -= segment.bytes().len();
            }
        }
    }
    fn metadata(k: &Key, t: &Entry) -> usize {
        // Charge the handles and references as well. Even empty turns and
        // long chains with tiny inputs must consume a finite budget.
        384 + k.1.len()
            + k.2.as_deref().map_or(0, str::len)
            + t.input.capacity() * size_of::<Items>()
            + t.route.as_ref().map_or(0, |r| r.provider.len())
    }
    fn get(&mut self, k: &Key, now: Instant) -> Option<(Vec<Items>, Option<Route>)> {
        let t = self.entries.get_mut(k)?;
        if now.duration_since(t.created) > TTL {
            self.remove(k);
            return None;
        }
        self.serial += 1;
        self.lru.remove(&t.order);
        t.order = self.serial;
        self.lru.insert(t.order, k.clone());
        Some((t.input.clone(), t.route.clone()))
    }
    fn put(&mut self, k: Key, mut t: Entry, own: usize, cap: usize) {
        if own > cap / 2 {
            return;
        }
        self.remove(&k);
        let now = t.created;
        self.serial += 1;
        t.order = self.serial;
        self.bytes += Self::metadata(&k, &t);
        for segment in &t.input {
            let n = self
                .uses
                .entry(segment.bytes().as_ptr() as usize)
                .or_default();
            if *n == 0 {
                self.bytes += segment.bytes().len();
            }
            *n += 1;
        }
        self.lru.insert(t.order, k.clone());
        self.entries.insert(k, t);
        while let Some((_, oldest)) = self.lru.first_key_value() {
            if self.bytes <= cap && now.duration_since(self.entries[oldest].created) <= TTL {
                break;
            }
            self.remove(&oldest.clone());
        }
    }
}

#[derive(Default, Clone)]
pub(super) struct History(Arc<Mutex<Store>>, Option<Arc<str>>);
#[derive(Clone)]
pub(super) struct Pending {
    history: History,
    peer: IpAddr,
    items: Vec<Items>,
    own: usize,
    previous: Option<(String, Route, usize)>,
}
impl History {
    pub fn scoped(&self, caller: Option<&moepie_core::access::Identity>) -> Self {
        Self(self.0.clone(), caller.map(|c| Arc::from(c.key_id.as_str())))
    }
    fn index(&self, peer: IpAddr, id: &str) -> Key {
        match &self.1 {
            Some(owner) => (None, id.into(), Some(owner.clone())),
            None => key(peer, id),
        }
    }
    // Restore before Request::parse, model selection, repairs or translation.
    pub fn begin(&self, peer: IpAddr, body: Bytes) -> Option<(Bytes, Option<Pending>)> {
        let Some(q) = Input::parse(&body) else {
            return Some((body, None));
        };
        let id = q.previous().unwrap_or_default();
        if id.is_empty() && !q.store() {
            return Some((body, None));
        }
        let Some(fresh) = q.fresh() else {
            return Some((body, None));
        };
        let found = if id.is_empty() {
            None
        } else {
            self.0
                .lock()
                .expect("history")
                .get(&self.index(peer, &id), Instant::now())
        };
        let known = found.is_some();
        let (mut items, route) = found.unwrap_or_default();
        let previous = route.map(|route| (id, route, fresh.count));
        let own = fresh.bytes().len();
        if fresh.count != 0 {
            items.push(fresh);
        }
        let keep = q.store() && (own <= CAP / 2 || previous.is_some());
        let body = if known {
            Bytes::from(q.expand(&items, false, BODY_LIMIT)?)
        } else {
            body
        };
        let pending = keep.then(|| Pending {
            history: self.clone(),
            peer,
            items,
            own,
            previous,
        });
        Some((body, pending))
    }
}
impl Pending {
    pub fn delta(&self, p: &Provider, body: &[u8]) -> Option<Vec<u8>> {
        let (id, route, fresh) = self.previous.as_ref()?;
        if &Route::of(p)? != route {
            return None;
        }
        Input::parse(body)?.delta(id, self.items.iter().map(|v| v.count).sum(), *fresh)
    }
    fn save(
        mut self,
        reply: Reply<'_>,
        route: Option<Route>,
        done: BTreeMap<usize, Box<RawValue>>,
    ) {
        if reply.id.is_empty() || matches!(reply.status.as_str(), "failed" | "cancelled") {
            return;
        }
        let Some(mut output) = reply.items() else {
            return;
        };
        if output.count == 0 && !done.is_empty() {
            output = Items::from_items(done.values().map(Box::as_ref));
        }
        let own = self.own + output.bytes().len();
        if output.count != 0 {
            self.items.push(output);
        }
        let entry = Entry {
            input: self.items,
            route,
            created: Instant::now(),
            order: 0,
        };
        self.history.0.lock().expect("history").put(
            self.history.index(self.peer, &reply.id),
            entry,
            own,
            CAP,
        );
    }
    pub fn capture(self, response: Response, native: Option<&Provider>) -> Response {
        if response.status() != StatusCode::OK || self.own > CAP / 2 {
            return response;
        }
        let (parts, body) = response.into_parts();
        let stream = parts
            .headers
            .get("content-type")
            .is_some_and(|v| v == "text/event-stream");
        let mut capture = Some(Capture {
            pending: self,
            route: native.and_then(Route::of),
            remaining: REPLY_MAX,
            events: Events::default(),
            done: BTreeMap::new(),
        });
        // Non-streamed Responses have already been assembled by the codec.
        // Observe each chunk before returning it so the next request can use
        // an ID as soon as the terminal event reaches the client.
        let body = body.into_data_stream().inspect(move |chunk| {
            if let Ok(bytes) = chunk {
                Capture::observe(&mut capture, bytes, stream);
            }
        });
        Response::from_parts(parts, Body::from_stream(body))
    }
}
struct Capture {
    pending: Pending,
    route: Option<Route>,
    remaining: usize,
    events: Events,
    done: BTreeMap<usize, Box<RawValue>>,
}
impl Capture {
    fn observe(slot: &mut Option<Self>, bytes: &[u8], stream: bool) {
        let Some(mut c) = slot.take() else { return };
        if bytes.len() > c.remaining {
            return;
        }
        c.remaining -= bytes.len();
        if !stream {
            if let Ok(reply) = serde_json::from_slice(bytes) {
                c.pending.save(reply, c.route, c.done);
            }
            return;
        }
        let mut end = None;
        let mut failed = false;
        let ok = c.events.feed(Some(bytes), |kind, data| {
            let Ok(e) = serde_json::from_slice::<Event>(&data) else {
                return;
            };
            match if e.kind.is_empty() { kind } else { &e.kind } {
                "response.output_item.done" => {
                    if let Some(item) = e.item {
                        c.done.insert(e.output_index, item.to_owned());
                    }
                }
                "response.completed" | "response.incomplete" => end = Some(data),
                "response.failed" | "response.cancelled" | "error" => failed = true,
                _ => (),
            }
        });
        if failed || ok.is_err() {
            return;
        }
        if let Some(data) = end {
            if let Ok(Event {
                response: Some(reply),
                ..
            }) = serde_json::from_slice(&data)
            {
                c.pending.save(reply, c.route, c.done);
            }
        } else {
            *slot = Some(c);
        }
    }
}

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/continuation.rs"]
mod tests;
