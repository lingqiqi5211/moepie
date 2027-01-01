//! A passing body owns the reader and the sole completion token. No pump task.
use super::{
    Body, Bytes, Done, Ended, Failed, Failure, HeaderMap, Held, HoldRules, KeepAlive, Outcome,
    Passing, Protocol,
    events::{self, Event},
    metadata,
    reader::{PREFIX, Piece, Reader},
    splice::Join,
    timing::Clock,
};
use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
use futures_util::stream;
use moepie_core::outage::{Fault, fault};
use moepie_protocol::reply::{self, UsageAccumulator};
use serde_json::json;
use std::io;

struct Attempt {
    status: u16,
    headers: HeaderMap,
    reader: Reader,
    rules: HoldRules,
    usage: UsageAccumulator,
    reported_tier: String,
    clock: Clock,
    visible: bool,
    thinking: bool,
    terminal: bool,
    closed: bool,
    output: Vec<u8>,
    joined: Vec<u8>,
    pending_event: bool,
    join: Join,
    guard: super::loops::Guard,
    looped: Option<Bytes>,
    filter_stop: Option<(Fault, Bytes)>,
    buffered: bool,
}

pub(super) async fn start(
    reply: reqwest::Response,
    rules: HoldRules,
    alive: &mut KeepAlive,
) -> Held {
    let mut a = Attempt::new(reply, rules, alive);
    let since = super::Instant::now();
    let quiet = alive.quiet_deadline(&a.rules);
    if a.join.continuing() {
        alive.mark_open();
    }
    loop {
        a.reader
            .remaining(a.rules.whole_limit.saturating_sub(a.output.len()));
        let release = quiet.filter(|_| a.pending_event);
        match a.reader.next(false, release).await {
            Piece::Release => return a.pass(true),
            Piece::Comment => alive.comment(a.rules.protocol),
            // Deliver the splice even when the transport has already failed.
            // Delivery accepts the reader's latched cut after a terminal event.
            Piece::Error(Failed::Cut) if a.terminal => return a.pass(true),
            Piece::Error(kind) => {
                a.output.extend(a.reader.partial());
                return a.reject(kind, None, alive);
            }
            Piece::Json(b) if !a.reader.at_eof() => {
                a.output = b.into();
                return a.pass(false);
            }
            Piece::Json(b) => return a.whole(b, alive),
            Piece::Event(b) => {
                if b.len() > a.rules.whole_limit.saturating_sub(a.output.len()) {
                    return a.reject(Failed::Limit, None, alive);
                }
                let (e, problem) = a.observe(&b);
                let b = a.copilot_chunk(&e, b);
                if b.len() > a.rules.whole_limit.saturating_sub(a.output.len()) {
                    return a.reject(Failed::Limit, None, alive);
                }
                a.output.extend_from_slice(&b);
                // Forward normal frames (including relay comments and successful
                // safety stops) immediately. Explicit errors still need routing.
                if a.rules.codec
                    && a.rules.last
                    && a.reader.declared_stream
                    && !a.rules.whole
                    && (problem.is_none() || e.codec_stop(problem))
                {
                    a.reader.stop_comments();
                    return a.pass(true);
                }
                if let Some(k) = problem {
                    if k == Failed::Refused && e.content.stop && !e.content.terminal {
                        // Already a refusal: a stalled relay cannot delay the
                        // next attempt indefinitely waiting for optional usage.
                        a.refusal_tail().await;
                    }
                    if k != Failed::Looped || a.rules.whole || !a.visible && !a.rules.last {
                        return a.reject(k, e.fault, alive);
                    }
                    a.looped = Some(b.clone());
                }
                let forwarded = a.join.forward(&e, b);
                a.pending_event |= e.has_data && !forwarded.is_empty();
                if a.join.continuing() {
                    if forwarded.len() > a.rules.whole_limit.saturating_sub(a.joined.len()) {
                        return a.reject(Failed::Limit, None, alive);
                    }
                    a.joined.extend_from_slice(&forwarded);
                }
                if !a.rules.whole
                    && (!a.reader.declared_stream || a.pending_event)
                    && (!a.join.continuing() || !a.joined.is_empty())
                    && (a.visible
                        || e.content.stop
                        || a.thinking && (a.rules.last || !a.rules.hold_thinking)
                        || a.output.len() > PREFIX
                        || quiet.is_none() && a.expired(since.elapsed()))
                {
                    return a.pass(true);
                }
            }
            Piece::End => {
                if !a.finished() || a.reader.declared_stream && !a.pending_event {
                    return a.reject(Failed::Cut, None, alive);
                }
                if !a.visible && !a.thinking && !a.terminal && a.rules.empty_fails && !a.rules.last
                {
                    return a.reject(Failed::Empty, None, alive);
                }
                a.closed = true;
                return a.pass(true);
            }
        }
    }
}

