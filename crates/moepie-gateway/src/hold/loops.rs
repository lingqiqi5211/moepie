//! Track prose only. Tool arguments and repeated tool calls are outside this guard.
use super::events::Content;
use std::collections::{HashMap, HashSet, VecDeque};

const WINDOW: usize = 256;
const DISTINCT: usize = 24;
const UNIT: usize = 4096;

#[derive(Default)]
pub(super) struct Guard {
    thought: Run,
    text: Run,
}
impl Guard {
    pub fn trips(&mut self, c: &Content) -> bool {
        self.thought.add(&c.thoughts) || self.text.add(&c.words)
    }
}

#[derive(Default)]
struct Run {
    current: String,
    letter: bool,
    stop: bool,
    ring: VecDeque<Vec<u8>>,
    counts: HashMap<Vec<u8>, usize>,
    run_on: bool,
}

impl Run {
    fn add(&mut self, s: &str) -> bool {
        for ch in s.chars() {
            if ch == '\n' || self.stop && ch.is_whitespace() {
                if self.end() {
                    return true;
                }
                continue;
            }
            self.current.push(ch);
            self.letter |= ch.is_alphabetic();
            self.stop = self.letter && matches!(ch, '.' | '!' | '?');
            if (matches!(ch, '。' | '！' | '？') || self.current.len() >= UNIT) && self.end() {
                return true;
            }
        }
        false
    }
    fn end(&mut self) -> bool {
        self.stop = false;
        self.letter = false;
        let raw = std::mem::take(&mut self.current);
        if raw.len() < UNIT / 8 || !run_on(&raw) {
            self.run_on = false;
        } else if raw.len() >= UNIT {
            if self.run_on {
                return true;
            }
            self.run_on = true;
        }
        let unit = raw
            .trim()
            .trim_end_matches(|ch: char| ch.is_whitespace() || ".!?。！？,，;；:：…".contains(ch));
        if !has_word(unit) {
            return false;
        }
        let mut key = unit.to_lowercase().into_bytes();
        key.truncate(256);
        if self.ring.len() == WINDOW
            && let Some(old) = self.ring.pop_front()
        {
            let count = self.counts.get_mut(&old).expect("key in current window");
            *count -= 1;
            if *count == 0 {
                self.counts.remove(&old);
            }
        }
        *self.counts.entry(key.clone()).or_default() += 1;
        self.ring.push_back(key);
        self.ring.len() == WINDOW && self.counts.len() <= DISTINCT
    }
}
fn words(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
}
fn has_word(s: &str) -> bool {
    words(s).any(|w| w.chars().any(char::is_alphabetic) && !w.chars().any(char::is_numeric))
}
fn run_on(s: &str) -> bool {
    if !has_word(s) {
        return false;
    }
    let b = s.as_bytes();
    if (1..=64.min(b.len() / 4)).any(|p| b[p..] == b[..b.len() - p]) {
        return true;
    }
    let lower = s.to_lowercase();
    let mut distinct = HashSet::new();
    let mut n = 0;
    for w in words(&lower) {
        n += 1;
        distinct.insert(w);
        if distinct.len() > 8 {
            return false;
        }
    }
    n * 32 >= s.len()
}
