//! Separate first content, visible text, and the delivery span of the middle 80%.
use super::events::Content;
use super::{Duration, Instant, Protocol, Timing, Usage};

#[derive(Default)]
pub(super) struct Clock {
    ended: Option<Duration>,
    first: Option<Duration>,
    text: Option<Duration>,
    reasoning: Option<Duration>,
    last: Option<Duration>,
    hidden: bool,
    bytes: usize,
    total: u64,
    marks: Vec<(Duration, u64)>,
}

impl Clock {
    pub fn observe(&mut self, c: &Content, start: Instant, n: usize) {
        if self.ended.is_some() {
            return;
        }
        if c.terminal {
            self.ended = Some(start.elapsed());
        }
        self.bytes = self.bytes.saturating_add(n);
        if self.bytes > 8 << 20 {
            return;
        }
        self.hidden |= c.hidden;
        if !(c.text || c.tool || c.thought) {
            return;
        }
        let d = start.elapsed().max(Duration::from_millis(1));
        self.first.get_or_insert(d);
        if c.thought && self.text.is_none() {
            self.reasoning.get_or_insert(d);
            self.last = Some(d);
        }
        if c.text {
            self.text.get_or_insert(d);
        }
        self.total += n as u64;
        if let Some((at, sum)) = self.marks.last_mut()
            && *at == d
        {
            *sum = self.total;
        } else if self.marks.len() < 65536 {
            self.marks.push((d, self.total));
        } else {
            self.bytes = usize::MAX;
            self.marks.clear();
        }
    }

    fn span(&self, from: Duration) -> Option<Duration> {
        let i = self.marks.partition_point(|(at, _)| *at < from);
        let base = i.checked_sub(1).map_or(0, |j| self.marks[j].1);
        let total = self.total - base;
        let at = |share| {
            self.marks[i..]
                .iter()
                .find(|(_, sum)| (sum - base) * 100 >= total * share)
                .map(|m| m.0)
        };
        let ms = (at(90u64)? - at(10u64)?).as_millis() as u64;
        Some(Duration::from_millis((ms * 10 / 8).max(1)))
    }

    pub fn timing(&self, p: Protocol, start: Instant, usage: Usage) -> Timing {
        let counted = usage.reasoning.unwrap_or(0) > 0;
        let opaque = matches!(p, Protocol::Responses | Protocol::Gemini);
        let measured = self.bytes <= 8 << 20;
        let from = if counted {
            self.text.or(self.first)
        } else {
            self.first
        };
        Timing {
            first: self.first,
            first_text: self.text,
            elapsed: self.ended.unwrap_or_else(|| start.elapsed()),
            flow: from.filter(|_| measured).and_then(|t| self.span(t)),
            hidden_reasoning: self.hidden || self.reasoning.is_some() && (!counted || opaque),
            reasoning_start: self.reasoning.filter(|t| {
                measured
                    && !self.hidden
                    && !opaque
                    && Some(*t) == self.first
                    && self
                        .last
                        .is_some_and(|end| end - *t >= Duration::from_millis(100))
            }),
        }
    }
}
