//! Request-local pre-routing accounting. Times are elapsed since admission.
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Body,
    BodyRoom,
    Queue,
    Classifier,
    Masking,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timeout {
    Body,
    Unknown,
    Total,
}
impl Timeout {
    pub fn status(self) -> u16 {
        if self == Self::Body { 408 } else { 504 }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Check {
    pub show: bool,
    pub timeout: Option<Timeout>,
    pub next: Option<Duration>,
    pub queued: Duration,
    pub reading: Duration,
    pub unknown: Duration,
}

const SHOW: Duration = Duration::from_secs(15);
const UNKNOWN: Duration = Duration::from_secs(30);
const TOTAL: Duration = Duration::from_secs(120);

/// No timer owns this object. Re-arm on every transition and on `check`,
/// using `next` as a relative delay. Call `stop` as soon as a route or a
/// response is committed. A timeout is a one-shot claim on that response.
#[derive(Default)]
pub struct Waiting {
    length: Option<u64>,
    bytes: u64,
    read_started: bool,
    active: [u32; Wait::Other as usize + 1],
    elapsed: Duration,
    unmasked: Duration,
    unknown: Duration,
    queued: Duration,
    reading: Duration,
    stopped: bool,
}
impl Waiting {
    pub fn new(length: Option<u64>) -> Self {
        Self {
            length,
            ..Self::default()
        }
    }
    fn in_wait(&self, kind: Wait) -> bool {
        self.active[kind as usize] > 0
    }
    fn known(&self) -> bool {
        self.active.iter().any(|n| *n > 0)
    }
    fn advance(&mut self, at: Duration) {
        if self.stopped {
            return;
        }
        let delta = at.saturating_sub(self.elapsed);
        self.elapsed += delta;
        if !self.known() {
            self.unknown += delta;
        }
        if !self.in_wait(Wait::Masking) {
            self.unmasked += delta;
        }
        if self.in_wait(Wait::BodyRoom) || self.in_wait(Wait::Queue) {
            self.queued += delta;
        }
        if self.in_wait(Wait::Body) {
            self.reading += delta;
        }
    }
    pub fn begin(&mut self, kind: Wait, at: Duration) {
        self.advance(at);
        self.read_started |= kind == Wait::Body;
        self.active[kind as usize] += 1;
    }
    pub fn end(&mut self, kind: Wait, at: Duration) {
        self.advance(at);
        let n = &mut self.active[kind as usize];
        *n = n.saturating_sub(1);
    }
    pub fn received(&mut self, bytes: u64) {
        self.bytes = self.bytes.saturating_add(bytes);
    }
    fn arriving(&self) -> bool {
        self.in_wait(Wait::Body)
            || (self.read_started
                && !self.in_wait(Wait::BodyRoom)
                && self.length.is_some_and(|size| self.bytes < size))
    }
    pub fn check(&mut self, at: Duration) -> Check {
        self.advance(at);
        let mut out = Check {
            queued: self.queued,
            reading: self.reading,
            unknown: self.unknown,
            ..Check::default()
        };
        if self.stopped {
            return out;
        }
        out.show = self.elapsed >= SHOW;
        let deadlines = [
            (!out.show).then(|| SHOW - self.elapsed),
            (!self.known()).then(|| UNKNOWN.saturating_sub(self.unknown)),
            (!self.in_wait(Wait::Masking)).then(|| TOTAL.saturating_sub(self.unmasked)),
        ];
        out.next = deadlines.into_iter().flatten().min();
        if out.next == Some(Duration::ZERO) {
            out.timeout = Some(if self.arriving() {
                Timeout::Body
            } else if !self.known() && self.unknown >= UNKNOWN {
                Timeout::Unknown
            } else {
                Timeout::Total
            });
            out.next = None;
            self.stop();
        }
        out
    }
    pub fn stop(&mut self) {
        self.stopped = true;
    }
}
