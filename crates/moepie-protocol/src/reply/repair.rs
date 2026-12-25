//! Per-attempt reply state. Codecs own framing and call these edits only on
//! decoded records. Never walk user text, schemas or tool results for keys.
pub(crate) mod names;
mod number;
mod tail;
use super::{Error, LIMIT, kind::*};
use crate::{Protocol, string};
use number::Fragment;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Default)]
pub struct Repairs {
    glm: bool,
    tail: Option<tail::Tail>,
    names: names::Names,
    fragments: HashMap<String, Fragment>,
    retained: usize,
}
impl Repairs {
    pub(crate) fn new(model: &str, namespace: Option<&[u8]>, strict: bool) -> Self {
        let name = model.rsplit('/').next().unwrap_or_default();
        Self {
            glm: name.to_ascii_lowercase().starts_with("glm-5.3-flash"),
            names: namespace.map(names::Names::read).unwrap_or_default(),
            tail: strict.then(tail::Tail::default),
            ..Self::default()
        }
    }
    pub(super) fn inputs(
        &self,
        data: &[u8],
        fields: &crate::messages::Fields<'_>,
    ) -> Option<Vec<u8>> {
        let mut edits = vec![];
        crate::wire::visit(fields, Protocol::Messages, |arg| {
            let raw = arg.get();
            if raw.starts_with('{') {
                let fixed = Fragment::whole(raw, self.glm);
                if fixed != raw {
                    edits.push((crate::chat::span(data, arg), fixed.into_bytes()));
                }
            }
        });
        (!edits.is_empty()).then(|| crate::wire::apply(data, edits))
    }
    pub(crate) fn observes(&self) -> bool {
        self.tail.is_some()
    }
    pub(crate) fn finish(&mut self) -> Result<Option<&'static str>, Error> {
        self.tail.as_mut().map_or(Ok(None), tail::Tail::end)
    }
    fn fragment(&mut self, key: String) -> Result<&mut Fragment, Error> {
        use std::collections::hash_map::Entry;
        Ok(match self.fragments.entry(key) {
            Entry::Occupied(e) => e.into_mut(),
            Entry::Vacant(e) => {
                self.retained += e.key().len() + 128;
                if self.retained > LIMIT {
                    return Err(Error::Limit);
                }
                e.insert(Fragment::default())
            }
        })
    }
    fn close(&mut self, key: &str) {
        if self.fragments.remove(key).is_some() {
            self.retained -= key.len() + 128;
        }
    }
    pub(crate) fn observe(&mut self, v: &Value) {
        if let Some(t) = &mut self.tail {
            t.observe(v);
        }
    }
    // Translated Chat has already resolved missing and reused upstream
    // indexes. Keep each pending escape with the call the client received.
    pub(super) fn chat_part(&mut self, index: usize, text: &str) -> Result<String, Error> {
        let glm = self.glm;
        Ok(self.fragment(index.to_string())?.json(text, glm))
    }
    pub(super) fn chat_tail(&mut self, index: usize) -> &'static str {
        self.fragments
            .get_mut(&index.to_string())
            .map_or("", Fragment::finish)
    }
    pub(crate) fn chat(&mut self, v: &mut Value) -> Result<bool, Error> {
        let glm = self.glm;
        let mut changed = false;
        for (position, choice) in list(v, "choices").enumerate() {
            let index = choice["index"].as_u64().unwrap_or(position as u64);
            if let Some(delta) = choice.get_mut("delta") {
                for (pos, call) in list(delta, "tool_calls").enumerate() {
                    let slot = call["index"].as_u64().unwrap_or(pos as u64);
                    if let Some(f) = call.get_mut("function") {
                        let part = self.fragment(format!("{index}/{slot}"))?;
                        changed |= set(f, "arguments", |s| part.json(s, glm));
                    }
                }
            }
            if let Some(m) = choice.get_mut("message") {
                for call in list(m, "tool_calls") {
                    if let Some(f) = call.get_mut("function") {
                        changed |= set(f, "arguments", |s| Fragment::whole(s, glm));
                    }
                }
            }
        }
        Ok(changed)
    }
    pub(super) fn messages(&mut self, v: &mut Value) -> Result<bool, Error> {
        let glm = self.glm;
        let block =
            |b: &mut Value| b["type"] == "tool_use" && set(b, "input", |s| Fragment::whole(s, glm));
        let mut changed = v.get_mut("content_block").is_some_and(block);
        for b in list(v, "content") {
            changed |= block(b);
        }
        let key = v["index"].as_u64().unwrap_or_default().to_string();
        match string(&v["type"]) {
            BLOCK_STOP => self.close(&key),
            BLOCK_DELTA if v["delta"]["type"] == "input_json_delta" => {
                let f = self.fragment(key)?;
                changed |= set(&mut v["delta"], "partial_json", |s| f.json(s, glm));
            }
            _ => (),
        }
        Ok(changed)
    }
    pub(super) fn responses(&mut self, v: &mut Value, id: &str) -> Result<bool, Error> {
        let mut changed = false;
        let glm = self.glm;
        let kind = string(&v["type"]);
        if matches!(kind, ARGS | ARGS_DONE | INPUT | INPUT_DONE) {
            let key = match string(&v["item_id"]) {
                "" => format!("#{}", v["output_index"].as_u64().unwrap_or_default()),
                key => format!("id:{key}"),
            };
            match kind {
                ARGS => {
                    let f = self.fragment(key)?;
                    changed |= set(v, "delta", |s| f.json(s, glm));
                }
                INPUT if glm => {
                    let f = self.fragment(key)?;
                    changed |= set(v, "delta", |s| f.raw(s));
                }
                ARGS_DONE | INPUT_DONE => {
                    self.close(&key);
                    changed |= self.whole(v);
                }
                _ => (),
            }
        }
        Ok(changed | self.output(v, id))
    }
    pub(super) fn output(&self, v: &mut Value, id: &str) -> bool {
        let mut changed = false;
        let position = v["output_index"].as_u64().unwrap_or_default();
        if let Some(item) = v.get_mut("item") {
            changed |= self.item(item, id, position);
        }
        let root = if v["response"].is_object() {
            &mut v["response"]
        } else {
            v
        };
        for (i, item) in list(root, "output").enumerate() {
            changed |= self.item(item, id, i as u64);
        }
        changed
    }
    fn item(&self, v: &mut Value, id: &str, i: u64) -> bool {
        match string(&v["type"]) {
            "function_call" => self.whole(v) | self.names.restore(v),
            "custom_tool_call" => self.whole(v),
            "reasoning" => names::reasoning(v, &format!("rs_{id}_{i}")),
            _ => false,
        }
    }
    fn whole(&self, v: &mut Value) -> bool {
        if matches!(string(&v["type"]), "custom_tool_call" | INPUT_DONE) {
            self.glm && set(v, "input", |s| Fragment::default().raw(s))
        } else {
            set(v, "arguments", |s| Fragment::whole(s, self.glm))
        }
    }
    pub(super) fn translated(
        &mut self,
        wire: Protocol,
        v: &mut Value,
        id: &str,
    ) -> Result<(), Error> {
        match wire {
            Protocol::Messages => {
                self.messages(v)?;
            }
            Protocol::Chat => self.observe(v),
            Protocol::Responses => {
                self.responses(v, id)?;
            }
            Protocol::Gemini => {
                let root = if v["response"].is_object() {
                    &mut v["response"]
                } else {
                    v
                };
                for c in list(root, "candidates") {
                    if let Some(content) = c.get_mut("content") {
                        for p in list(content, "parts") {
                            if let Some(f) = p.get_mut("functionCall") {
                                set(f, "args", |s| Fragment::whole(s, self.glm));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
fn list<'a>(v: &'a mut Value, key: &str) -> impl Iterator<Item = &'a mut Value> {
    v.get_mut(key)
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
}
fn set(v: &mut Value, key: &str, f: impl FnOnce(&str) -> String) -> bool {
    let Some(Value::String(s)) = v.get_mut(key) else {
        return false;
    };
    let fixed = f(s);
    if fixed == *s {
        return false;
    }
    *s = fixed;
    true
}
