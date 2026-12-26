//! The downstream body owns the provider response. Dropping it cancels the
//! pending read. A provider failure ends SSE with data, never a body error.
use crate::{
    completion::{Completion, Done},
    diagnostics,
    hold::Ended,
};
use axum::{
    body::{Body, Bytes},
    http::header::{CACHE_CONTROL, CONTENT_TYPE},
    response::Response,
};
use futures_util::stream;
use moepie_core::{
    clock::{Clock, SystemClock},
    providers::Provider,
};
use moepie_protocol::reply::ReplyMeta;
use moepie_protocol::{
    Protocol,
    chat::Reply,
    ir::ToolAlias,
    reply::{self, Error, Gemini, Messages, Responses, Translation, Written},
    textcalls::Names,
};
use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

static SERIAL: AtomicU64 = AtomicU64::new(0);

pub(super) fn identity() -> (String, u64) {
    let now = SystemClock.now();
    let id = format!(
        "{:x}_{:x}",
        now.as_nanosecond(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    );
    (id, now.as_second().max(0) as u64)
}

pub(super) enum Tools {
    Native(Names),
    Cross(Names, HashMap<String, ToolAlias>),
}

enum Codec {
    Chat(Reply),
    Messages(Messages),
    Responses(Responses),
    Gemini(Gemini),
    Cross(Box<Translation>),
}

impl Codec {
    fn new(
        ask: &crate::chat::Ask<'_>,
        dest: Protocol,
        (tools, repairs, zen_free): (
            Tools,
            reply::Repairs,
            Option<moepie_protocol::quirks::zen_free::Events>,
        ),
        provider: &Provider,
    ) -> (Self, Option<Written>) {
        let (client, model, stream) = (ask.protocol, ask.model, ask.stream);
        let (id, created) = identity();
        let names = match tools {
            Tools::Cross(names, aliases) => {
                let mut t =
                    Translation::new(client, dest, ReplyMeta::new(model, &id, created), stream)
                        .with_repairs(repairs)
                        .with_tools(names, &id)
                        .with_aliases(aliases);
                if let Some(zen_free) = zen_free {
                    t = t.with_zen_free(zen_free);
                }
                if dest == Protocol::Gemini
                    && let Some(store) = provider.signatures.clone()
                {
                    t = t.with_signature_sink(move |s| {
                        store.keep(&moepie_protocol::signature::key(s), s)
                    });
                }
                return (Self::Cross(Box::new(t)), None);
            }
            Tools::Native(names) => names,
        };
        let codec = match client {
            Protocol::Gemini => Self::Gemini(Gemini::new(model)),
            Protocol::Responses => Self::Responses(
                Responses::new(model)
                    .with_identity(&id, created)
                    .with_repairs(repairs),
            ),
            Protocol::Messages => Self::Messages(Messages::new(model).with_repairs(repairs)),
            Protocol::Chat => Self::Chat(Reply::new(model, true).with_repairs(repairs)),
        };
        (codec, Written::new(client, names, &id))
    }

    fn read(&mut self, chunk: Option<&[u8]>, out: &mut Vec<u8>) -> Result<bool, Error> {
        let complete = match self {
            Self::Gemini(g) => {
                g.read(chunk, out)?;
                false
            }
            Self::Chat(c) => {
                c.read(chunk, out)?;
                c.complete()
            }
            Self::Messages(m) => {
                m.read(chunk, out)?;
                m.complete()
            }
            Self::Responses(r) => {
                r.read(chunk, out)?;
                r.complete()
            }
            Self::Cross(t) => {
                t.read(chunk, out)?;
                t.complete()
            }
        };
        Ok(complete || chunk.is_none())
    }

    fn interrupted(&mut self, out: &mut Vec<u8>) -> Error {
        match self {
            Self::Gemini(g) => g.interrupted(out),
            Self::Chat(c) => c.interrupted(out),
            Self::Messages(m) => m.interrupted(out),
            Self::Responses(r) => r.interrupted(out),
            Self::Cross(t) => t.interrupted(out),
        }
    }

    fn failure(&mut self, out: &mut Vec<u8>, error: Error, provider: &Provider) {
        let cut = error == Error::Read;
        let code = match &error {
            Error::Failed(data) => data["code"].as_u64(),
            _ => None,
        };
        let (_, detail) = diagnostics::failure(error, provider, true);
        let mut detail = serde_json::to_value(detail).expect("error fields");
        if matches!(self, Self::Gemini(_))
            && let Some(code) = code
        {
            detail["code"] = code.into();
        }
        match self {
            Self::Chat(_) => {
                // The last complete data line can lack its record separator.
                out.extend_from_slice(b"\n\n");
                reply::chat_failure(out, &detail, cut);
            }
            Self::Gemini(_) => reply::gemini_failure(out, &detail),
            Self::Messages(_) => reply::messages_failure(out, &detail),
            Self::Responses(r) => r.failure(out, &detail),
            Self::Cross(t) => t.failure(out, &detail),
        }
    }
}

pub(super) fn continuation(
    ask: &crate::chat::Ask<'_>,
    dest: Protocol,
    options: (
        Tools,
        reply::Repairs,
        Option<moepie_protocol::quirks::zen_free::Events>,
    ),
    provider: &Provider,
) -> Translation {
    let (Codec::Cross(codec), _) = Codec::new(ask, dest, options, provider) else {
        unreachable!("only translated streams continue")
    };
    *codec
}

struct Input {
    source: reqwest::Response,
    first: Option<Bytes>,
    written: Option<Written>,
    completion: Completion,
    vendor_name: bool,
}

impl Input {
    fn observe(&mut self, bytes: Option<&[u8]>, codec: &mut Codec) {
        self.completion.observe(bytes);
        if self.vendor_name
            && let Codec::Cross(t) = codec
            && let Some(name) = self.completion.served()
        {
            t.set_model(name);
            self.vendor_name = false;
        }
    }
    fn filter(&mut self, result: Result<bool, Error>, out: &mut Vec<u8>) -> Result<bool, Error> {
        if let Some(t) = &mut self.written {
            t.filter(out, !matches!(result, Ok(false)))?;
        }
        result
    }
    async fn chunk(&mut self) -> Result<Option<Bytes>, Error> {
        if let Some(first) = self.first.take() {
            return Ok(Some(first));
        }
        self.source.chunk().await.map_err(|_| Error::Read)
    }

    // Stop as soon as the first non-whitespace bytes decide JSON or SSE.
    // A chunk may end anywhere in "event:" or "data:". Replay it exactly once.
    async fn events(&mut self, plain_chat: bool) -> Result<bool, Error> {
        let mime = self
            .source
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .unwrap_or_default()
            .trim();
        if mime.eq_ignore_ascii_case("text/event-stream") {
            return Ok(true);
        }
        // Some Chat relays label a complete tool answer as plain text.
        // Still require a JSON object below, and sniff SSE first.
        let json = mime.is_empty()
            || mime.eq_ignore_ascii_case("application/json")
            || (plain_chat && mime.eq_ignore_ascii_case("text/plain"));
        let mut bytes = Vec::new();
        while bytes.len() < 4096 {
            let chunk = self.chunk().await?.ok_or(Error::Invalid)?;
            bytes.extend_from_slice(&chunk);
            let head = bytes[..bytes.len().min(4096)].trim_ascii_start();
            let markers = [b"event:".as_slice(), b"data:", b":"];
            if markers
                .iter()
                .any(|prefix| prefix.starts_with(head) && head.len() < prefix.len())
            {
                continue;
            }
            let sse = markers.iter().any(|prefix| head.starts_with(prefix));
            if !sse && !(json && head.starts_with(b"{")) {
                return Err(Error::Invalid);
            }
            self.first = Some(bytes.into());
            return Ok(sse);
        }
        Err(Error::Invalid)
    }

    async fn collect(&mut self, codec: &mut Codec) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        loop {
            let chunk = self.chunk().await?;
            self.observe(chunk.as_deref(), codec);
            if codec.read(chunk.as_deref(), &mut out)? {
                return Ok(out);
            }
        }
    }

    async fn relay(mut self, mut codec: Codec, provider: Arc<Provider>) -> Result<Body, Error> {
        // A native prompt rejection is still an HTTP 400. Wait for the
        // first record only, even when it spans several network chunks.
        let mut first = Vec::new();
        let native = matches!(codec, Codec::Gemini(_));
        while native && first.is_empty() {
            let bytes = self
                .chunk()
                .await
                .inspect_err(|_| self.completion.finish(Ended::Failed))?;
            self.observe(bytes.as_deref(), &mut codec);
            match self.filter(codec.read(bytes.as_deref(), &mut first), &mut first) {
                Err(Error::Blocked) => {
                    self.completion.finish(Ended::Failed);
                    return Err(Error::Blocked);
                }
                Err(error) => {
                    self.completion.finish(Ended::Failed);
                    codec.failure(&mut first, error, &provider);
                    return Ok(Body::from(first));
                }
                Ok(true) => {
                    self.completion.finish(Ended::Complete);
                    return Ok(Body::from(first));
                }
                Ok(false) => (),
            }
        }
        let chunks = stream::unfold(Some((self, codec, provider, native)), |state| async move {
            let (mut input, mut codec, provider, mut seen) = state?;
            let mut out = Vec::new();
            loop {
                let result = match input.chunk().await {
                    Ok(None) if !seen => Err(Error::Invalid),
                    Ok(bytes) => {
                        input.observe(bytes.as_deref(), &mut codec);
                        seen = true;
                        codec.read(bytes.as_deref(), &mut out)
                    }
                    Err(Error::Read) if matches!(&codec,Codec::Gemini(g) if g.stopped()) => {
                        Ok(true)
                    }
                    Err(Error::Read) => Err(codec.interrupted(&mut out)),
                    Err(e) => Err(e),
                };
                // A split text delta can consume the number the native codec
                // reserved for response.failed. Pass that terminal and any
                // deferred item.done through the same numbering as the text.
                let result = match result {
                    Err(error)
                        if input.written.is_some() && matches!(codec, Codec::Responses(_)) =>
                    {
                        input.completion.finish(Ended::Failed);
                        codec.failure(&mut out, error, &provider);
                        Ok(true)
                    }
                    other => other,
                };
                // Hyper may discard queued frames on a body error. Keep the
                // entire good prefix, append the failure and close normally.
                let next = match input.filter(result, &mut out) {
                    Err(e) => {
                        input.completion.finish(Ended::Failed);
                        codec.failure(&mut out, e, &provider);
                        None
                    }
                    Ok(true) => {
                        input.completion.finish(Ended::Complete);
                        None
                    }
                    Ok(false) if out.is_empty() => continue,
                    Ok(false) => Some((input, codec, provider, seen)),
                };
                return (!out.is_empty()).then_some((Ok::<_, Infallible>(out), next));
            }
        });
        use futures_util::StreamExt;
        let prefix = (!first.is_empty()).then_some(Ok::<_, Infallible>(first));
        Ok(Body::from_stream(stream::iter(prefix).chain(chunks)))
    }

    async fn whole(&mut self, codec: &mut Codec) -> Result<Vec<u8>, Error> {
        let mut body = Vec::new();
        while let Some(bytes) = self.chunk().await? {
            if bytes.len() > reply::LIMIT - body.len() {
                return Err(Error::Limit);
            }
            body.extend_from_slice(&bytes);
        }
        self.observe(Some(&body), codec);
        let bytes = match codec {
            Codec::Gemini(g) => g.whole_owned(body),
            Codec::Cross(t) => t.whole(&body),
            Codec::Messages(m) => m.whole(&body),
            Codec::Responses(n) => n.whole(&body),
            Codec::Chat(_) => unreachable!("native Chat uses the incremental JSON scanner"),
        }?;
        match &mut self.written {
            Some(t) => t.whole(bytes),
            None => Ok(bytes),
        }
    }
}

