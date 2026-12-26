//! Optional accounting for a single upstream reply. No second parser is
//! created on the ordinary path. Dropping an unfinished body reports a cut.
use crate::hold::Ended;
use moepie_protocol::{Protocol, continuation::Events, ir::Usage, reply::UsageAccumulator};
use serde_json::Value;

pub(super) type Done = Box<dyn FnOnce(Usage, Ended) + Send>;

#[derive(Default)]
pub(super) struct Completion(Option<Box<Observer>>);
struct Observer {
    done: Option<Done>,
    tap: Option<crate::recall::Tap>,
    wire: Protocol,
    events: Option<Events>,
    counters: UsageAccumulator,
}

impl Completion {
    pub fn new(
        done: Option<Done>,
        wire: Protocol,
        sse: bool,
        tap: Option<crate::recall::Tap>,
    ) -> Self {
        Self((done.is_some() || tap.is_some()).then(|| {
            Box::new(Observer {
                done,
                tap,
                wire,
                events: sse.then(Events::default),
                counters: Default::default(),
            })
        }))
    }

    pub fn accounting(&self) -> bool {
        self.0.as_ref().is_some_and(|o| o.done.is_some())
    }
    pub fn recalling(&self) -> bool {
        self.0.as_ref().is_some_and(|o| o.tap.is_some())
    }
    pub fn observe(&mut self, data: Option<&[u8]>) {
        let Some(o) = self.0.as_mut() else { return };
        let chat_stream = o.wire == Protocol::Chat && o.events.is_some();
        let mut record = |bytes: &[u8]| {
            if bytes.len() > crate::recall::WHOLE {
                o.tap = None;
            }
            if o.tap.is_none() && (o.done.is_none() || !bytes.windows(5).any(|s| s == b"usage")) {
                return;
            }
            if o.tap.is_none() && o.wire == Protocol::Chat && !chat_stream {
                #[derive(serde::Deserialize)]
                struct Counters {
                    usage: Option<Value>,
                }
                if bytes.len() <= crate::recall::WHOLE
                    && let Ok(Counters { usage: Some(u) }) = serde_json::from_slice(bytes)
                    && u.is_object()
                {
                    o.counters.update(o.wire, &u);
                }
                return;
            }
            let mut update = |v: Value| {
                if let Some(tap) = &mut o.tap {
                    tap.observe(&v);
                }
                if o.done.is_none() {
                    return;
                }
                let u = match o.wire {
                    Protocol::Gemini => &v["usageMetadata"],
                    Protocol::Messages if v["message"].is_object() => &v["message"]["usage"],
                    Protocol::Responses if v["response"].is_object() => &v["response"]["usage"],
                    _ => &v["usage"],
                };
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

    pub fn finish(&mut self, ended: Ended) {
        if let Some(o) = self.0.take() {
            if let Some(tap) = o.tap
                && matches!(ended, Ended::Complete)
            {
                tap.finish(tokio::time::Instant::now());
            }
            if let Some(done) = o.done {
                done(o.counters.snapshot(), ended);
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
