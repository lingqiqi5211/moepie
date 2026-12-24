//! A candidate needs a finishReason. Usage can precede it or arrive on a
//! separate final chunk, so end the translated reply only at EOF.
use super::{Decoder, Error, Event, Protocol, Stop, Value, array, string, usage};
use crate::{gemini, ir::Search, request::arguments, signature};

type Sink = Box<dyn Fn(&str) -> bool + Send + Sync>;
#[derive(Default)]
pub(in crate::reply) struct State {
    pub(in crate::reply) keep: Option<Sink>,
    candidate: bool,
    stopped: bool,
}

fn name(raw: &str) -> &str {
    let n = raw
        .strip_prefix("default_api:")
        .or_else(|| raw.strip_prefix("default_api."))
        .filter(|s| !s.is_empty())
        .unwrap_or(raw);
    n.strip_prefix("_x_").unwrap_or(n)
}

impl Decoder {
    fn gemini_part(&mut self, p: &Value, out: &mut Vec<Event>) -> Result<(), Error> {
        let sig = string(&p["thoughtSignature"]);
        let f = &p["functionCall"];
        let t = string(&p["text"]);
        let media = &p["inlineData"];
        if f.is_object() {
            let index = self.calls.len();
            let raw = f["id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("call_{}_{index}", self.id));
            let kept = self.client != Protocol::Gemini
                && !sig.is_empty()
                && self.gemini.keep.as_ref().is_some_and(|keep| keep(sig));
            let id = signature::signed_id(&raw, sig, kept);
            self.open(index as u64, "", &id, name(string(&f["name"])), out)?;
            Self::arguments(index, &arguments(&f["args"]), out);
        } else if p["thought"] == true {
            if !t.is_empty() {
                out.push(Event::Thinking(t.into()));
            }
        } else if let Some(data) = media["data"].as_str().filter(|s| !s.is_empty()) {
            out.push(Event::Image {
                mime: string(&media["mimeType"]).into(),
                data: data.into(),
            });
        } else if let Some(text) = gemini::code(p) {
            out.push(Event::Text(text));
        } else {
            if !t.is_empty() {
                out.push(Event::Text(t.into()));
            }
            if !sig.is_empty() {
                out.push(Event::TextSignature(sig.into()));
            }
        }
        Ok(())
    }

    pub(super) fn gemini(&mut self, v: &Value, out: &mut Vec<Event>) -> Result<(), Error> {
        let v = v.get("response").filter(|s| s.is_object()).unwrap_or(v);
        if !self.started {
            out.push(Event::Start(string(&v["responseId"]).into()));
            self.started = true;
        }
        for cand in array(&v["candidates"]) {
            self.gemini.candidate = true;
            for p in array(&cand["content"]["parts"]) {
                self.gemini_part(p, out)?;
            }
            let g = &cand["groundingMetadata"];
            let queries = array(&g["webSearchQueries"])
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let hits = array(&g["groundingChunks"])
                .iter()
                .filter_map(|h| {
                    let web = &h["web"];
                    let url = web["uri"].as_str().filter(|s| !s.is_empty())?;
                    Some((
                        url.to_owned(),
                        web["title"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(url)
                            .into(),
                    ))
                })
                .collect::<Vec<_>>();
            if !queries.is_empty() || !hits.is_empty() {
                out.push(Event::Search(Search { queries, hits }));
            }
            let reason = string(&cand["finishReason"]);
            if !reason.is_empty() && !self.gemini.stopped {
                self.gemini.stopped = true;
                let stop = match reason {
                    "MAX_TOKENS" => Stop::Limit,
                    "STOP"
                    | "FINISH_REASON_UNSPECIFIED"
                    | "OTHER"
                    | "MALFORMED_FUNCTION_CALL"
                    | "UNEXPECTED_TOOL_CALL" => {
                        if self.calls.is_empty() {
                            Stop::End
                        } else {
                            Stop::Tools
                        }
                    }
                    _ => Stop::Filter,
                };
                out.push(Event::Stop(stop));
            }
        }
        if !self.gemini.candidate && !string(&v["promptFeedback"]["blockReason"]).is_empty() {
            out.push(Event::Stop(Stop::Filter));
        }
        if v["usageMetadata"].is_object() {
            out.push(Event::Usage(usage::read(&v["usageMetadata"], self.wire)));
        }
        Ok(())
    }
    pub(super) fn gemini_end(&mut self) -> Result<Vec<Event>, Error> {
        if self.gemini.candidate && !self.gemini.stopped {
            return Err(Error::Interrupted);
        }
        self.check_reply(vec![Event::Complete])
    }
}