pub(super) struct Received {
    input: Input,
    codec: Codec,
    client: Protocol,
    dest: Protocol,
    native: bool,
    sse: bool,
    stream: bool,
}

pub(super) fn rejected(
    err: Error,
    provider: &Provider,
    client: Protocol,
    started: bool,
) -> Response {
    let (status, detail) = diagnostics::failure(err, provider, started);
    crate::rejection(status, detail, client)
}

pub(super) async fn receive(
    upstream: reqwest::Response,
    ask: &crate::chat::Ask<'_>,
    dest: Protocol,
    (tools, repairs, zen_free): (
        Tools,
        reply::Repairs,
        Option<moepie_protocol::quirks::zen_free::Events>,
    ),
    provider: &Arc<Provider>,
) -> Result<Received, Error> {
    let native = matches!(&tools, Tools::Native(_));
    let (client, stream) = (ask.protocol, ask.stream);
    let (codec, written) = Codec::new(ask, dest, (tools, repairs, zen_free), provider);
    let mut input = Input {
        source: upstream,
        first: None,
        written,
        completion: Default::default(),
        vendor_name: false,
    };
    let plain_chat = client == Protocol::Chat && input.written.is_some();
    let sse = input.events(plain_chat).await?;
    Ok(Received {
        input,
        codec,
        client,
        dest,
        native,
        sse,
        stream,
    })
}

