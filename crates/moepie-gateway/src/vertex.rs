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
    let provider = &c.provider;
    let vertex = provider.vertex().ok().flatten().ok_or(Error::Address)?;
    let mut request = vertex
        .request(input.model, input.path, input.stream, body)
        .map_err(|_| Error::Body)?;
    VertexClient::prepare(provider, &mut request, input.ids).map_err(|error| match error {
        VertexError::Address => Error::Address,
        _ => Error::Header,
    })?;
    request
        .headers_mut()
        .insert("authorization", bearer(token)?);
    Ok((Vertex::protocol(input.model), request))
}
