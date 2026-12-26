//! A shallow edit borrows history as raw JSON. Only open a turn when a rule
//! needs it. A full history edit still tracks moved blocks by identity.
use super::{
    Fact, Parsed, Route, Sent, fields,
    learned::Origins,
    prefill::{self, Shape},
    resume,
};
use moepie_protocol::Protocol;
use serde_json::{
    Value,
    value::{RawValue, to_raw_value},
};
use std::collections::BTreeMap;

type Object<'a> = BTreeMap<String, &'a RawValue>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum History {
    Opaque,
    Last,
    All,
}
use History::*;

pub(super) fn applicable(f: &Fact, sent: Sent<'_>) -> bool {
    match f {
        Fact::Forced
        | Fact::Filled
        | Fact::NoChannel
        | Fact::Endpoint
        | Fact::NoUpdates
        | Fact::Account { .. } => false,
        Fact::Output(_) => !sent.count_tokens,
        Fact::Prefill => !sent.resuming,
        _ => true,
    }
}

impl History {
    pub(super) fn known(facts: &[Fact]) -> Self {
        use Shape::{Deferred, Refs, RefsOnly, System, TurnEffort};
        if facts.iter().any(|f| {
            matches!(
                f,
                Fact::Bound(_)
                    | Fact::Message(_)
                    | Fact::Passthrough(_)
                    | Fact::Shape(Deferred | Refs | RefsOnly | System | TurnEffort)
            )
        }) {
            All
        } else if facts.contains(&Fact::Prefill) {
            if facts
                .iter()
                .any(|f| matches!(f, Fact::Off | Fact::Level(_) | Fact::Enabled))
            {
                All
            } else {
                Last
            }
        } else {
            Opaque
        }
    }
    pub(super) fn refused(r: Route<'_>, err: &Parsed) -> Self {
        let msg = err.message();
        if fields::history(r.wire, err)
            || r.wire == Protocol::Responses
                && (resume::foreign(msg) || msg.contains("configuration_update"))
            || r.wire == Protocol::Messages && prefill::history_error(msg)
        {
            All
        } else if prefill::refused(msg) {
            Last
        } else {
            Opaque
        }
    }
}

// Read only the active configuration item. Even a user message containing
// the string "configuration_update" must stay opaque during an effort edit.
struct Selection<'a> {
    key: &'static str,
    items: Vec<&'a RawValue>,
    update: Option<usize>,
}
impl<'a> Selection<'a> {
    fn select(raw: &'a RawValue, key: &'static str, history: History) -> Option<Self> {
        let s = raw.get();
        let maybe_update =
            key == "input" && (s.contains("configuration_update") || s.contains("\\u"));
        if history != Last && !maybe_update {
            return None;
        }
        let items: Vec<&RawValue> = serde_json::from_str(s).ok()?;
        items.last()?;
        let update = if history == Last {
            None
        } else {
            Some(items.iter().rposition(|item| {
                #[derive(serde::Deserialize)]
                struct Kind {
                    r#type: String,
                    reasoning: Value,
                }
                serde_json::from_str::<Kind>(item.get()).is_ok_and(|k| {
                    k.r#type == "configuration_update"
                        && !moepie_protocol::string(&k.reasoning["effort"]).is_empty()
                })
            })?)
        };
        Some(Self { key, items, update })
    }
    fn encode(&self, turns: &Value, origins: &Origins, old: &Value) -> Option<Box<RawValue>> {
        let mut list = self.items.clone();
        let item;
        if let Some(at) = self.update {
            item = origins.field(list[at], &old[0], &turns[0])?;
            list[at] = &item;
        } else {
            item = to_raw_value(turns.as_array()?.get(1)?).ok()?;
            list.push(&item);
        }
        to_raw_value(&list).ok()
    }
}