impl Received {
    pub fn keep_vendor(&mut self) {
        match &mut self.codec {
            Codec::Chat(c) => c.keep_vendor(),
            Codec::Messages(m) => m.keep_vendor(),
            Codec::Responses(r) => r.keep_vendor(),
            Codec::Gemini(g) => g.keep_vendor(),
            Codec::Cross(_) => self.input.vendor_name = true,
        }
    }
    pub async fn write(
        self,
        provider: &Arc<Provider>,
        done: Option<Done>,
        recall: Option<crate::recall::Tap>,
    ) -> Response {
        let Self {
            mut input,
            mut codec,
            client,
            dest,
            native,
            sse,
            stream,
        } = self;
        let rejected = |err, started| rejected(err, provider, client, started);
        let mut response = Response::builder().status(input.source.status());
        input.completion = Completion::new(done, dest, sse, recall);
        let output_stream = if native { sse } else { stream };
        response = if output_stream {
            response
                .header(CONTENT_TYPE, "text/event-stream")
                .header(CACHE_CONTROL, "no-cache")
        } else {
            response.header(CONTENT_TYPE, "application/json")
        };
        if native && !sse && client == Protocol::Chat {
            let Codec::Chat(chat) = codec else {
                unreachable!()
            };
            let body = match crate::chat::relay_json(
                input.source,
                input.first,
                chat.into_json(),
                input.written,
                input.completion,
            )
            .await
            {
                Ok(body) => body,
                Err(e) => return rejected(e, false),
            };
            return response.body(body).expect("static response headers");
        }
        let body = if sse && output_stream {
            match input.relay(codec, provider.clone()).await {
                Ok(body) => body,
                Err(e) => return rejected(e, false),
            }
        } else {
            let result = if sse {
                input.collect(&mut codec).await
            } else {
                input.whole(&mut codec).await
            };
            match result {
                Ok(bytes) => {
                    input.completion.finish(Ended::Complete);
                    Body::from(bytes)
                }
                Err(Error::Empty) if output_stream => {
                    input.completion.finish(Ended::Failed);
                    let mut bytes = Vec::new();
                    codec.failure(&mut bytes, Error::Empty, provider);
                    Body::from(bytes)
                }
                Err(e) => {
                    input.completion.finish(Ended::Failed);
                    return rejected(e, matches!(codec, Codec::Cross(t) if t.has_output()));
                }
            }
        };
        response.body(body).expect("static response headers")
    }
}
