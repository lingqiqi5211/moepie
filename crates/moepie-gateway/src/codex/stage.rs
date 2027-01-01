//! Compaction is atomic. Keep the buffer and completion together until the
//! downstream body has yielded all bytes. Dropping it never installs a writer.
use super::{
    compact::{self, Buffered, Error},
    seals::DigestKey,
};
use crate::{
    deliver::Settled,
    hold::{Ended, Outcome},
};
use axum::{body::Body, response::Response};
use futures_util::stream;
use moepie_protocol::{Protocol, ir::Usage, quirks::codex::InputMode};

pub(crate) struct Checked {
    pub digest: DigestKey,
    pub usage: Usage,
    pub served: String,
    tier: String,
    reply: Buffered,
}
pub(crate) enum Rejected {
    Reported(Box<Buffered>),
    Incomplete,
}
impl Checked {
    pub async fn read(response: reqwest::Response, mode: InputMode) -> Result<Self, Rejected> {
        let reply = compact::collect(response, mode)
            .await
            .map_err(|_| Rejected::Incomplete)?;
        let (digest, usage, served, tier) = match reply.checkpoint() {
            Ok(parts) => parts,
            Err(Error::Failed(_) | Error::Incomplete(_)) => {
                return Err(Rejected::Reported(Box::new(reply)));
            }
            Err(_) => return Err(Rejected::Incomplete),
        };
        Ok(Self {
            digest,
            usage,
            served,
            tier,
            reply,
        })
    }
    pub fn deliver(self, codex: bool, settle: Settled) -> Response {
        let mut r = Response::builder().status(self.reply.status);
        for name in ["content-type", "cache-control", "x-request-id"] {
            if let Some(h) = self.reply.headers.get(name) {
                r = r.header(name, h);
            }
        }
        let pending = Pending {
            data: Some(self.reply.body),
            settle: Some(settle),
            usage: self.usage,
            tier: crate::trace::normalize_served_tier(&self.tier, codex).to_owned(),
        };
        let body = stream::unfold(pending, |mut p| async move {
            if let Some(data) = p.data.take() {
                return Some((Ok::<_, std::io::Error>(data), p));
            }
            p.finish(Ended::Complete);
            None
        });
        r.body(Body::from_stream(body)).unwrap()
    }
}
struct Pending {
    data: Option<Vec<u8>>,
    settle: Option<Settled>,
    usage: Usage,
    tier: String,
}
impl Pending {
    fn finish(&mut self, ended: Ended) {
        if let Some(done) = self.settle.take() {
            done(Outcome {
                usage: self.usage,
                tier_served: std::mem::take(&mut self.tier),
                timing: Default::default(),
                ended,
                failure: None,
                splice: None,
            });
        }
    }
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.finish(Ended::Disconnected);
    }
}

pub(crate) fn failed() -> Response {
    crate::failure(
        axum::http::StatusCode::BAD_GATEWAY,
        "incomplete Codex compaction",
        Protocol::Responses,
    )
}
