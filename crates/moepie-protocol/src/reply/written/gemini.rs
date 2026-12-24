use super::*;
use crate::{Protocol, string, wire};
use std::collections::BTreeMap;

pub(super) struct Candidates {
    names: Names,
    lanes: BTreeMap<u64, Stream>,
}
impl Candidates {
    pub fn new(names: Names) -> Self {
        Self {
            names,
            lanes: BTreeMap::new(),
        }
    }
    pub fn release(&mut self, out: &mut Vec<u8>) {
        for (i, t) in &mut self.lanes {
            let text = t.release();
            if !text.is_empty() {
                let v = json!({"candidates":[{"index":i,"content":{"role":"model","parts":[{"text":text}]}}]});
                out.extend_from_slice(b"data: ");
                serde_json::to_writer(&mut *out, &v).expect("candidate");
                out.extend_from_slice(b"\n\n");
            }
        }
    }
    pub fn rewrite(&mut self, data: &[u8], whole: bool) -> Result<Option<Vec<u8>>, Error> {
        let Ok(mut v) = wire::parse(data, Protocol::Gemini) else {
            return Ok(None);
        };
        let root = if v["response"].is_object() {
            &mut v["response"]
        } else {
            &mut v
        };
        let Some(candidates) = root.get_mut("candidates").and_then(Value::as_array_mut) else {
            return Ok(None);
        };
        let mut changed = false;
        for (pos, c) in candidates.iter_mut().enumerate() {
            let i = c["index"].as_u64().unwrap_or(pos as u64);
            let stop = whole || !string(&c["finishReason"]).is_empty();
            let parts = crate::array(&c["content"]["parts"]);
            if !self.lanes.contains_key(&i) && parts.is_empty() {
                continue;
            }
            let t = self
                .lanes
                .entry(i)
                .or_insert_with(|| Stream::new(self.names.clone()));
            let mut keep = Vec::new();
            let mut edited = false;
            for p in parts {
                if p["functionCall"].is_object() || p["function_call"].is_object() {
                    t.native();
                    if t.pending() {
                        edited = true;
                        let before = t.finish().text;
                        if !before.is_empty() {
                            keep.push(json!({"text":before}));
                        }
                    }
                }
                if p["thought"] != true
                    && let Some(s) = p["text"].as_str()
                {
                    let prefix = t.push(s.into())?;
                    if prefix != s {
                        edited = true;
                        if !prefix.is_empty() || p.as_object().is_some_and(|m| m.len() > 1) {
                            let mut p = p.clone();
                            p["text"] = prefix.into();
                            keep.push(p);
                        }
                        continue;
                    }
                }
                keep.push(p.clone());
            }
            if stop && t.pending() {
                edited = true;
                let result = t.stop(Stop::reason(
                    Protocol::Gemini,
                    string(&c["finishReason"]),
                    false,
                ));
                if !result.text.is_empty() {
                    keep.push(json!({"text":result.text}));
                }
                for call in result.calls {
                    keep.push(json!({"functionCall":{"name":call.name,"args":call.arguments}}));
                }
            }
            if edited {
                if !c["content"].is_object() {
                    c["content"] = json!({"role":"model"});
                }
                c["content"]["parts"] = Value::Array(keep);
                changed = true;
            }
            if stop {
                self.lanes.remove(&i);
            }
        }
        if changed {
            Ok(wire::objects(&v, Protocol::Gemini))
        } else {
            Ok(None)
        }
    }
}
