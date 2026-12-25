//! Stage 6 edits for Codex Responses traffic. No routing, sign-in or I/O.
mod compact;
pub use compact::{
    InputMode, PreparedInput, compact_key, local_summary, local_turn, plain_compact, prepare_input,
    previous_model,
};
mod ids;
mod items;
pub use items::instructions_after_input;
mod seals;
pub use seals::{
    Access, AgentError, Reader, Refusal, VendorOptions, has_sealed_agent, without_unreadable,
};

use super::Rules;
use crate::vendor::Vendor;
use serde::{Serialize, de::DeserializeOwned};
use serde_json::value::{RawValue, to_raw_value};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Account {
    None,
    Codex,
    Copilot,
    Other,
}

#[derive(Clone, Copy)]
pub struct Target<'a> {
    pub rules: Rules<'a>,
    pub account: Account,
}

impl Target<'_> {
    fn openai(self) -> bool {
        self.account == Account::Codex || self.rules.vendor == Vendor::OpenAi
    }
}

// Keep original tokens for unexamined fields (schemas, arguments, large integers).
type Object = BTreeMap<String, Box<RawValue>>;
type List = Vec<Box<RawValue>>;

fn get<T: DeserializeOwned>(m: &Object, key: &str) -> Option<T> {
    serde_json::from_str(m.get(key)?.get()).ok()
}

fn put(m: &mut Object, key: &str, value: impl Serialize) {
    m.insert(key.into(), to_raw_value(&value).expect("JSON field"));
}

fn null(m: &Object, key: &str) -> bool {
    m.get(key).is_none_or(|v| v.get() == "null")
}

fn text(m: &Object, key: &str) -> String {
    get(m, key).unwrap_or_default()
}

fn kind(item: &Object) -> String {
    text(item, "type")
}

fn edit(body: Vec<u8>, change: impl FnOnce(&mut Object) -> bool) -> Vec<u8> {
    if let Ok(mut root) = serde_json::from_slice(&body)
        && change(&mut root)
    {
        return serde_json::to_vec(&root).expect("JSON request");
    }
    body
}

enum Action {
    Keep,
    Update,
    Drop,
}

fn edit_items(root: &mut Object, mut change: impl FnMut(&mut Object) -> Action) -> bool {
    edit_indexed(root, |_, item| change(item))
}

fn edit_indexed(root: &mut Object, mut change: impl FnMut(usize, &mut Object) -> Action) -> bool {
    let Some(mut items) = get::<List>(root, "input") else {
        return false;
    };
    let mut changed = false;
    let mut index = 0;
    items.retain_mut(|raw| {
        let at = index;
        index += 1;
        let Ok(mut item) = serde_json::from_str(raw.get()) else {
            return true;
        };
        let action = change(at, &mut item);
        match action {
            Action::Keep => return true,
            Action::Update => *raw = to_raw_value(&item).expect("JSON item"),
            Action::Drop => (),
        }
        changed = true;
        matches!(action, Action::Update)
    });
    if changed {
        put(root, "input", items);
    }
    changed
}
