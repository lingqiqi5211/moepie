//! Translate only after the hold has released the reply. Its observation of
//! the original stream survives translation, including usage before a cut.
use crate::hold::Ended;
use crate::{
    hold::{Outcome, Passing},
    prepare::Delivery,
    translate,
};
use axum::response::Response;
use moepie_protocol::{Protocol, ir::Usage};
use std::sync::{Arc, Mutex};

pub(super) type Settled = Box<dyn FnOnce(Outcome) + Send>;
pub(super) type Observed = Box<dyn FnOnce(Outcome, String) + Send>;

// A codec can finish on a terminal record before it drops the upstream body.
// Wait for both observers, regardless of which one finishes first.
struct Observers {
    raw: Option<Outcome>,
    client: Option<(Usage, Ended, String)>,
    done: Option<Observed>,
}
impl Observers {
    fn settle(&mut self) {
        if self.raw.is_none() {
            return;
        }
        let Some((mut usage, ended, served)) = self.client.take() else {
            return;
        };
        let mut raw = self.raw.take().unwrap();
        usage.update(raw.usage);
        raw.usage = usage;
        if ended != Ended::Complete || !matches!(raw.ended, Ended::Failed | Ended::HandOver) {
            raw.ended = ended;
        }
        if let Some(done) = self.done.take() {
            done(raw, served);
        }
    }
}

pub(super) async fn finish(
    pass: Passing,
    p: Delivery<'_>,
    ask: &crate::chat::Ask<'_>,
    vendor_name: bool,
    done: Observed,
) -> Response {
    let observed = Arc::new(Mutex::new(Observers {
        raw: None,
        client: None,
        done: Some(done),
    }));
    let stored = observed.clone();
    let mut upstream = axum::http::Response::builder().status(pass.status);
    *upstream.headers_mut().unwrap() = pass.headers.clone();
    let body = pass.into_body(move |outcome| {
        let mut seen = stored.lock().unwrap();
        seen.raw = Some(outcome);
        seen.settle();
    });
    let upstream = upstream
        .body(reqwest::Body::wrap_stream(body.into_data_stream()))
        .unwrap();
    let client = ask.protocol;
    let provider = p.provider;
    let translated = p.translated();
    let received = translate::receive(
        upstream.into(),
        ask,
        p.dest,
        (p.tools, p.repairs, p.zen_free),
        provider,
    )
    .await;
    let complete: crate::completion::Done = Box::new(move |usage, ended, served| {
        let mut seen = observed.lock().unwrap();
        seen.client = Some((usage, ended, served));
        seen.settle();
    });
    let reply = match received {
        Ok(mut reply) => {
            if vendor_name {
                reply.keep_vendor();
            }
            reply
        }
        Err(e) => {
            complete(Default::default(), Ended::Failed, String::new());
            return translate::rejected(e, provider, client, false);
        }
    };
    let response = reply.write(provider, Some(complete), p.recall).await;
    let native = (!translated && client == Protocol::Responses && p.dest == client)
        .then_some(provider.as_ref());
    match p.pending {
        Some(keep) => keep.capture(response, native),
        None => response,
    }
}
