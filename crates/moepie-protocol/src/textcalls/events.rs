use super::{Names, Stream};
use crate::{
    ir::{Event, Stop},
    reply::Error,
};

/// Run between decoding and encoding. This keeps aliases, custom tools,
/// signatures, usage and the downstream's stop convention in the encoder.
pub(crate) struct Events {
    lane: Stream,
    id: String,
}

impl Events {
    pub fn new(names: Names, id: &str) -> Self {
        Self {
            lane: Stream::new(names),
            id: id.into(),
        }
    }
    pub fn restart(&mut self) {
        self.lane = Stream::new(self.lane.names.clone());
    }
    pub fn release(&mut self) -> Vec<Event> {
        let s = self.lane.release();
        if s.is_empty() {
            Vec::new()
        } else {
            vec![Event::Text(s)]
        }
    }
    pub fn filter(&mut self, events: Vec<Event>) -> Result<Vec<Event>, Error> {
        let mut out = Vec::with_capacity(events.len());
        for mut event in events {
            match event {
                Event::Text(s) => {
                    let text = self.lane.push(s)?;
                    if !text.is_empty() {
                        out.push(Event::Text(text));
                    }
                    continue;
                }
                Event::Call { .. } => {
                    self.lane.native();
                    let held = self.lane.finish();
                    if !held.text.is_empty() {
                        out.push(Event::Text(held.text));
                    }
                }
                Event::Stop(ref mut stop) => {
                    let result = self.lane.stop(*stop);
                    if !result.text.is_empty() {
                        out.push(Event::Text(result.text));
                    }
                    if !result.calls.is_empty() {
                        *stop = Stop::Tools;
                    }
                    for (index, c) in result.calls.into_iter().enumerate() {
                        out.push(Event::Call {
                            index,
                            id: format!("call_{}_{index}", self.id),
                            name: c.name,
                        });
                        out.push(Event::Arguments {
                            index,
                            delta: c.arguments,
                        });
                    }
                }
                Event::Complete => out.extend(self.release()),
                _ => (),
            }
            out.push(event);
        }
        Ok(out)
    }
}
