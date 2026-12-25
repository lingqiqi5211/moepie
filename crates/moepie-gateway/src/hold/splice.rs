//! Only a continuation edits records. Locate numeric fields in the original JSON
//! so whitespace, unknown keys, nested indices and opaque signatures survive.
use super::{Bytes, HoldRules, Protocol, Splice, events::Event};
use serde_json::value::RawValue;
use std::collections::{BTreeSet, HashMap};

pub(super) struct Join {
    next: Splice,
    base: Option<u64>,
    open: BTreeSet<u64>,
    allowed: bool,
}
impl Join {
    pub fn new(r: &HoldRules) -> Self {
        let possible = r.streaming && !r.whole && r.protocol != Protocol::Gemini;
        let previous = r
            .splice
            .as_ref()
            .filter(|s| possible && s.protocol == r.protocol);
        Self {
            next: previous.cloned().unwrap_or(Splice {
                protocol: r.protocol,
                offset: 0,
                sequence: 0,
            }),
            base: previous.map(|s| s.offset),
            open: BTreeSet::new(),
            allowed: possible && !r.last && r.handover,
        }
    }
    pub fn continuing(&self) -> bool {
        self.base.is_some()
    }
    pub fn can_hand_over(&self) -> bool {
        self.allowed
    }
    pub fn resume(&self) -> Splice {
        self.next.clone()
    }
    pub fn close(&self) -> Bytes {
        let mut stops = String::new();
        for i in &self.open {
            stops.push_str(&format!("event: content_block_stop\ndata: {{\"type\":\"content_block_stop\",\"index\":{i}}}\n\n"));
        }
        stops.into()
    }
    pub fn forward(&mut self, e: &Event, b: Bytes) -> Bytes {
        self.record(&e.kind, &e.value, b)
    }
    pub fn record(&mut self, kind: &str, v: &serde_json::Value, b: Bytes) -> Bytes {
        let p = self.next.protocol;
        if p == Protocol::Chat || p == Protocol::Gemini {
            return b;
        }
        if self.continuing()
            && matches!(
                (p, kind),
                (Protocol::Messages, "message_start")
                    | (
                        Protocol::Responses,
                        "response.created" | "response.in_progress" | "response.queued"
                    )
            )
        {
            return Bytes::new();
        }
        let mut edits = Vec::new();
        let key = if p == Protocol::Messages {
            "index"
        } else {
            "output_index"
        };
        if let Some(idx) = v[key].as_u64() {
            let i = idx.saturating_add(self.base.unwrap_or_default());
            if i != idx {
                edits.push((key, i));
            }
            if p == Protocol::Responses || kind == "content_block_start" {
                self.next.offset = self.next.offset.max(i.saturating_add(1));
            }
            if self.allowed && p == Protocol::Messages {
                match kind {
                    "content_block_start" => {
                        self.open.insert(i);
                    }
                    "content_block_stop" => {
                        self.open.remove(&i);
                    }
                    _ => (),
                }
            }
        }
        if p == Protocol::Responses
            && let Some(seq) = v["sequence_number"].as_u64()
        {
            let n = if self.continuing() {
                self.next.sequence
            } else {
                seq
            };
            self.next.sequence = n.saturating_add(1);
            if seq != n {
                edits.push(("sequence_number", n));
            }
        }
        if edits.is_empty() {
            b
        } else {
            rewrite(&b, &edits).unwrap_or(b)
        }
    }
}

fn rewrite(raw: &[u8], edits: &[(&str, u64)]) -> Option<Bytes> {
    let mut data = Vec::new();
    let mut ranges = Vec::new();
    for line in raw.split(|b| *b == b'\n') {
        if let Some(d) = line.strip_prefix(b"data:") {
            let d = d.trim_ascii();
            ranges.push((
                data.len()..data.len() + d.len(),
                d.as_ptr() as usize - raw.as_ptr() as usize,
            ));
            data.extend_from_slice(d);
        }
    }
    let values: HashMap<String, &RawValue> = serde_json::from_slice(&data).ok()?;
    let mut changes = Vec::new();
    for &(key, n) in edits {
        let val = values.get(key)?.get();
        let at = val.as_ptr() as usize - data.as_ptr() as usize;
        let (range, offset) = ranges.iter().find(|(r, _)| r.contains(&at))?;
        if at + val.len() > range.end {
            return None;
        }
        let start = offset + (at - range.start);
        changes.push((start..start + val.len(), n));
    }
    changes.sort_by_key(|(r, _)| r.start);
    let mut out = raw.to_vec();
    for (range, n) in changes.into_iter().rev() {
        out.splice(range, n.to_string().bytes());
    }
    Some(out.into())
}