impl Attempt {
    fn new(reply: reqwest::Response, rules: HoldRules, alive: &KeepAlive) -> Self {
        Self {
            status: reply.status().as_u16(),
            headers: reply.headers().clone(),
            reader: Reader::new(reply, &rules, alive.comments.last()),
            joined: Vec::new(),
            pending_event: false,
            join: Join::new(&rules),
            guard: Default::default(),
            looped: None,
            filter_stop: None,
            buffered: false,
            rules,
            usage: UsageAccumulator::default(),
            reported_tier: String::new(),
            clock: Clock::default(),
            visible: false,
            thinking: false,
            terminal: false,
            closed: false,
            output: Vec::new(),
        }
    }

    // A native refusal stop is still a reply. Preserve the provider's usage
    // and terminator for billing and for a caller returning the last refusal.
    // Never wait for more on an error event; some relays leave it open.
    async fn refusal_tail(&mut self) {
        self.reader.ended();
        loop {
            let room = self.rules.whole_limit.saturating_sub(self.output.len());
            if room == 0 {
                break;
            }
            self.reader.remaining(room);
            let Piece::Event(bytes) = self.reader.next(false, None).await else {
                break;
            };
            self.output.extend_from_slice(&bytes);
            let e = self.read_event(&bytes);
            if e.content.terminal || e.fault.is_some() {
                break;
            }
        }
    }
    fn expired(&self, elapsed: super::Duration) -> bool {
        let long = self.buffered
            || self.thinking
            || self.rules.streaming && self.rules.protocol != Protocol::Gemini;
        let mut limit = super::Duration::from_secs(if long { 240 } else { 15 });
        if self.reader.waiting()
            && let Some(wait) = self.rules.first_wait
        {
            limit = limit.max(wait.saturating_add(super::Duration::from_secs(1)));
        }
        elapsed > limit
    }
    fn finished(&self) -> bool {
        self.terminal || !self.rules.whole && self.rules.protocol == Protocol::Chat
    }

    fn read_event(&mut self, b: &[u8]) -> Event {
        // Releasing reasoning does not make an empty or failed answer usable.
        let event = Event::read(b, &self.rules, &mut self.usage, self.visible);
        self.note_tier(&event.value);
        event
    }
    fn note_tier(&mut self, value: &serde_json::Value) {
        let tier = crate::trace::reported_tier(value);
        if !tier.is_empty() {
            tier.clone_into(&mut self.reported_tier);
        }
    }
    fn served_tier(&self) -> String {
        crate::trace::normalize_served_tier(
            &self.reported_tier,
            self.rules.vendor == moepie_core::outage::Vendor::Codex,
        )
        .to_owned()
    }
    fn copilot_chunk(&self, event: &Event, raw: Bytes) -> Bytes {
        if self.rules.vendor == moepie_core::outage::Vendor::Copilot
            && self.rules.protocol == Protocol::Chat
        {
            return moepie_protocol::quirks::copilot::with_chunk_object(&raw, &event.value)
                .map_or(raw, Bytes::from);
        }
        raw
    }

