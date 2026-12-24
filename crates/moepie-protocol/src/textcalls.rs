//! Text-written function calls. One parser and one incremental decision for
//! relay codecs, translated events, and clients that replay model history.
mod events;
mod history;
pub(crate) mod marks;
mod parse;

use crate::{
    Protocol, array,
    ir::Tool,
    reply::{Error, LIMIT},
    string,
};
pub(crate) use events::Events;
pub use history::drop_pseudo_calls;
use marks::{Prose, tag};
use serde_json::Value;
use std::{collections::HashSet, sync::Arc};

#[derive(Clone, Default)]
pub struct Names(Arc<HashSet<String>>);
impl Names {
    pub fn from_tools(tools: &[Tool]) -> Self {
        Self::new(tools.iter().map(|t| t.name.as_str()))
    }
    pub fn new<'a>(names: impl IntoIterator<Item = &'a str>) -> Self {
        Self(Arc::new(
            names
                .into_iter()
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
        ))
    }
    /// Native requests never take a round trip through the IR.
    pub fn native(protocol: Protocol, body: &[u8]) -> Self {
        if memchr::memmem::find(body, b"\"tools\"").is_none() {
            return Self::default();
        }
        #[derive(serde::Deserialize)]
        struct Offered {
            tools: Vec<Value>,
        }
        let Ok(Offered { tools }) = serde_json::from_slice(body) else {
            return Self::default();
        };
        if protocol == Protocol::Gemini {
            return Self::new(
                tools
                    .iter()
                    .flat_map(|t| {
                        array(&t["functionDeclarations"])
                            .iter()
                            .chain(array(&t["function_declarations"]))
                    })
                    .map(|d| string(&d["name"])),
            );
        }
        Self::new(tools.iter().map(|t| {
            let nested = string(&t["function"]["name"]);
            if protocol == Protocol::Chat && !nested.is_empty() {
                nested
            } else {
                string(&t["name"])
            }
        }))
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    fn contains(&self, s: &str) -> bool {
        self.0.contains(s)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Call {
    pub name: String,
    pub arguments: String,
}

/// None keeps the text verbatim. An empty call list means wrapper debris
/// only. Once the model invents a result, subsequent calls depend on that
/// nonexistent result and cannot be run.
fn parse(mut rest: &str, names: &Names, strict: bool) -> Option<Vec<Call>> {
    let mut wrappers = Vec::new();
    let mut calls = Vec::new();
    let mut wrapper = false;
    loop {
        let joined = !rest[..rest.len() - rest.trim_start().len()].contains(['\r', '\n']);
        rest = rest.trim_start();
        if rest.is_empty() || ((wrapper || !calls.is_empty()) && marks::cut(rest).is_empty()) {
            break;
        }
        if let Some(s) = rest.strip_prefix("<tool_call>") {
            let s = s.trim_ascii_start();
            if s.starts_with('<') || s.is_empty() {
                if strict {
                    wrappers.push("tool_call");
                }
                wrapper = true;
                rest = s;
                continue;
            }
            let (c, next) = parse::tool(s, names, strict)?;
            calls.push(c);
            rest = next;
            continue;
        }
        // A truncated DSML close can precede the next complete call.
        if (wrapper || !calls.is_empty())
            && rest.starts_with("</")
            && let Some(at) = rest[2..].find('<').map(|i| i + 2)
            && marks::cut(&rest[..at]).is_empty()
        {
            rest = &rest[at..];
            continue;
        }
        if let Some(t) = tag(rest) {
            if t.kind == "invoke" && !t.close {
                let (c, next) = parse::invoke(t.name?, t.after, names, strict)?;
                calls.push(c);
                rest = next;
                continue;
            }
            if t.wrapper() {
                if strict {
                    if t.close {
                        if wrappers.pop()? != t.kind {
                            return None;
                        }
                    } else {
                        wrappers.push(t.kind);
                    }
                }
                wrapper = true;
                rest = t.after;
                continue;
            }
        }
        if calls.is_empty() {
            return None;
        }
        // Extra brackets and quotes may precede a second GLM close.
        if let Some(next) = rest
            .trim_start_matches(['}', ']', '\"', '\'', '>'])
            .trim_ascii_start()
            .strip_prefix("</tool_call>")
        {
            rest = next;
            continue;
        }
        // A complete example embedded in a sentence is still prose. A
        // separate result paragraph is the model predicting the tool reply.
        if joined && !rest.starts_with(['<', '*', '}', ']']) {
            return None;
        }
        break;
    }
    if strict && (!wrappers.is_empty() || calls.is_empty() || rest.starts_with('<')) {
        return None;
    }
    (wrapper || !calls.is_empty()).then_some(calls)
}

#[derive(Debug, Default)]
pub struct Finish {
    pub text: String,
    pub calls: Vec<Call>,
}

enum Decision {
    More,
    Hold,
    Text,
    Literal,
}

// Do not parse growing JSON on every delta. Decide on the opening name,
// then parse the arguments exactly once at the protocol stop.
fn decide(mut s: &str, names: &Names) -> Decision {
    use Decision::*;
    // A wrapper can arrive many deltas before its invoke. Look through it
    // so an unoffered name releases the entire prefix immediately.
    for _ in 0..32 {
        let Some((open, body)) = s.split_once('>') else {
            return if s.len() > 4096 || !marks::possible(s) {
                Text
            } else {
                More
            };
        };
        let next = body.trim_ascii_start();
        if open == "<tool_call" && !next.starts_with('<') {
            return tool_decision(next, names);
        }
        let Some(t) = tag(s) else { return Text };
        if t.kind == "invoke" && !t.close {
            return if t.name.is_some_and(|n| names.contains(n)) {
                Hold
            } else {
                Literal
            };
        }
        if !t.wrapper() {
            return Text;
        }
        if next.is_empty() {
            return More;
        }
        if !next.starts_with('<') {
            return Text;
        }
        // Plain closes and namespaced invokes can occur inside a wrapper.
        if !marks::possible(next) {
            return Hold;
        }
        s = next;
    }
    Hold
}

fn tool_decision(b: &str, names: &Names) -> Decision {
    use Decision::*;
    if b.is_empty() {
        return More;
    }
    if let Some(json) = b.strip_prefix('{') {
        let key = json.trim_ascii_start();
        if "\"name\"".starts_with(key) {
            return More;
        }
        if let Some(v) = key.strip_prefix("\"name\"") {
            let v = v.trim_ascii_start();
            if v.is_empty() {
                return More;
            }
            let Some(v) = v.strip_prefix(':') else {
                return Text;
            };
            let v = v.trim_ascii_start();
            if v.is_empty() {
                return More;
            }
            let Some(v) = v.strip_prefix('"') else {
                return Text;
            };
            if let Some((name, tail)) = v.split_once('"') {
                if !name.contains('\\') {
                    if !names.contains(name) {
                        return Literal;
                    }
                    let tail = tail.trim_ascii_start();
                    if tail.is_empty() {
                        return More;
                    }
                    if let Some(rest) = tail.strip_prefix('>') {
                        let rest = rest.trim_ascii_start();
                        if "<parameter".starts_with(rest) {
                            return More;
                        }
                        if !rest.starts_with("<parameter") {
                            return Text;
                        }
                    } else if !tail.starts_with([',', '}', '<']) {
                        return Text;
                    }
                }
            } else if v.len() < 4096 {
                return More;
            }
        } else if !key.starts_with('"') {
            return Text;
        }
        return Hold;
    }
    let name = parse::glm_name(b);
    if name.len() < b.len() {
        let after = b[name.len()..].trim_ascii_start();
        if !names.contains(name) || (!after.is_empty() && !after.starts_with('<')) {
            Text
        } else if after.is_empty() {
            More
        } else {
            Hold
        }
    } else if names.0.iter().any(|n| n.starts_with(name)) {
        More
    } else {
        Text
    }
}

/// A text lane. The caller owns packet metadata and chooses when a clean
/// stop, a competing native call, or a transport failure settles this lane.
pub struct Stream {
    names: Names,
    prose: Prose,
    held: String,
    hold: bool,
    literal: bool,
    native: bool,
    space: String,
}

impl Stream {
    pub fn new(names: Names) -> Self {
        Self {
            names,
            prose: Default::default(),
            held: String::new(),
            space: String::new(),
            hold: false,
            literal: false,
            native: false,
        }
    }
    pub fn pending(&self) -> bool {
        !self.held.is_empty() || !self.space.is_empty()
    }
    pub(crate) fn suffix(&self) -> String {
        format!("{}{}", self.space, self.held)
    }
    pub fn native(&mut self) {
        self.native = true;
        self.literal = false;
        self.prose = Prose::default();
    }
    pub fn release(&mut self) -> String {
        self.hold = false;
        let mut text = std::mem::take(&mut self.space);
        if text.is_empty() {
            return std::mem::take(&mut self.held);
        }
        text.push_str(&std::mem::take(&mut self.held));
        text
    }
    /// Returns the part that can be sent immediately. The common case
    /// returns the input allocation and retains no text.
    pub fn push(&mut self, mut text: String) -> Result<String, Error> {
        if self.names.is_empty() || self.literal {
            return Ok(text);
        }
        if self.held.len() + self.space.len() + text.len() > LIMIT {
            return Err(Error::Limit);
        }
        if self.hold {
            self.held.push_str(&text);
            return Ok(String::new());
        }
        if !self.held.is_empty() {
            self.held.push_str(&text);
            text = std::mem::take(&mut self.held);
        }
        let mut from = 0;
        while let Some(at) = self.prose.find(&text[from..]) {
            let at = from + at;
            if !self.prose.quoted() {
                match decide(&text[at..], &self.names) {
                    Decision::Text => (),
                    Decision::Literal => {
                        // The reply names a tool the caller never offered.
                        // Keep its parameters and all closing tags verbatim.
                        self.literal = true;
                        break;
                    }
                    result => {
                        self.hold = matches!(result, Decision::Hold);
                        self.held = text.split_off(at);
                        break;
                    }
                }
            }
            from = at + 1;
        }
        if self.native {
            // A newline immediately before a leftover wrapper may share a
            // delta with either neighbour. Keep it until that is known.
            let visible = text.trim_end().len();
            if visible == 0 {
                self.space.push_str(&text);
                return Ok(String::new());
            }
            let trailing = text.split_off(visible);
            if !self.space.is_empty() {
                self.space.push_str(&text);
                text = std::mem::take(&mut self.space);
            }
            self.space = trailing;
        }
        Ok(text)
    }
    pub fn finish(&mut self) -> Finish {
        self.stop(crate::ir::Stop::End)
    }
    // Never infer a missing argument or delimiter when the provider itself
    // reports a cutoff. Treat a sequence with an unfinished tail atomically.
    pub(crate) fn stop(&mut self, reason: crate::ir::Stop) -> Finish {
        if self.native && self.held.is_empty() {
            self.space.clear();
        }
        let strict = matches!(reason, crate::ir::Stop::Limit | crate::ir::Stop::Filter);
        if !self.held.is_empty()
            && (self.native || !marks::bare_opener(&self.held))
            && let Some(calls) = parse(&self.held, &self.names, strict)
            && (!self.native || calls.is_empty())
        {
            self.release();
            return Finish {
                text: String::new(),
                calls,
            };
        }
        Finish {
            text: self.release(),
            calls: Vec::new(),
        }
    }
}
