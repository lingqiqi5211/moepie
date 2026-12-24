//! Gemini emits whole functionCall objects. Keep fragments by dense call
//! index so interleaved deltas cannot close or overwrite a neighboring call.
use super::{Encoder, Error, Event, LIMIT, Protocol, Stop, usage};
use crate::{ir::Search, reply::arguments::Boundary, request::arguments, signature, wire};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct State {
    pub(super) parts: Vec<Value>,
    calls: Vec<Call>,
    next: usize,
    sources: Search,
}

struct Call {
    pos: usize,
    args: String,
    boundary: Boundary,
}

fn grounding(search: Search) -> Value {
    let mut seen = HashSet::new();
    let queries: Vec<_> = search
        .queries
        .iter()
        .flat_map(|q| q.split("; "))
        .map(str::trim)
        .filter(|s| !s.is_empty() && seen.insert(*s))
        .collect();
    let mut urls = HashSet::new();
    let hits: Vec<_> = search
        .hits
        .into_iter()
        .filter(|(url, _)| !url.is_empty() && urls.insert(url.clone()))
        .map(|(url, title)| json!({"web":{"uri":url,"title":title}}))
        .collect();
    let mut g = json!({"groundingChunks":hits});
    if !queries.is_empty() {
        g["webSearchQueries"] = json!(queries);
    }
    g
}

impl Encoder {
    fn gemini_chunk(
        &self,
        out: &mut Vec<u8>,
        parts: Vec<Value>,
        sources: Search,
        end: bool,
    ) -> Result<(), Error> {
        let mut c = json!({"index":0,"content":{"role":"model","parts":parts}});
        if !sources.hits.is_empty() || !sources.queries.is_empty() {
            c["groundingMetadata"] = grounding(sources);
        }
        if end {
            c["finishReason"] = match self.stop {
                Stop::Limit => "MAX_TOKENS",
                Stop::Filter => "SAFETY",
                _ => "STOP",
            }
            .into();
        }
        let mut value = json!({"modelVersion":self.model,"responseId":self.id,"candidates":[c]});
        if end {
            value["usageMetadata"] = usage::write(self.usage, Protocol::Gemini);
        }
        let bytes = wire::objects(&value, Protocol::Gemini).ok_or(Error::Invalid)?;
        if self.stream {
            out.extend_from_slice(b"data: ");
        }
        out.extend(bytes);
        if self.stream {
            out.extend_from_slice(b"\n\n");
        }
        Ok(())
    }

    fn flush_calls(&mut self, out: &mut Vec<u8>, end: bool) -> Result<(), Error> {
        while let Some(call) = self.gemini.calls.get_mut(self.gemini.next) {
            if !end && !call.boundary.closed() {
                break;
            }
            let part = &mut self.gemini.parts[call.pos];
            part["functionCall"]["args"] =
                arguments(&Value::String(std::mem::take(&mut call.args))).into();
            self.gemini.next += 1;
            if self.stream {
                let part = part.take();
                self.gemini_chunk(out, vec![part], Search::default(), false)?;
            }
        }
        Ok(())
    }

    fn gemini_part(&mut self, out: &mut Vec<u8>, part: Value) -> Result<(), Error> {
        if self.stream {
            return self.gemini_chunk(out, vec![part], Search::default(), false);
        }
        self.gemini_retain(part.to_string().len() + 128)?;
        if let Some(last) = self.gemini.parts.last_mut()
            && last["thought"] == part["thought"]
            && last.get("thoughtSignature").is_none()
            && part.get("thoughtSignature").is_none()
            && let Some(s) = part["text"].as_str()
            && let Some(Value::String(prev)) = last.get_mut("text")
        {
            prev.push_str(s);
        } else {
            self.gemini.parts.push(part);
        }
        Ok(())
    }
    fn gemini_retain(&mut self, n: usize) -> Result<(), Error> {
        self.retained += n;
        if self.retained > LIMIT {
            return Err(Error::Limit);
        }
        Ok(())
    }
    pub(super) fn gemini_events(
        &mut self,
        events: Vec<Event>,
        out: &mut Vec<u8>,
    ) -> Result<(), Error> {
        for event in events {
            match event {
                Event::Start(id) => {
                    if !id.is_empty() && id.len() <= 256 {
                        self.id = id;
                    }
                }
                Event::Text(t) if !t.is_empty() => self.gemini_part(out, json!({"text":t}))?,
                Event::Thinking(t) if !t.is_empty() => {
                    self.gemini_part(out, json!({"text":t,"thought":true}))?
                }
                Event::Image { mime, data } => {
                    self.gemini_part(out, json!({"inlineData":{"mimeType":mime,"data":data}}))?
                }
                Event::TextSignature(sig) => {
                    if let Some(p) = self.gemini.parts.last_mut().filter(|p| {
                        p["text"].is_string()
                            && p["thought"] != true
                            && p.get("thoughtSignature").is_none()
                    }) {
                        p["thoughtSignature"] = sig.into();
                    } else {
                        self.gemini_part(out, json!({"text":"","thoughtSignature":sig}))?;
                    }
                }
                Event::Search(mut s) => {
                    if self.stream {
                        self.gemini_chunk(out, Vec::new(), s, false)?;
                    } else {
                        let bytes = s.queries.iter().map(|q| q.len() + 32).sum::<usize>()
                            + s.hits
                                .iter()
                                .map(|(u, t)| u.len() + t.len() + 64)
                                .sum::<usize>();
                        self.gemini_retain(bytes)?;
                        self.gemini.sources.queries.append(&mut s.queries);
                        self.gemini.sources.hits.append(&mut s.hits);
                    }
                }
                Event::Call { index, id, name } => {
                    if index != self.gemini.calls.len() {
                        return Err(Error::Invalid);
                    }
                    self.gemini_retain(id.len() + name.len() + 256)?;
                    let mut part = json!({"functionCall":{"id":id,"name":name}});
                    if let Some((raw, sig)) = signature::unsigned_id(&id, |_| None) {
                        part["functionCall"]["id"] = raw.into();
                        part["thoughtSignature"] = sig.into();
                    }
                    self.gemini.calls.push(Call {
                        pos: self.gemini.parts.len(),
                        args: String::new(),
                        boundary: Boundary::default(),
                    });
                    self.gemini.parts.push(part);
                }
                Event::Arguments { index, delta } => {
                    self.gemini_retain(delta.len())?;
                    let call = self.gemini.calls.get_mut(index).ok_or(Error::Invalid)?;
                    call.args.push_str(&delta);
                    call.boundary.push(&delta);
                    if self.stream {
                        self.flush_calls(out, false)?;
                    }
                }
                Event::Usage(u) => self.usage.update(u),
                Event::Stop(s) => self.stop = s,
                Event::Complete => {
                    self.flush_calls(out, true)?;
                    let parts = std::mem::take(&mut self.gemini.parts)
                        .into_iter()
                        .filter(|p| !p.is_null())
                        .collect();
                    let sources = std::mem::take(&mut self.gemini.sources);
                    self.gemini_chunk(out, parts, sources, true)?;
                    self.complete = true;
                }
                _ => (),
            }
        }
        Ok(())
    }
}
