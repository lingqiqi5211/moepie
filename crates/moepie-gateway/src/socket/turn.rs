use super::*;
use axum::{body::to_bytes, response::Response};
use futures_util::StreamExt;
use moepie_protocol::{
    continuation::{Event, Events, Response as Reply},
    quirks,
};
use serde_json::{Value, value::RawValue};

#[derive(Default)]
struct Output {
    ids: Vec<String>,
    delivered: Vec<Box<RawValue>>,
    bytes: usize,
    ended: bool,
    completed: bool,
}
impl Output {
    fn note(&mut self, id: String) -> ResultOf<()> {
        if !id.is_empty() && self.ids.last() != Some(&id) {
            self.charge(id.len() + size_of::<String>())?;
            self.ids.push(id);
        }
        Ok(())
    }
    fn charge(&mut self, n: usize) -> ResultOf<()> {
        self.bytes += n;
        if self.bytes > BODY_LIMIT {
            return Err(End::Close(close_code::SIZE, "response too large"));
        }
        Ok(())
    }
    fn interrupted(&self) -> Items {
        // A partial answer is discarded. Only keep reasoning preceding a
        // delivered call. A sent delta or an item.added is insufficient.
        let mut keep = vec![];
        let mut last = 0;
        for item in &self.delivered {
            let Some(q) = Input::parse(item.get().as_bytes()) else {
                continue;
            };
            let kind = field(&q, "type");
            if kind.ends_with("_call") && !field(&q, "call_id").is_empty() {
                keep.push(item.as_ref());
                last = keep.len();
            } else if kind == "reasoning" {
                keep.push(item.as_ref());
            }
        }
        Items::from_items(keep.into_iter().take(last))
    }
}