    fn observe(&mut self, b: &[u8]) -> (Event, Option<Failed>) {
        let e = self.read_event(b);
        // EOF can flush one last event without a blank line. A preamble or
        // a previous attempt's output cannot complete a partial JSON value.
        if e.truncated && self.reader.at_eof() && !self.terminal {
            return (e, Some(Failed::Cut));
        }
        // A successful delta may carry an empty error template. Keep the
        // codec's interpretation, including all subsequent stop/usage events.
        let mut problem = match e.problem(
            &self.rules,
            events::Seen {
                visible: self.visible,
                thinking: self.thinking,
            },
        ) {
            Some(Failed::StreamError)
                if self.rules.codec
                    && e.value.get("error").is_some()
                    && !matches!(e.kind.as_str(), "error" | "response.failed")
                    && reply::check_failure(&e.value).is_ok() =>
            {
                None
            }
            problem => problem,
        };
        let c = &e.content;
        if problem.is_none() && self.rules.loop_guard && self.guard.trips(c) {
            problem = Some(Failed::Looped);
        }
        self.clock.observe(c, self.rules.started, b.len());
        if c.terminal {
            self.reader.ended();
        } else if c.text || c.tool || c.thought {
            self.reader.started();
        }
        self.buffered |= e.kind == "response.metadata"
            && b.windows(b"\"safety_buffering\"".len())
                .any(|w| w == b"\"safety_buffering\"");
        self.visible |= c.visible;
        self.thinking |= c.thinking;
        self.terminal |= c.terminal;
        (e, problem)
    }

    fn whole(mut self, b: Bytes, alive: &KeepAlive) -> Held {
        self.closed = true;
        let error = self.status >= 400;
        let marked = self.headers.contains_key("x-magpie-named-status");
        // Only a committed stream needs every generated field to encode JSON
        // as events. Reuse its parsed object for counters and classification.
        let parsed = if b.len() > PREFIX && !alive.committed() && !error && !marked {
            metadata::read(&b)
        } else {
            serde_json::from_slice(&b)
        };
        let problem = match &parsed {
            Ok(v) => {
                events::counters(self.rules.protocol, v, &mut self.usage);
                self.note_tier(v);
                let payload = metadata::payload(self.rules.protocol, v);
                Fault::whole(self.rules.vendor, self.status, &self.headers, &b, payload)
            }
            Err(_) if error || marked => fault(self.rules.vendor, self.status, &self.headers, &b),
            Err(_) if self.reader.declared_stream || self.rules.whole && !b.is_empty() => {
                return self.failure(Failed::Cut, None, b, alive.committed()).into();
            }
            Err(_) => None,
        };
        // On continuation, let the caller distinguish a whole response from
        // an actual stream even though downstream headers have already gone.
        if self.rules.continuation && !error && !marked {
            self.output = b.to_vec();
            return self.pass(false);
        }
        // A native safety stop in a successful reply is valid output when
        // there is no next lane. Let the codec preserve the stop and usage.
        // An explicit error envelope or an HTTP rejection is still a failure.
        if self.rules.codec
            && self.rules.last
            && !error
            && problem.as_ref().is_some_and(|f| f.refusal.is_some())
            && parsed
                .as_ref()
                .is_ok_and(|v| reply::check_failure(v).is_ok())
        {
            self.output = b.to_vec();
            return self.pass(false);
        }
        if let Some(mut f) = problem {
            if self
                .headers
                .get("x-magpie-refused")
                .is_some_and(|v| !v.is_empty())
            {
                f.refusal.get_or_insert_with(|| "content_filter".into());
            }
            let k = if f.refusal.is_some() {
                Failed::Refused
            } else if error {
                Failed::Http
            } else {
                Failed::StreamError
            };
            return self.failure(k, Some(f), b, alive.committed()).into();
        }
        if self.rules.empty_fails
            && !self.rules.last
            && (b.trim_ascii_start().is_empty()
                || parsed
                    .as_ref()
                    .is_ok_and(|v| metadata::empty(self.rules.protocol, v)))
        {
            return self
                .failure(Failed::Empty, None, b, alive.committed())
                .into();
        }
        if alive.committed() {
            let Ok(value) = parsed else {
                return self.failure(Failed::StreamError, None, b, true).into();
            };
            self.output = match super::whole::encode(
                self.rules.protocol,
                &value,
                self.rules.whole_limit,
                &mut self.join,
            ) {
                Ok(bytes) => bytes,
                Err(k) => return self.failure(k, None, b, true).into(),
            };
        } else {
            self.output = b.to_vec();
        }
        self.pass(alive.committed())
    }