pub(super) struct Body<'a> {
    raw: &'a [u8],
    fields: Option<Object<'a>>,
    selected: Option<Selection<'a>>,
    origins: Origins,
    pub before: Value,
}
impl<'a> Body<'a> {
    pub(super) fn open(raw: &'a [u8], wire: Protocol, history: History) -> Option<Self> {
        let fields: Object<'a> = serde_json::from_slice(raw).ok()?;
        let key = if wire == Protocol::Responses {
            "input"
        } else {
            "messages"
        };
        let full = history == All;
        let mut before = Value::Object(serde_json::Map::new());
        let mut selected = None;
        if full {
            before = serde_json::from_slice(raw).ok()?;
        } else {
            for (k, v) in &fields {
                if k == key
                    && let Some(part) = Selection::select(v, key, history)
                {
                    let item = part.items[part.update.unwrap_or(part.items.len() - 1)];
                    before[key] = Value::Array(vec![serde_json::from_str(item.get()).ok()?]);
                    selected = Some(part);
                } else if !matches!(k.as_str(), "input" | "messages" | "contents")
                    && let Ok(value) = serde_json::from_str(v.get())
                {
                    // RawValue already validated the JSON. Keep values outside
                    // the DOM range (e.g. 1e400) opaque during unrelated edits.
                    before[k.as_str()] = value;
                }
            }
        }
        let origins = Origins::track(&mut before);
        Some(Self {
            raw,
            fields: if full { None } else { Some(fields) },
            selected,
            origins,
            before,
        })
    }
    pub(super) fn encode(self, new: &Value, facts: &[Fact]) -> Option<Vec<u8>> {
        if let [Fact::Token(to)] = facts
            && let Some(renamed) = super::learned::rename(self.raw, to)
        {
            return Some(renamed);
        }
        let Some(raw) = self.fields else {
            return self.origins.encode(self.raw, &self.before, new);
        };
        let mut fields = raw;
        let mut changed = BTreeMap::new();
        for k in self.before.as_object()?.keys() {
            if new.get(k).is_none() {
                fields.remove(k);
            }
        }
        for (k, v) in new.as_object()? {
            if self.before.get(k) == Some(v) {
                continue;
            }
            let raw = if let Some(part) = &self.selected
                && k == part.key
            {
                part.encode(v, &self.origins, &self.before[k.as_str()])?
            } else if let Some(old) = self.before.get(k) {
                self.origins.field(fields.get(k)?, old, v)?
            } else if fields.contains_key(k) {
                // An opaque value cannot be safely overwritten as a new field.
                return None;
            } else {
                to_raw_value(v).ok()?
            };
            changed.insert(k, raw);
        }
        for (key, raw) in &changed {
            fields.insert((*key).clone(), raw);
        }
        serde_json::to_vec(&fields).ok()
    }
}

pub(super) fn append(raw: &[u8], wire: Protocol, item: &Value) -> Option<Vec<u8>> {
    let mut fields: Object<'_> = serde_json::from_slice(raw).ok()?;
    let mut list: Vec<&RawValue> = serde_json::from_str(fields.get("messages")?.get()).ok()?;
    let mut tail = None;
    if wire == Protocol::Messages
        && let Some(last) = list.last()
    {
        let turn: Object<'_> = serde_json::from_str(last.get()).ok()?;
        if serde_json::from_str::<String>(turn.get("role")?.get()).ok()? == "assistant" {
            tail = Some(merge_text(turn, &item["content"][0])?);
            list.pop();
        }
    }
    let item = to_raw_value(item).ok()?;
    if let Some(turns) = &tail {
        list.extend(turns.iter().map(Box::as_ref));
    } else {
        list.push(&item);
    }
    let array = to_raw_value(&list).ok()?;
    fields.insert("messages".into(), &array);
    serde_json::to_vec(&fields).ok()
}

fn merge_text(turn: Object<'_>, text: &Value) -> Option<Vec<Box<RawValue>>> {
    let content = turn.get("content")?.get();
    let first;
    let mut blocks: Vec<&RawValue> = if content.starts_with('"') {
        let old: String = serde_json::from_str(content).ok()?;
        if old.trim().is_empty() {
            vec![]
        } else {
            first = to_raw_value(&serde_json::json!({"type":"text", "text":old})).ok()?;
            vec![&first]
        }
    } else {
        serde_json::from_str(content).ok()?
    };
    let block = to_raw_value(text).ok()?;
    blocks.push(&block);
    let combined = to_raw_value(&blocks).ok()?;
    let mut turn = turn;
    turn.insert("content".into(), &combined);
    let merged = to_raw_value(&turn).ok()?;
    if !content.contains("\"tool_use\"") {
        return Some(vec![merged]);
    }
    // The protocol's history-only edit orders calls after text and pairs
    // unanswered calls. Give it just this turn, preserving raw arguments.
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Tail {
        model: String,
        messages: Vec<Box<RawValue>>,
    }
    let bytes = serde_json::to_vec(&Tail {
        model: "m".into(),
        messages: vec![merged],
    })
    .ok()?;
    let req = moepie_protocol::chat::Request::parse(&bytes)?;
    Some(
        serde_json::from_slice::<Tail>(&req.count_body(&req.model))
            .ok()?
            .messages,
    )
}
