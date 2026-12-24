//! Extract images and search sources for a generateContent consumer.
use super::{Decoder, Error, Event, Value, array, string};
use crate::ir::Search;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(super) struct State {
    sent: HashSet<(String, Option<u64>)>,
    queries: HashMap<String, String>,
}

fn source(v: &Value) -> Option<(String, String)> {
    let url = v["url"].as_str().filter(|s| !s.is_empty())?;
    Some((
        url.into(),
        v["title"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(url)
            .into(),
    ))
}

fn image(mime: &str, data: &str, out: &mut Vec<Event>) {
    if !data.is_empty() {
        out.push(Event::Image {
            mime: mime.into(),
            data: data.into(),
        });
    }
}

impl Decoder {
    pub(super) fn chat_media(&mut self, d: &Value, out: &mut Vec<Event>) -> Result<(), Error> {
        for v in array(&d["images"]).iter().chain(array(&d["content"])) {
            if let Some((mime, data)) = string(&v["image_url"]["url"])
                .strip_prefix("data:")
                .and_then(|s| s.split_once(";base64,"))
            {
                image(mime, data, out);
            }
        }
        let hits: Vec<_> = array(&d["annotations"])
            .iter()
            .filter_map(|v| source(&v["url_citation"]))
            .collect();
        if !hits.is_empty() {
            out.push(Event::Search(Search {
                queries: Vec::new(),
                hits,
            }));
        }
        Ok(())
    }

    pub(super) fn message_media(&mut self, b: &Value, out: &mut Vec<Event>) -> Result<(), Error> {
        match string(&b["type"]) {
            "image" => image(
                string(&b["source"]["media_type"]),
                string(&b["source"]["data"]),
                out,
            ),
            "server_tool_use" if b["name"] == "web_search" => {
                let id = string(&b["id"]);
                let query = string(&b["input"]["query"]);
                self.reserve(id.len() + query.len() + 64)?;
                self.media.queries.insert(id.into(), query.into());
            }
            "web_search_tool_result" => {
                let queries = self
                    .media
                    .queries
                    .remove(string(&b["tool_use_id"]))
                    .into_iter()
                    .collect();
                let hits = array(&b["content"]).iter().filter_map(source).collect();
                out.push(Event::Search(Search { queries, hits }));
            }
            _ => (),
        }
        Ok(())
    }

    pub(super) fn response_media(
        &mut self,
        b: &Value,
        slot: Option<u64>,
        out: &mut Vec<Event>,
    ) -> Result<(), Error> {
        let kind = string(&b["type"]);
        if !matches!(kind, "image_generation_call" | "web_search_call") {
            return Ok(());
        }
        let id = string(&b["id"]);
        if !self
            .media
            .sent
            .insert((id.into(), slot.filter(|_| id.is_empty())))
        {
            return Ok(());
        }
        self.reserve(id.len() + 64)?;
        if kind == "image_generation_call" {
            let fmt = b["output_format"].as_str().unwrap_or("png");
            image(&format!("image/{fmt}"), string(&b["result"]), out);
        } else {
            let a = &b["action"];
            let mut queries: Vec<_> = array(&a["queries"])
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            if queries.is_empty()
                && let Some(q) = a["query"].as_str()
            {
                queries.push(q.into());
            }
            let hits = array(&a["sources"]).iter().filter_map(source).collect();
            out.push(Event::Search(Search { queries, hits }));
        }
        Ok(())
    }
}