    fn reject(mut self, k: Failed, f: Option<Fault>, alive: &KeepAlive) -> Held {
        let b = std::mem::take(&mut self.output);
        self.failure(k, f, b.into(), alive.committed()).into()
    }
    fn failure(&self, kind: Failed, f: Option<Fault>, body: Bytes, open: bool) -> Failure {
        let usage = self.usage.snapshot();
        let status = f
            .as_ref()
            .map_or(if kind == Failed::Slow { 504 } else { 502 }, |e| e.status);
        Failure {
            status: self.status,
            headers: self.headers.clone(),
            body,
            effective_status: status,
            named: f.as_ref().and_then(|e| e.named),
            kind,
            refusal: f.and_then(|e| e.refusal),
            usage: (usage.deferred.is_some()
                || [
                    usage.input,
                    usage.output,
                    usage.cache_read,
                    usage.cache_write,
                    usage.reasoning,
                    usage.cache_write_1h,
                ]
                .iter()
                .any(Option::is_some))
            .then_some(usage),
            tier_served: self.served_tier(),
            timing: self
                .clock
                .timing(self.rules.protocol, self.rules.started, usage),
            stream_error: open.then(|| self.error_bytes(kind, status)),
        }
    }
    fn error_bytes(&self, kind: Failed, status: u16) -> Bytes {
        let message = match kind {
            Failed::Slow => "Timed out waiting for the first token",
            Failed::Cut => "The upstream stream ended early",
            Failed::Limit => "Reply exceeded the hold limit",
            Failed::Looped => "magpie ended this reply: the model was stuck in a loop",
            Failed::Empty => "The upstream reply was empty",
            Failed::Refused => "The provider refused this reply",
            _ => "Upstream request failed",
        };
        let detail = json!({"message":format!("{message} (HTTP {status})"),"type":"server_error","code":status});
        let mut out = Vec::new();
        match self.rules.protocol {
            Protocol::Chat => reply::chat_failure(&mut out, &detail, kind == Failed::Cut),
            Protocol::Gemini => reply::gemini_failure(&mut out, &detail),
            Protocol::Messages => reply::messages_failure(&mut out, &detail),
            Protocol::Responses => self
                .join
                .responses(&self.rules.model)
                .failure(&mut out, &detail),
        }
        out.into()
    }
    fn pass(mut self, streaming: bool) -> Held {
        let mut headers = self.headers.clone();
        for key in [
            "x-magpie-resets-at",
            "x-magpie-refused",
            "x-magpie-zdr-refused",
            "x-magpie-shape-told",
            "x-magpie-answered-there",
            "x-magpie-key-limit-there",
            "x-magpie-named-status",
            "transfer-encoding",
            "connection",
        ] {
            headers.remove(key);
        }
        if streaming {
            headers.remove(CONTENT_LENGTH);
            headers.insert(
                CONTENT_TYPE,
                "text/event-stream; charset=utf-8".parse().unwrap(),
            );
        }
        if self.join.continuing() && !self.closed {
            self.output = std::mem::take(&mut self.joined);
        }
        self.reader.remaining(self.rules.whole_limit);
        self.reader.passing();
        Held::Ready(Passing {
            status: self.status,
            headers,
            streaming,
            deliver: Box::new(move |done| {
                let state = Delivery {
                    attempt: self,
                    done: Some(done),
                    read_error: None,
                };
                Body::from_stream(stream::unfold(state, |mut d| async move {
                    let part = match d.next().await {
                        Some(b) => Ok(b),
                        None => Err(d.read_error.take()?),
                    };
                    Some((part, d))
                }))
            }),
        })
    }
}

