//! Some Chat models put a leading reasoning block in the content string.
//! A tag can straddle deltas. Backticks inside the block quote example tags.
use crate::ir::Event;

#[derive(Default)]
pub(super) struct Thought {
    prefix: String,
    closing: Option<&'static str>,
    visible: bool,
    trim: bool,
    code: Code,
}

impl Thought {
    pub fn explicit(&mut self) {
        if self.closing.is_none() && self.prefix.is_empty() {
            self.visible = true;
        }
    }

    pub fn push(&mut self, piece: &str, out: &mut Vec<Event>) {
        let mut s = piece;
        let combined;
        if !self.visible {
            self.prefix.push_str(piece);
            if self.closing.is_none() {
                let body = self.prefix.trim_start_matches([' ', '\t', '\r', '\n']);
                for (open, close) in [("<think>", "</think>"), ("<thought>", "</thought>")] {
                    if body.starts_with(open) {
                        self.closing = Some(close);
                        self.prefix
                            .drain(..self.prefix.len() - body.len() + open.len());
                        break;
                    }
                    if open.starts_with(body) && self.prefix.len() < 4096 {
                        return;
                    }
                }
            }
            combined = std::mem::take(&mut self.prefix);
            s = &combined;
            if let Some(close) = self.closing {
                let (before, rest) = s.split_at(self.code.scan(s, close));
                if !before.is_empty() {
                    out.push(Event::Thinking(before.into()));
                }
                let Some(after) = rest.strip_prefix(close) else {
                    self.prefix = rest.into();
                    return;
                };
                self.closing = None;
                self.trim = true;
                s = after;
            }
            self.visible = true;
        }
        if self.trim {
            s = s.trim_start_matches(['\r', '\n']);
            self.trim = s.is_empty();
        }
        if !s.is_empty() {
            out.push(Event::Text(s.into()));
        }
    }

    pub fn finish(&mut self, out: &mut Vec<Event>) {
        let pending = std::mem::take(&mut self.prefix);
        if !pending.is_empty() {
            out.push(if self.closing.is_some() {
                Event::Thinking(pending)
            } else {
                Event::Text(pending)
            });
        }
    }
}

#[derive(Default)]
struct Code {
    span: usize,
    fence: usize,
    ticks: usize,
    mid_line: bool,
}

impl Code {
    // Count a run of backticks across chunks. They can be emitted immediately.
    fn scan(&mut self, s: &str, close: &str) -> usize {
        for (i, c) in s.bytes().enumerate() {
            if c == b'`' {
                self.ticks += 1;
                continue;
            }
            if self.ticks != 0 {
                let n = std::mem::take(&mut self.ticks);
                if self.fence > 0 {
                    if !self.mid_line && n >= self.fence {
                        self.fence = 0;
                    }
                } else if self.span > 0 {
                    if self.span == n {
                        self.span = 0;
                    }
                } else if !self.mid_line && n >= 3 {
                    self.fence = n;
                } else {
                    self.span = n;
                }
                self.mid_line = true;
            }
            match c {
                b'\n' => {
                    self.span = 0;
                    self.mid_line = false;
                }
                b' ' | b'\t' => {}
                b'<' if self.span == 0
                    && self.fence == 0
                    && (s[i..].starts_with(close) || close.starts_with(&s[i..])) =>
                {
                    return i;
                }
                _ => self.mid_line = true,
            }
        }
        s.len()
    }
}
