//! Request settings shared by probes and the gateway. Callers decide which
//! requests take a body overlay and supply the conversation identifiers.

use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
};

use serde_json::value::{RawValue, to_raw_value};

use super::{JsonFields, ProviderError, ProviderSettings};

const RESERVED: &[&str] = &[
    "model",
    "stream",
    "messages",
    "input",
    "contents",
    "system",
    "systemInstruction",
    "system_instruction",
    "instructions",
    "tools",
];

#[derive(Clone, Copy, Default)]
pub struct Conversation<'a> {
    pub session: &'a str,
    pub thread: &'a str,
    pub subagent: &'a str,
}

impl Conversation<'_> {
    fn expand(&self, mut text: &str) -> String {
        let mut out = String::new();
        let thread = if self.thread.is_empty() {
            self.session
        } else {
            self.thread
        };
        // One pass: a placeholder in an ID is data, never another substitution.
        while let Some((prefix, tail)) = text.split_once("${") {
            out.push_str(prefix);
            if let Some(rest) = tail.strip_prefix("sessionId}") {
                out.push_str(self.session);
                text = rest;
            } else if let Some(rest) = tail.strip_prefix("threadId}") {
                out.push_str(thread);
                text = rest;
            } else if let Some(rest) = tail.strip_prefix("subagentId}") {
                out.push_str(self.subagent);
                text = rest;
            } else {
                out.push_str("${");
                text = tail;
            }
        }
        out.push_str(text);
        out
    }

    // Parse only values that need expansion. JSON numbers never pass through f64.
    fn value(&self, raw: &RawValue, depth: u8) -> Result<Box<RawValue>, ProviderError> {
        let s = raw.get();
        if !s.contains("${") && !s.contains("\\u") {
            return Ok(raw.to_owned());
        }
        let depth = depth.checked_sub(1).ok_or(ProviderError::ExtraBody)?;
        let err = |_| ProviderError::ExtraBody;
        match s.as_bytes().first() {
            Some(b'"') => {
                let text: String = serde_json::from_str(s).map_err(err)?;
                to_raw_value(&self.expand(&text)).map_err(err)
            }
            Some(b'[') => {
                let values: Vec<&RawValue> = serde_json::from_str(s).map_err(err)?;
                let items = values
                    .into_iter()
                    .map(|v| self.value(v, depth))
                    .collect::<Result<Vec<_>, _>>()?;
                to_raw_value(&items).map_err(err)
            }
            Some(b'{') => {
                let mut fields: JsonFields = serde_json::from_str(s).map_err(err)?;
                for value in fields.values_mut() {
                    *value = self.value(value, depth)?;
                }
                to_raw_value(&fields).map_err(err)
            }
            _ => Ok(raw.to_owned()),
        }
    }
}

fn field(raw: &str) -> (&str, bool) {
    let raw = raw.trim();
    match raw.strip_prefix('!') {
        Some(name) => (name.trim(), true),
        None => (raw, false),
    }
}

impl ProviderSettings {
    pub(super) fn check_request_fields(&mut self) -> Result<(), ProviderError> {
        let mut seen = HashSet::new();
        for (i, name) in self.extra_body.keys().enumerate() {
            let (name, _) = field(name);
            if name.is_empty() || RESERVED.contains(&name) || !seen.insert(name) {
                return Err(ProviderError::ExtraBody.at(format!("extraBody[{i}]")));
            }
        }
        let mut names = HashSet::new();
        let mut headers = BTreeMap::new();
        for (i, (name, value)) in self.headers.iter().enumerate() {
            if name.contains(['\r', '\n'])
                || value.bytes().any(|b| b == 127 || b < 32 && b != b'\t')
            {
                return Err(ProviderError::Header.at(format!("headers[{i}]")));
            }
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            if !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
                || !names.insert(name.to_ascii_lowercase())
            {
                return Err(ProviderError::Header.at(format!("headers[{i}]")));
            }
            headers.insert(name.to_owned(), value.trim().to_owned());
        }
        self.headers = headers;
        Ok(())
    }

    pub fn asks_thread(&self) -> bool {
        self.headers.values().any(|s| s.contains("${threadId}"))
            || self
                .extra_body
                .values()
                .any(|v| v.get().contains("${threadId}") || v.get().contains("\\u"))
    }

    pub fn request_headers(&self, ids: Conversation<'_>) -> BTreeMap<String, String> {
        let safe = |s: &str| {
            s.chars()
                .filter(|&c| c >= ' ' && c != '\x7f')
                .collect::<String>()
        };
        let ids = Conversation {
            session: &safe(ids.session),
            thread: &safe(ids.thread),
            subagent: &safe(ids.subagent),
        };
        self.headers
            .iter()
            .map(|(k, v)| (k.clone(), ids.expand(v)))
            .collect()
    }

    pub fn with_extra_body<'a>(
        &self,
        bytes: &'a [u8],
        ids: Conversation<'_>,
    ) -> Result<Cow<'a, [u8]>, ProviderError> {
        if self.extra_body.is_empty()
            || self.account_only
            || !bytes.trim_ascii_start().starts_with(b"{")
        {
            return Ok(Cow::Borrowed(bytes));
        }
        let Ok(mut fields) = serde_json::from_slice::<JsonFields>(bytes) else {
            return Ok(Cow::Borrowed(bytes));
        };
        let mut changed = false;
        for (raw, value) in &self.extra_body {
            let (name, force) = field(raw);
            if name.is_empty() || RESERVED.contains(&name) || (!force && fields.contains_key(name))
            {
                continue;
            }
            fields.insert(name.into(), ids.value(value, 128)?);
            changed = true;
        }
        if !changed {
            return Ok(Cow::Borrowed(bytes));
        }
        serde_json::to_vec(&fields)
            .map(Cow::Owned)
            .map_err(|_| ProviderError::ExtraBody)
    }
}