impl Session {
    pub(super) async fn create(&mut self, client: &Client, frame: Bytes) -> ResultOf<()> {
        let Some(q) = Input::parse(&frame) else {
            return self
                .error("invalid_json", "response.create is not a JSON object", None)
                .await;
        };
        match field(&q, "type").as_str() {
            "response.create" => (),
            "response.interrupt" => return self.interrupt_failed(&field(&q, "response_id")).await,
            kind => {
                return self
                    .error(
                        "unsupported_message",
                        &format!("magpie serves response.create on this socket, not {kind:?}"),
                        Some("type"),
                    )
                    .await;
            }
        }
        let (g, peer, login) = match self.wait(&[], client.authorize()).await? {
            Ok(authorized) => authorized,
            Err(error) => {
                return self
                    .relay(error.into_response(), &mut Output::default())
                    .await;
            }
        };
        let Some(fresh) = q.fresh() else {
            return self
                .error(
                    "invalid_value",
                    "input is neither text nor a list of items",
                    Some("input"),
                )
                .await;
        };
        let mut items = vec![];
        if let Some(id) = q.previous() {
            let Some((_, prior)) = self.held.iter().rev().find(|(v, _)| v == &id) else {
                return self
                    .error(
                        "previous_response_not_found",
                        &format!("Previous response with id '{id}' not found."),
                        Some("previous_response_id"),
                    )
                    .await;
            };
            items = prior.clone();
        }
        if fresh.count > 0 {
            items.push(fresh);
        }
        let size = match client.reader.socket_size(&q, &items) {
            Ok(size) => size,
            Err(error) => return self.body_error(error).await,
        };
        if matches!(q.field("generate"), Some("false" | "null")) {
            if let Some(r) = crate::own::disabled::check_load(&g.pin(), &field(&q, "model")) {
                return self.relay(r, &mut Output::default()).await;
            }
            return self.warmup(&q, items).await;
        }
        let body = match self
            .wait(&[], client.reader.socket(&q, &items, size))
            .await?
        {
            Ok(body) => body,
            Err(error) => return self.body_error(error).await,
        };
        let caller = crate::recall::caller(&client.headers);
        let mut headers = post_headers(&client.headers, q.field("client_metadata"));
        if let Some(crate::codex::backend::ClientLogin(token)) = login {
            headers.insert(axum::http::header::AUTHORIZATION, token);
            if let Some(seat) = client.headers.get("chatgpt-account-id") {
                headers.insert("chatgpt-account-id", seat.clone());
            }
        }
        drop(q);
        drop(frame);
        let post = crate::codex::backend::socket(g, peer, headers, body.clone(), Some(caller));
        let response = self.wait(&[], post).await?;
        let outcome = self.finish(response, items).await;
        drop(body);
        outcome
    }
    async fn body_error(&mut self, error: crate::body::Error) -> ResultOf<()> {
        let (status, message) = error.detail();
        self.relay(crate::error(status, message), &mut Output::default())
            .await
    }
    async fn warmup(&mut self, q: &Input<'_>, items: Vec<Items>) -> ResultOf<()> {
        let (id, created) = crate::translate::identity();
        let id = format!("resp_{id}");
        let mut response = json!({"id":id,"object":"response","status":"in_progress","created_at":created,"output":[]});
        if let Some(model) = q
            .field("model")
            .and_then(|v| serde_json::from_str::<Value>(v).ok())
        {
            response["model"] = model;
        }
        self.send(json!({"type":"response.created","response":response}).to_string())
            .await?;
        response["status"] = "completed".into();
        response["usage"] = json!({"input_tokens":0,"output_tokens":0,"total_tokens":0});
        self.send(json!({"type":"response.completed","response":response}).to_string())
            .await?;
        self.keep(id, items);
        Ok(())
    }
    async fn finish(&mut self, response: Response, mut items: Vec<Items>) -> ResultOf<()> {
        let mut out = Output::default();
        match self.relay(response, &mut out).await {
            Err(End::Interrupt(id)) => {
                let keep = out.interrupted();
                if keep.count > 0 {
                    items.push(keep);
                }
                self.send(
                    json!({"type":"response.interrupt.accepted","response_id":id}).to_string(),
                )
                .await?;
                self.send(json!({"type":"response.incomplete","response":{"id":id,"object":"response","status":"incomplete","incomplete_details":{"reason":"interrupted"},"output":[]}}).to_string()).await?;
                self.keep(id, items);
            }
            Err(e) => return Err(e),
            Ok(()) if !out.ended => {
                return Err(End::Close(
                    close_code::ERROR,
                    "the reply ended before response.completed",
                ));
            }
            Ok(()) => {
                if out.completed
                    && let Some(id) = out.ids.pop()
                {
                    if !out.delivered.is_empty() {
                        items.push(Items::from_items(out.delivered.iter().map(Box::as_ref)));
                    }
                    self.keep(id, items);
                }
            }
        }
        Ok(())
    }
    async fn relay(&mut self, response: Response, out: &mut Output) -> ResultOf<()> {
        let (parts, body) = response.into_parts();
        if !parts.status.is_success() {
            out.ended = true;
            let bytes = to_bytes(body, 1 << 20).await.unwrap_or_default();
            let mut value = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
            let mut frame = json!({"type":"error","status":parts.status.as_u16(),"error":value["error"].take()});
            for name in [
                "retry-after",
                "retry-after-ms",
                "x-should-retry",
                "x-codex-promo-message",
            ] {
                if let Some(value) = parts.headers.get(name).and_then(|v| v.to_str().ok()) {
                    frame["headers"][name] = value.into();
                }
            }
            return self.send(frame.to_string()).await;
        }
        if !parts
            .headers
            .get("content-type")
            .is_some_and(|v| v == "text/event-stream")
        {
            let bytes = to_bytes(body, BODY_LIMIT).await.map_err(|_| End::Gone)?;
            return self.whole(&bytes, out).await;
        }
        let mut events = Events::default();
        let mut stream = body.into_data_stream();
        while !out.ended {
            let next = self
                .wait(&out.ids, stream.next())
                .await?
                .transpose()
                .map_err(|_| End::Gone)?;
            let mut frames = vec![];
            events
                .feed(next.as_deref(), |_, data| frames.push(data))
                .map_err(|_| End::Close(close_code::ERROR, "invalid response stream"))?;
            for data in frames {
                let Ok(text) = String::from_utf8(data) else {
                    continue;
                };
                self.event(text, out).await?;
                if out.ended {
                    break;
                }
            }
            if next.is_none() {
                break;
            }
        }
        Ok(())
    }
    async fn event(&mut self, text: String, out: &mut Output) -> ResultOf<()> {
        let Ok(e) = serde_json::from_str::<Event>(&text) else {
            return Ok(());
        };
        match e.kind.as_str() {
            "response.created" | "response.in_progress" | "response.completed" => {
                if let Some(response) = e.response {
                    out.note(response.id)?;
                }
                out.completed = e.kind == "response.completed";
                out.ended = out.completed;
            }
            "response.output_item.done" => {
                let item = e.item.map(ToOwned::to_owned);
                self.send(text).await?;
                if let Some(item) = item {
                    out.charge(item.get().len() + size_of::<Box<RawValue>>())?;
                    out.delivered.push(item);
                }
                return Ok(());
            }
            "response.incomplete" | "response.failed" | "response.cancelled" | "error" => {
                out.ended = true
            }
            _ => (),
        }
        self.send(text).await
    }
    async fn whole(&mut self, bytes: &[u8], out: &mut Output) -> ResultOf<()> {
        let Ok(response) = serde_json::from_slice::<Reply>(bytes) else {
            return self.bad_reply(out).await;
        };
        if response.id.is_empty() || response.object != "response" {
            return self.bad_reply(out).await;
        }
        let raw = serde_json::from_slice::<&RawValue>(bytes).expect("parsed response");
        self.event(
            format!(r#"{{"type":"response.created","response":{raw}}}"#),
            out,
        )
        .await?;
        if let Some(items) = response.output {
            let list = serde_json::from_str::<Vec<&RawValue>>(items.get()).unwrap_or_default();
            for (i, item) in list.into_iter().enumerate() {
                self.event(
                    format!(
                        r#"{{"type":"response.output_item.done","output_index":{i},"item":{item}}}"#
                    ),
                    out,
                )
                .await?;
            }
        }
        let kind = match response.status.as_str() {
            "incomplete" => "response.incomplete",
            "failed" => "response.failed",
            _ => "response.completed",
        };
        self.event(format!(r#"{{"type":"{kind}","response":{raw}}}"#), out)
            .await
    }
    async fn bad_reply(&mut self, out: &mut Output) -> ResultOf<()> {
        out.ended = true;
        self.send(json!({"type":"error","status":502,"error":{"type":"server_error","message":"the reply was neither a stream nor a response"}}).to_string()).await
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/post_headers.rs"]
mod tests;

fn post_headers(source: &HeaderMap, metadata: Option<&str>) -> HeaderMap {
    // Only what the HTTP handlers read: session, client identity and protocol
    // options. Never forward a socket upgrade, a browser cookie or caller
    // credentials. The vendor layer still decides what goes upstream.
    let mut headers = HeaderMap::new();
    for (key, value) in source {
        let k = key.as_str();
        if k == crate::codex::upstream::PIN
            || crate::lineage::allowed().any(|s| s == k)
            || quirks::codex_header(k)
            || k.starts_with("x-bili-")
            || matches!(k, "anthropic-version" | "anthropic-beta")
        {
            headers.append(key, value.clone());
        }
    }
    // Codex repeats per-turn headers in the body because a socket has none.
    let lite = metadata
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .is_some_and(|m| {
            let v = &m["ws_request_header_x_openai_internal_codex_responses_lite"];
            v == true || v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("true"))
        });
    if lite {
        headers.insert(quirks::LITE, axum::http::HeaderValue::from_static("true"));
    }
    headers.insert(
        "content-type",
        axum::http::HeaderValue::from_static("application/json"),
    );
    headers.insert(
        "accept",
        axum::http::HeaderValue::from_static("text/event-stream"),
    );
    headers
}
