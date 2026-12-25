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

    pub fn recalling(&self) -> bool {
        self.0.as_ref().is_some_and(|o| o.tap.is_some())
    }
    pub fn observe(&mut self, data: Option<&[u8]>) {
        let Some(o) = self.0.as_mut() else { return };
        let mut update = |bytes: &[u8]| {
            if o.tap.is_some() && bytes.len() > crate::recall::WHOLE {
                o.tap = None;
            }
            if o.tap.is_none() && (o.done.is_none() || !bytes.windows(5).any(|s| s == b"usage")) {
                return;
            }
            let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
                return;
            };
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
        if let Some(events) = &mut o.events {
            if events.feed(data, |_, data| update(&data)).is_err() {
                o.tap = None;
            }
        } else if let Some(data) = data {
            update(data);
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
impl Drop for Completion {
    fn drop(&mut self) {
        self.finish(Ended::Disconnected);
    }
}