struct Delivery {
    attempt: Attempt,
    done: Option<Done>,
    read_error: Option<io::Error>,
}
impl Delivery {
    fn finish(&mut self, ended: Ended, failure: Option<Failure>) {
        if ended == Ended::Complete
            && let Some((f, b)) = self.attempt.filter_stop.take()
        {
            let refusal = self.attempt.failure(Failed::Refused, Some(f), b, false);
            return self.finish(Ended::Failed, Some(refusal));
        }
        if let Some(done) = self.done.take() {
            let a = &self.attempt;
            let usage = a.usage.snapshot();
            done(Outcome {
                usage,
                tier_served: a.served_tier(),
                timing: a.clock.timing(a.rules.protocol, a.rules.started, usage),
                ended,
                failure,
                splice: (ended == Ended::HandOver).then(|| a.join.resume()),
            });
        }
    }
    fn fail(&mut self, k: Failed, mut event: Option<Event>, b: Bytes) -> Option<Bytes> {
        let native = matches!(k, Failed::StreamError | Failed::Refused);
        let fault = event.as_mut().and_then(|e| e.fault.take());
        let mut failure = self.attempt.failure(k, fault, b, !native);
        if native && let Some(e) = event {
            // Keep the original wire as evidence. A handover can suppress
            // this error, so its fallback bytes must not advance the join.
            let raw = failure.body.clone();
            failure.stream_error = Some(if self.attempt.join.continuing() {
                self.attempt.join.clone().forward(&e, raw)
            } else {
                raw
            });
        }
        let retry_loop = k == Failed::Looped && self.attempt.rules.protocol == Protocol::Chat;
        if (k == Failed::Refused || retry_loop)
            && self.attempt.join.can_hand_over()
            && !self.attempt.visible
        {
            let stops = self.attempt.join.close();
            self.finish(Ended::HandOver, Some(failure));
            return (!stops.is_empty()).then_some(stops);
        }
        let error = if self.attempt.rules.codec && k == Failed::Cut {
            // EOF lets the codec preserve IDs, sequence numbers and the client error dialect.
            None
        } else {
            failure.stream_error.clone()
        };
        self.finish(Ended::Failed, Some(failure));
        error
    }
    async fn next(&mut self) -> Option<Bytes> {
        self.done.as_ref()?;
        let a = &mut self.attempt;
        if !a.output.is_empty() {
            if a.pending_event {
                a.join.sent();
            }
            return Some(std::mem::take(&mut a.output).into());
        }
        if let Some(b) = a.looped.take() {
            return self.fail(Failed::Looped, None, b);
        }
        // A terminal record makes a subsequent disconnect harmless. It does
        // not authorize dropping later upstream records (including usage).
        if a.closed {
            self.finish(Ended::Complete, None);
            return None;
        }
        let next = a.reader.next(true, None).await;
        match next {
            Piece::Event(b) => {
                a.reader.passing();
                let (mut e, problem) = a.observe(&b);
                if problem == Some(Failed::Looped) {
                    a.looped = Some(b.clone());
                } else if problem == Some(Failed::Refused)
                    && e.content.stop
                    && !matches!(e.kind.as_str(), "error" | "response.failed")
                    && !a.join.can_hand_over()
                    && let Some(f) = e.fault.take()
                {
                    // No successor. Preserve the native stop and any trailing usage.
                    a.filter_stop = Some((f, b.clone()));
                } else if let Some(k) = problem {
                    return self.fail(k, Some(e), b);
                }
                let b = a.copilot_chunk(&e, b);
                let bytes = a.join.forward(&e, b);
                if e.has_data && !bytes.is_empty() {
                    a.join.sent();
                }
                Some(bytes)
            }
            Piece::Json(b) if !a.reader.at_eof() => Some(b),
            Piece::Json(_) => {
                self.finish(Ended::Complete, None);
                None
            }
            Piece::Comment => Some(Bytes::from_static(b": keepalive\n")),
            Piece::Error(Failed::Cut) if a.rules.codec => {
                // A Messages [DONE] ends native delivery but cannot replace
                // message_stop on a translated stream. Preserve the reset so
                // the destination codec can distinguish it from clean EOF.
                let pending = a.reader.partial();
                self.read_error = Some(io::Error::from(io::ErrorKind::ConnectionReset));
                if a.terminal {
                    self.finish(Ended::Complete, None);
                } else {
                    self.fail(Failed::Cut, None, Bytes::new());
                }
                (!pending.is_empty()).then(|| pending.into())
            }
            Piece::Error(Failed::Cut) if a.terminal => {
                self.finish(Ended::Complete, None);
                None
            }
            Piece::End if a.finished() => {
                self.finish(Ended::Complete, None);
                None
            }
            Piece::Error(k) => {
                let b = a.reader.partial();
                self.fail(k, None, b.into())
            }
            _ => self.fail(Failed::Cut, None, Bytes::new()),
        }
    }
}
impl Drop for Delivery {
    fn drop(&mut self) {
        let a = &self.attempt;
        let delivered = a.terminal && a.output.is_empty() && a.looped.is_none();
        self.finish(
            if delivered {
                Ended::Complete
            } else {
                Ended::Disconnected
            },
            None,
        );
    }
}
