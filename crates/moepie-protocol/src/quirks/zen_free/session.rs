//! Pure OpenCode 2.4.4 session ID and trace ID helpers. Time and random bytes
//! are injected by the caller; no globals or IO live in this module.
use std::collections::{HashMap, VecDeque};

pub const SESSION_KEEP: usize = 1000;
const BASE62: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Report whether `id` has the exact shape of an OpenCode-generated session ID
/// (`ses_`, 12 lowercase hex digits with inverted low-12 counter < 16, and 14
/// base62 characters).
pub fn is_real_session(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 30 || !id.starts_with("ses_") {
        return false;
    }
    let hex_part = &bytes[4..16];
    let rand_part = &bytes[16..30];
    if !hex_part
        .iter()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
        || !rand_part.iter().all(u8::is_ascii_alphanumeric)
    {
        return false;
    }
    u16::from_str_radix(&id[13..16], 16).is_ok_and(|low| 0xfff - low < 16)
}

/// Format an OpenCode identifier from caller-supplied timestamp, counter, and
/// random bytes.
pub fn new_id(
    prefix: &str,
    descending: bool,
    now_ms: u64,
    counter: u16,
    random: [u8; 14],
) -> String {
    let mut current = now_ms.wrapping_mul(0x1000).wrapping_add(u64::from(counter));
    if descending {
        current = !current;
    }
    let mut out = format!("{prefix}_{:012x}", current & 0xffff_ffff_ffff);
    for b in random {
        out.push(BASE62[usize::from(b) % BASE62.len()] as char);
    }
    out
}

/// Format OpenCode's `b3` and `traceparent` headers from a 16-byte trace ID and
/// 16 random span bytes (first 8 for span, next 8 for parent span in `b3`).
pub fn format_trace(trace_hex: &str, span_random: [u8; 16]) -> (String, String) {
    let span = hex_encode(&span_random[..8]);
    let parent = hex_encode(&span_random[8..]);
    (
        format!("{trace_hex}-{span}-1-{parent}"),
        format!("00-{trace_hex}-{span}-01"),
    )
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Bounded LRU state for OpenCode session IDs and per-session trace IDs.
/// Keyed by conversation seed (sessions) or session ID (traces), capped at
/// [`SESSION_KEEP`] entries each with least-recently-used eviction.
#[derive(Default)]
pub struct SessionTable {
    last_ms: Option<u64>,
    counter: u16,
    sessions: Lru,
    traces: Lru,
}

impl SessionTable {
    pub fn next_id(
        &mut self,
        prefix: &str,
        descending: bool,
        now_ms: u64,
        random: [u8; 14],
    ) -> String {
        if self.last_ms != Some(now_ms) {
            self.last_ms = Some(now_ms);
            self.counter = 0;
        }
        self.counter = self.counter.wrapping_add(1);
        new_id(prefix, descending, now_ms, self.counter, random)
    }

    /// Return a real OpenCode session ID for `seed`, preserving a valid OpenCode
    /// session verbatim and generating a bounded-cache ID otherwise.
    pub fn session(&mut self, seed: &str, now_ms: u64, random: [u8; 14]) -> String {
        if is_real_session(seed) {
            return seed.to_owned();
        }
        if seed.is_empty() {
            return self.next_id("ses", true, now_ms, random);
        }
        if let Some(existing) = self.sessions.get(seed) {
            return existing.to_owned();
        }
        let id = self.next_id("ses", true, now_ms, random);
        self.sessions.insert(seed.to_owned(), id.clone());
        id
    }

    /// Return `(b3, traceparent)` keeping one trace per session and a fresh span
    /// per request.
    pub fn trace(
        &mut self,
        session: &str,
        trace_random: [u8; 16],
        span_random: [u8; 16],
    ) -> (String, String) {
        let trace_hex = if let Some(existing) = self.traces.get(session) {
            existing.to_owned()
        } else {
            let fresh = hex_encode(&trace_random);
            self.traces.insert(session.to_owned(), fresh.clone());
            fresh
        };
        format_trace(&trace_hex, span_random)
    }

    pub fn session_len(&self) -> usize {
        self.sessions.len()
    }
}

#[derive(Default)]
struct Lru {
    map: HashMap<String, String>,
    order: VecDeque<String>,
}

impl Lru {
    fn len(&self) -> usize {
        self.map.len()
    }

    fn get(&mut self, key: &str) -> Option<&str> {
        if !self.map.contains_key(key) {
            return None;
        }
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            let moved = self.order.remove(pos).expect("valid index");
            self.order.push_back(moved);
        }
        self.map.get(key).map(String::as_str)
    }

    fn insert(&mut self, key: String, value: String) {
        if self.map.len() >= SESSION_KEEP
            && let Some(oldest) = self.order.pop_front()
        {
            self.map.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }
}
