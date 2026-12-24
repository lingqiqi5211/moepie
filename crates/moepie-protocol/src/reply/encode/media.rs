//! Render rich Gemini parts on the client wire. Messages sends complete
//! server-side blocks, Responses uses output items, Chat uses delta fields.
use super::{Encoder, Error, Kind, LIMIT, Protocol};
use crate::ir::Search;
use serde_json::{Value, json};

impl Encoder {
    fn extra(&mut self, out: &mut Vec<u8>, part: Value) -> Result<(), Error> {
        if self.chat_stream() {
            self.chat_delta(out, part, None);
            return Ok(());
        }
        self.retained += part.to_string().len();
        if self.retained > LIMIT {
            return Err(Error::Limit);
        }
        self.open(out, Kind::Extra(part))?;
        Ok(())
    }
    pub(super) fn image(
        &mut self,
        out: &mut Vec<u8>,
        mime: String,
        data: String,
    ) -> Result<(), Error> {
        let part = match self.client {
            Protocol::Messages => {
                json!({"type":"image","source":{"type":"base64","media_type":mime,"data":data}})
            }
            Protocol::Responses => {
                json!({"type":"image_generation_call","output_format":mime.trim_start_matches("image/"),"result":data})
            }
            _ => {
                json!({"images":[{"type":"image_url","image_url":{"url":format!("data:{mime};base64,{data}")}}]})
            }
        };
        self.extra(out, part)
    }
    pub(super) fn search(&mut self, out: &mut Vec<u8>, s: Search) -> Result<(), Error> {
        let query = s.queries.join("; ");
        match self.client {
            Protocol::Responses => {
                let sources = s
                    .hits
                    .iter()
                    .map(|(u, t)| json!({"type":"url","url":u,"title":t}))
                    .collect::<Vec<_>>();
                self.extra(out,json!({"type":"web_search_call","action":{"type":"search","query":query,"queries":[query],"sources":sources}}))
            }
            Protocol::Messages => {
                let id = format!("srvtoolu_{}_{}", self.id, self.items.len());
                self.extra(out,json!({"type":"server_tool_use","name":"web_search","id":id,"input":{"query":query}}))?;
                let content=s.hits.iter().map(|(u,t)|json!({"type":"web_search_result","url":u,"title":t,"encrypted_content":"","page_age":null})).collect::<Vec<_>>();
                self.extra(
                    out,
                    json!({"type":"web_search_tool_result","tool_use_id":id,"content":content}),
                )
            }
            _ => {
                let annotations = s
                    .hits
                    .iter()
                    .map(|(u, t)| json!({"type":"url_citation","url_citation":{"url":u,"title":t}}))
                    .collect::<Vec<_>>();
                self.extra(out, json!({"annotations":annotations}))
            }
        }
    }
}
