//! Keep only the prefix that reached the client. Each resumed decoder reports
//! snapshots relative to its own request. Echo converts these to reply totals.
use crate::retry::resume::{self, Cut, Echo, End, Resume};
use moepie_protocol::{
    Protocol,
    ir::{Event, Usage},
    quirks::Rules,
    reply::{self, Error},
};

#[derive(Default)]
pub(super) struct Transcript {
    text: String,
    thinking: String,
    blocked: bool,
    echo: Option<Echo>,
    pub usage: Usage,
    pub retries: u8,
}
impl Transcript {
    fn observe(&mut self, event: &Event) {
        match event {
            Event::Usage(snapshot) => self.usage.update(*snapshot),
            Event::Call { .. }
            | Event::Arguments { .. }
            | Event::Search(_)
            | Event::Image { .. } => self.blocked = true,
            Event::Text(s) | Event::Thinking(s) if !self.blocked => {
                if s.len() > reply::LIMIT.saturating_sub(self.text.len() + self.thinking.len()) {
                    self.blocked = true;
                } else if matches!(event, Event::Text(_)) {
                    self.text.push_str(s);
                } else {
                    self.thinking.push_str(s);
                }
            }
            _ => (),
        }
    }
    pub fn filter(&mut self, events: Vec<Event>) -> Vec<Event> {
        let events = match &mut self.echo {
            Some(echo) => {
                let mut fresh = Vec::with_capacity(events.len());
                for event in events {
                    fresh.extend(echo.filter(event));
                }
                fresh
            }
            None => events,
        };
        for e in &events {
            self.observe(e);
        }
        events
    }
    pub fn close_usage(&mut self, raw: Usage) {
        // The hold may have observed more than the decoder. Rebase its last
        // snapshot on the same pre-segment total, even on an unpolled drop.
        if let Some(echo) = &mut self.echo {
            self.usage = echo.accumulate(raw);
        } else {
            self.usage.update(raw);
        }
    }
    pub fn end(&mut self, end: End) -> Option<Event> {
        self.echo.take()?.end(end)
    }
    pub fn restart(&mut self, echo: Echo) {
        self.echo = Some(echo);
    }
    pub fn plan(
        &self,
        rules: Rules<'_>,
        wire: Protocol,
        base: &[u8],
        error: &Error,
    ) -> Option<Resume> {
        let (status, code) = match error {
            Error::Read | Error::Interrupted => (0, ""),
            Error::Failed(detail) => {
                let status = detail["status"]
                    .as_u64()
                    .and_then(|n| u16::try_from(n).ok())
                    .unwrap_or_default();
                let code = match &detail["code"] {
                    serde_json::Value::Null => "",
                    value => value.as_str().unwrap_or("coded"),
                };
                (status, code)
            }
            _ => return None,
        };
        resume::plan(
            rules,
            wire,
            base,
            Cut {
                text: &self.text,
                thinking: &self.thinking,
                tool_started: self.blocked,
                retries: self.retries,
                usage: self.usage,
                status,
                code,
                ..Default::default()
            },
        )
    }
}
