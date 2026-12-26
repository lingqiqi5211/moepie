//! Optional accounting for a single upstream reply. No second parser is
//! created on the ordinary path. Dropping an unfinished body reports a cut.
use crate::hold::Ended;
use moepie_protocol::{Protocol, continuation::Events, ir::Usage, reply::UsageAccumulator};
use serde_json::Value;

pub(super) type Done = Box<dyn FnOnce(Usage, Ended, String) + Send>;

#[derive(Default)]
pub(super) struct Completion(Option<Box<Observer>>);
struct Observer {
    done: Option<Done>,
    tap: Option<crate::recall::Tap>,
    wire: Protocol,
    events: Option<Events>,
    counters: UsageAccumulator,
    served: String,
}

fn note_model(served: &mut String, field: &Value) {
    if served.is_empty()
        && let Some(name) = field.as_str().filter(|s| s.len() <= 1024)
    {
        served.push_str(name);
    }
}

impl Completion {
    pub fn new(
        done: Option<Done>,
        wire: Protocol,
        sse: bool,
        tap: Option<crate::recall::Tap>,
    ) -> Self {
        if done.is_none() && tap.is_none() {
            return Self::default();
        }
        Self::observing(done, wire, sse, tap)
    }
    pub fn observing(
        done: Option<Done>,
        wire: Protocol,
        sse: bool,
        tap: Option<crate::recall::Tap>,
    ) -> Self {
        Self(Some(Box::new(Observer {
            done,
            tap,
            wire,
            events: sse.then(Events::default),
            counters: Default::default(),
            served: String::new(),
        })))
    }

    pub fn accounting(&self) -> bool {
        self.0.as_ref().is_some_and(|o| o.done.is_some())
    }
    pub fn recalling(&self) -> bool {
        self.0.as_ref().is_some_and(|o| o.tap.is_some())
    }
    pub fn served(&self) -> Option<&str> {
        self.0
            .as_ref()
            .map(|o| o.served.as_str())
            .filter(|s| !s.is_empty())
    }
    pub fn observe(&mut self, data: Option<&[u8]>) {
        let Some(o) = self.0.as_mut() else { return };
        let chat_stream = o.wire == Protocol::Chat && o.events.is_some();
        let mut record = |bytes: &[u8]| {
            if bytes.len() > crate::recall::WHOLE {
                o.tap = None;
            }
            if o.tap.is_none()
                && !bytes
                    .windows(5)
                    .any(|s| s == b"usage" || o.served.is_empty() && s == b"model")
            {
                return;
            }
            if o.tap.is_none() && o.wire == Protocol::Chat && !chat_stream {
                #[derive(serde::Deserialize)]
                struct Counters {
                    usage: Option<Value>,
                    #[serde(default)]
                    model: Value,
                }
                if bytes.len() <= crate::recall::WHOLE
                    && let Ok(Counters { usage, model }) = serde_json::from_slice(bytes)
                {
                    note_model(&mut o.served, &model);
                    if let Some(u) = usage.filter(Value::is_object) {
                        o.counters.update(o.wire, &u);
                    }
                }
                return;
            }
            let mut update = |v: Value| {
                if let Some(tap) = &mut o.tap {
                    tap.observe(&v);
                }
                let root = match o.wire {
                    Protocol::Messages if v["message"].is_object() => &v["message"],
                    Protocol::Responses | Protocol::Gemini if v["response"].is_object() => {
                        &v["response"]
                    }
                    _ => &v,
                };
                let (model, counters) = if o.wire == Protocol::Gemini {
                    ("modelVersion", "usageMetadata")
                } else {
                    ("model", "usage")
                };
                note_model(&mut o.served, &root[model]);
                let u = &root[counters];
                if u.is_object() {
                    o.counters.update(o.wire, u);
                }
            };
            if let Ok(v) = serde_json::from_slice(bytes) {
                update(v);
            } else if chat_stream && bytes.contains(&b'\n') {
                // Native Chat also accepts adjacent data lines without a blank separator.
                for line in bytes.split(|&b| b == b'\n') {
                    if let Ok(v) = serde_json::from_slice(line) {
                        update(v);
                    }
                }
            }
        };
        if let Some(events) = &mut o.events {
            if events.feed(data, |_, data| record(&data)).is_err() {
                o.tap = None;
            }
        } else if let Some(data) = data {
            record(data);
        }
    }

    // A new connection starts fresh SSE frames and tool indices. Keep the
    // model, usage and reasoning accumulated across the downstream reply.
    pub fn restart_stream(&mut self) {
        let Some(o) = self.0.as_mut() else { return };
        if let Some(events) = &mut o.events {
            *events = Events::default();
        }
        if let Some(tap) = &mut o.tap {
            tap.restart_stream();
        }
    }

    pub fn finish(&mut self, ended: Ended) {
        if let Some(o) = self.0.take() {
            if let Some(tap) = o.tap
                && matches!(ended, Ended::Complete)
            {
                tap.finish(tokio::time::Instant::now());
            }
            if let Some(done) = o.done {
                done(o.counters.snapshot(), ended, o.served);
            }
        }
    }
}
#[cfg(test)]
#[path = "../../../tests/unit-rust/src/private/completion.rs"]
mod tests;

impl Drop for Completion {
    fn drop(&mut self) {
        self.finish(Ended::Disconnected);
    }
}
