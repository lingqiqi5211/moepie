//! Vertex uses the normal HTTP dispatch and client reply codec for its wire.
use crate::{
    codex::upstream::{Error, bearer},
    plan::Candidate,
};
use moepie_core::{
    catalog::nearest_effort,
    providers::{
        Conversation,
        vertex::{Vertex, VertexClient, VertexError},
    },
};
use moepie_protocol::{Protocol, ir, quirks::vertex};
use reqwest::Request;

pub struct Input<'a> {
    pub model: &'a str,
    pub path: &'a str,
    pub stream: bool,
    pub ids: Conversation<'a>,
}

/// Use on Gemini attempts after restoring signatures. For a refused attempt
/// strip once on the saved IR before rebuilding the request.
pub fn gemini(request: ir::Request, model: &str, levels: &[String]) -> Vec<u8> {
    vertex::build(request, model, levels, nearest_effort)
}
pub use vertex::strip_refused;

/// Gemini intake already normalized the SDK envelope. Preserve the raw parts
/// when repairing a model prefill or restoring a signed call ID.
pub(crate) fn native_gemini(body: Vec<u8>, load: impl FnMut(&str) -> Option<String>) -> Vec<u8> {
    let body = crate::retry::prefill::gemini(&body, &Default::default()).unwrap_or(body);
    vertex::restore_calls(body, load)
}

pub fn prepare(
    c: &Candidate,
    token: &str,
    input: Input<'_>,
    body: Vec<u8>,
) -> Result<(Protocol, Request), Error> {
    prepare_turn(c, token, input, body, &Default::default())
}

pub(crate) fn prepare_turn(
    c: &Candidate,
    token: &str,
    input: Input<'_>,
    body: Vec<u8>,
    incoming: &axum::http::HeaderMap,
) -> Result<(Protocol, Request), Error> {
    let provider = &c.provider;
    let wire = Vertex::protocol(input.model);
    let vertex = provider.vertex().ok().flatten().ok_or(Error::Address)?;
    let mut request = vertex
        .request(input.model, input.path, input.stream, body)
        .map_err(|_| Error::Body)?;
    if wire == Protocol::Messages {
        let h = request.headers_mut();
        crate::vendor::messages_headers(h, incoming, true);
        if provider.options.pass_user_agent
            && let Some(ua) = incoming.get("user-agent").filter(|ua| {
                let v = ua.as_bytes();
                !v.is_empty()
                    && !v.starts_with(b"magpie/")
                    && !v.starts_with(b"magpie-")
                    && !v.ends_with(b" magpie-image/1")
            })
        {
            h.insert("user-agent", ua.clone());
        }
        h.entry("user-agent")
            .or_insert(axum::http::HeaderValue::from_static(concat!(
                "magpie/",
                env!("CARGO_PKG_VERSION")
            )));
        for value in incoming.get_all("anthropic-beta") {
            h.append("anthropic-beta", value.clone());
        }
    }
    VertexClient::prepare(provider, &mut request, input.ids).map_err(|error| match error {
        VertexError::Address => Error::Address,
        _ => Error::Header,
    })?;
    request
        .headers_mut()
        .insert("authorization", bearer(token)?);
    if wire == Protocol::Messages {
        // Signing appends the configured list. Fit both sources together before
        // the retry loop snapshots the header and applies provider refusals.
        let h = request.headers_mut();
        let lines = h
            .get_all("anthropic-beta")
            .iter()
            .filter_map(|v| v.to_str().ok());
        let list = moepie_protocol::quirks::Rules::new("", "", input.model)
            .vertex_betas(lines)
            .join(",");
        h.remove("anthropic-beta");
        if !list.is_empty() {
            h.insert("anthropic-beta", list.parse().map_err(|_| Error::Header)?);
        }
    }
    Ok((wire, request))
}
