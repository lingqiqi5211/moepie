//! Owned IR event filter restoring Zen free tool names, Bash stand-in
//! arguments, and stub suppression across all upstream and client protocols.
use super::{NOTE, shell};
use crate::{
    ir::{Event, Stop, Tool},
    reply::{Error, LIMIT},
};
use std::collections::{HashMap, HashSet};

enum Binding {
    Alias(String),
    Shell(String, shell::Schema),
    Missing,
}

enum CallState {
    Pass {
        out_index: usize,
    },
    Drop,
    Shell {
        id: String,
        own: String,
        schema: shell::Schema,
        args: String,
    },
}

/// One instance per translated Zen free reply. Owns its bindings so it can live
/// inside a streaming `Translation` codec for any upstream/client protocol pair.
#[derive(Default)]
pub struct Events {
    bindings: HashMap<String, Binding>,
    calls: HashMap<usize, CallState>,
    shell_order: Vec<usize>,
    next_out: usize,
    emitted_calls: usize,
    stubbed: bool,
    said: bool,
    retained: usize,
}

impl Events {
    /// Validate and own wire-to-client tool bindings. Matches `Reply::new`:
    /// never shadows a declared client tool or accepts duplicate mappings.
    pub fn new(tools: &[Tool], names: &[(&str, Option<&str>)]) -> Option<Self> {
        let mut declared = HashMap::new();
        for t in tools {
            if declared.insert(t.name.as_str(), t).is_some() {
                return None;
            }
        }
        let mut seen = HashSet::new();
        let mut events = Self::default();
        for &(wire, own) in names {
            if wire.is_empty() || (declared.contains_key(wire) && own != Some(wire)) {
                return None;
            }
            let binding = match own {
                None => Binding::Missing,
                Some(name) => {
                    let tool = declared.get(name)?;
                    if name.is_empty() || !seen.insert(name) {
                        return None;
                    }
                    if wire == "shell" && name.eq_ignore_ascii_case("bash") {
                        Binding::Shell(name.to_owned(), shell::Schema::read(tool.schema.as_ref()?)?)
                    } else {
                        Binding::Alias(name.to_owned())
                    }
                }
            };
            if events.bindings.insert(wire.to_owned(), binding).is_some() {
                return None;
            }
        }
        Some(events)
    }

    pub(crate) fn restart(&mut self) {
        *self = Self {
            bindings: std::mem::take(&mut self.bindings),
            ..Self::default()
        };
    }

    /// Rewrite decoded IR events into the client's tool names and arguments.
    pub fn filter(&mut self, incoming: Vec<Event>) -> Result<Vec<Event>, Error> {
        let mut out = Vec::with_capacity(incoming.len());
        for event in incoming {
            self.step(event, &mut out)?;
        }
        Ok(out)
    }

    /// Flush any buffered shell call prefixes on interruption without inventing
    /// a stop marker or synthetic stub note.
    pub fn release(&mut self, incoming: Vec<Event>) -> Vec<Event> {
        let mut out = Vec::with_capacity(incoming.len());
        for event in incoming {
            if self.step(event, &mut out).is_err() {
                break;
            }
        }
        self.flush_shells(&mut out);
        out
    }

    fn step(&mut self, event: Event, out: &mut Vec<Event>) -> Result<(), Error> {
        match event {
            Event::Call { index, id, name } => self.open_call(index, id, name, out)?,
            Event::Arguments { index, delta } => self.push_args(index, delta, out)?,
            Event::Text(text) => {
                self.said |= !text.is_empty();
                out.push(Event::Text(text));
            }
            Event::Stop(mut stop) => {
                self.flush_shells(out);
                if self.stubbed && self.emitted_calls == 0 {
                    if !self.said {
                        self.said = true;
                        out.push(Event::Text(NOTE.to_owned()));
                    }
                    if stop == Stop::Tools {
                        stop = Stop::End;
                    }
                }
                out.push(Event::Stop(stop));
            }
            Event::Complete => {
                self.flush_shells(out);
                if self.stubbed && self.emitted_calls == 0 && !self.said {
                    self.said = true;
                    out.push(Event::Text(NOTE.to_owned()));
                }
                out.push(Event::Complete);
            }
            other => out.push(other),
        }
        Ok(())
    }

    fn open_call(
        &mut self,
        index: usize,
        id: String,
        name: String,
        out: &mut Vec<Event>,
    ) -> Result<(), Error> {
        match self.bindings.get(&name) {
            Some(Binding::Missing) => {
                self.stubbed = true;
                self.calls.insert(index, CallState::Drop);
            }
            Some(Binding::Shell(own, schema)) => {
                let own = own.clone();
                let schema = schema.clone();
                self.charge(256 + id.len() + own.len())?;
                self.calls.insert(
                    index,
                    CallState::Shell {
                        id,
                        own,
                        schema,
                        args: String::new(),
                    },
                );
                self.shell_order.push(index);
            }
            Some(Binding::Alias(own)) => {
                let out_index = self.next_out;
                self.next_out += 1;
                self.emitted_calls += 1;
                self.calls.insert(index, CallState::Pass { out_index });
                out.push(Event::Call {
                    index: out_index,
                    id,
                    name: own.clone(),
                });
            }
            None => {
                let out_index = self.next_out;
                self.next_out += 1;
                self.emitted_calls += 1;
                self.calls.insert(index, CallState::Pass { out_index });
                out.push(Event::Call {
                    index: out_index,
                    id,
                    name,
                });
            }
        }
        Ok(())
    }

    fn push_args(
        &mut self,
        index: usize,
        delta: String,
        out: &mut Vec<Event>,
    ) -> Result<(), Error> {
        let Some(state) = self.calls.get_mut(&index) else {
            return Ok(());
        };
        match state {
            CallState::Drop => {}
            CallState::Pass { out_index } => {
                out.push(Event::Arguments {
                    index: *out_index,
                    delta,
                });
            }
            CallState::Shell { args, .. } => {
                let len = delta.len();
                self.retained = self.retained.saturating_add(len);
                if self.retained > LIMIT {
                    return Err(Error::Limit);
                }
                args.push_str(&delta);
            }
        }
        Ok(())
    }

    fn flush_shells(&mut self, out: &mut Vec<Event>) {
        for index in std::mem::take(&mut self.shell_order) {
            let Some(CallState::Shell {
                id,
                own,
                schema,
                args,
            }) = self.calls.remove(&index)
            else {
                continue;
            };
            let out_index = self.next_out;
            self.next_out += 1;
            self.emitted_calls += 1;
            out.push(Event::Call {
                index: out_index,
                id,
                name: own,
            });
            let restored = schema.restore(args);
            if !restored.is_empty() {
                out.push(Event::Arguments {
                    index: out_index,
                    delta: restored,
                });
            }
        }
    }

    fn charge(&mut self, bytes: usize) -> Result<(), Error> {
        self.retained = self.retained.saturating_add(bytes);
        if self.retained > LIMIT {
            return Err(Error::Limit);
        }
        Ok(())
    }
}
