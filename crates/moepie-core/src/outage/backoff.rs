use super::{body::ErrorBody, timing::*, timing_words::*, words::*, *};
use Reason::*;
pub(super) const MINUTE: Duration = Duration::from_secs(60);
pub(super) const CREDIT: [Duration; 6] = [
    Duration::from_secs(1800),
    Duration::from_secs(7200),
    Duration::from_secs(28800),
    DAY,
    Duration::from_secs(259200),
    Duration::from_secs(604800),
];
fn named(words: &str, name: &str) -> bool {
    let bytes = words.as_bytes();
    let id = |i: usize| {
        bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_alphanumeric() || b"-_.".contains(b))
    };
    !name.is_empty()
        && (0..words.len()).any(|i| {
            if !bytes[i..].starts_with(name.as_bytes()) {
                return false;
            }
            let end = i + name.len();
            !(i > 0 && id(i - 1) || i > 1 && bytes[i - 1] == b':' && id(i - 2))
                && (!id(end) || bytes[end] == b'.' && !id(end + 1))
        })
}
fn model_limit(t: Target<'_>, why: Reason, b: &ErrorBody, h: &HeaderMap) -> bool {
    let s = &b.words;
    if !matches!(why, Quota | Credit | Rate) || t.model.is_empty() {
        return false;
    }
    if MODEL_COOLING.is_match(s) {
        return true;
    }
    if why == Credit {
        return false;
    }
    let model = t.model.to_lowercase();
    let w = s.to_lowercase();
    if named(&w, &model)
        || model
            .rsplit_once('/')
            .is_some_and(|(_, name)| named(&w, name))
    {
        return true;
    }
    if t.google() && ANTIGRAVITY_POOL_QUOTA.is_match(s)
        || !t.google() && AGY_BRIDGE_QUOTA.is_match(s)
    {
        return true;
    }
    if why == Quota
        && ((RESETS_WHEN.is_match(s) && OTHER_MODELS.is_match(s))
            || t.vendor == Vendor::Cline && CLINE_FREE_LIMIT.is_match(s)
            || t.vendor == Vendor::OpenCode && FREE_USAGE_LIMIT.is_match(s)
            || trial(t, b))
    {
        return true;
    }
    if !t.claude() {
        return false;
    }
    if let Some(m) = CLAUDE_FAMILY_WORDS.captures(&w)
        && !matches!(
            &m[1],
            "usage"
                | "session"
                | "weekly"
                | "monthly"
                | "daily"
                | "hourly"
                | "rate"
                | "plan"
                | "message"
                | "credit"
                | "credits"
                | "free"
                | "extra"
                | "overage"
        )
        && model.contains(&m[1])
    {
        return true;
    }
    let claim = header(h, "anthropic-ratelimit-unified-representative-claim").to_ascii_lowercase();
    why == Rate
        && !matches!(
            claim.as_str(),
            "five_hour" | "seven_day" | "overage" | "session" | "weekly"
        )
        && !CLAUDE_WINDOW_WORDS.is_match(&w)
}
fn trial(t: Target<'_>, b: &ErrorBody) -> bool {
    if t.vendor != Vendor::Zcode || !t.model.to_ascii_lowercase().ends_with("-trial") {
        return false;
    }
    let s = b.json["error"]["message"]
        .as_str()
        .or_else(|| b.json["message"].as_str())
        .unwrap_or(&b.words)
        .trim();
    match b.status {
        400 => ZCODE_ENDED_WORDS
            .captures(s)
            .is_some_and(|m| m[1].eq_ignore_ascii_case(t.model)),
        429 => ZCODE_SPENT_WORDS
            .captures(s)
            .is_some_and(|m| format!("{}-trial", &m[1]).eq_ignore_ascii_case(t.model)),
        _ => false,
    }
}
fn remote(t: Target<'_>, why: Reason, h: &HeaderMap) -> bool {
    matches!(why, Quota | Credit | Rate | Verify | Restricted)
        && (t.vendor == Vendor::Remote || !header(h, "x-magpie-answered-there").is_empty())
        && header(h, "x-magpie-limit-reset").is_empty()
        && header(h, "x-magpie-key-limit-there").is_empty()
}
pub(super) fn exponential(n: u32, cap: Option<Duration>, default: Duration) -> Duration {
    (MINUTE * (1 << n.saturating_sub(1).min(10)))
        .min(cap.filter(|d| !d.is_zero()).unwrap_or(default).min(DAY * 8))
}
fn rung(prev: Option<&Rest>, now: Timestamp) -> u32 {
    prev.filter(|p| p.failures > 0)
        .map_or(1, |p| p.failures.saturating_add(u32::from(p.until <= now)))
}
struct Times<'a> {
    now: Timestamp,
    table: &'a RestTable,
    credits: bool,
    retry: Option<Duration>,
    noted: Option<Duration>,
    body: Option<Duration>,
    window: Option<Duration>,
}
impl Times<'_> {
    fn rate(&self, r: &mut Rest, prev: Option<&Rest>, cap: Option<Duration>) -> Duration {
        let now = self.now;
        let n = prev.filter(|p| p.reason == Rate).map_or(1, |p| {
            p.failures.max(1).saturating_add(u32::from(now >= p.until))
        });
        r.failures = n;
        r.by = if n > 1 { By::Backoff } else { By::Cooldown };
        let d = exponential(n, cap, MINUTE * 30);
        let mut said = self.retry.unwrap_or_default();
        let mut by = By::RetryAfter;
        for w in [self.noted, self.body].into_iter().flatten() {
            if w > said {
                said = w.min(DAY * 8);
                by = By::Resets
            }
        }
        if said >= d {
            r.by = by;
            said
        } else {
            d
        }
    }
    fn credit(
        &self,
        t: Target<'_>,
        r: &mut Rest,
        s: &str,
        prev: Option<&Rest>,
    ) -> (Duration, bool) {
        let now = self.now;
        r.by = By::Credit;
        if t.agent == "codex" {
            let d = if let Some(w) = self.body.or(self.noted) {
                r.by = By::Resets;
                w
            } else if let Some(w) = self.window {
                r.by = By::Window;
                w
            } else if let Some(w) = self.retry.filter(|w| *w > HOUR * 5) {
                r.by = By::RetryAfter;
                w
            } else {
                HOUR * 5
            };
            return (d.min(DAY * 35), false);
        }
        if t.account() || r.remote {
            return (CREDIT[0], true);
        }
        if let Some(w) = self.body.or(self.noted) {
            r.by = By::Resets;
            return (w.min(DAY * 35), false);
        }
        if self.retry.is_some() || CREDIT_SOON.is_match(s) {
            return (CREDIT[0], true);
        }
        r.failures = rung(prev.filter(|p| p.reason == Credit), now);
        (CREDIT[(r.failures as usize).min(CREDIT.len()) - 1], true)
    }
    fn quota(
        &self,
        t: Target<'_>,
        r: &mut Rest,
        s: &str,
        own: Option<Duration>,
    ) -> (Duration, bool) {
        let table = self.table;
        let now = self.now;
        let own = own.filter(|d| !d.is_zero());
        let mut guessed = false;
        let cline = || {
            if t.vendor == Vendor::Cline && CLINE_FREE_LIMIT.is_match(s) {
                TRY_AGAIN_IN.captures(s).and_then(span)
            } else {
                None
            }
        };
        let d = if let Some(w) = self.body.or_else(cline).or(self.noted) {
            r.by = By::Resets;
            w
        } else if let Some(w) = self.window {
            r.by = By::Window;
            w
        } else if let Some(w) = self.retry.filter(|w| *w < HOUR || own <= Some(*w)) {
            r.by = By::RetryAfter;
            w
        } else {
            r.by = By::Quota;
            if let Some(w) = own {
                w
            } else if t.vendor == Vendor::Copilot && t.agent == "copilot" && r.status == 402 {
                let steps = [MINUTE * 15, HOUR, HOUR * 4, HOUR * 12, DAY];
                r.failures = [t.key, &t.model_key()]
                    .into_iter()
                    .map(|k| {
                        rung(
                            table
                                .history(k, now)
                                .filter(|p| p.by == By::Quota && p.reason == Quota),
                            now,
                        )
                    })
                    .max()
                    .unwrap_or(1)
                    .min(5);
                steps[r.failures as usize - 1]
            } else {
                guessed = true;
                MINUTE * 15
            }
        };
        (
            d.min(if r.by == By::Resets && MONTHLY_WORDS.is_match(s) {
                DAY * 35
            } else {
                DAY * 8
            }),
            guessed,
        )
    }
}
impl Rest {
    pub(super) fn new(t: Target<'_>, status: u16, reason: Reason, now: Timestamp) -> Self {
        Self {
            key: t.key.into(),
            model: String::new(),
            reason,
            status,
            by: By::Cooldown,
            until: now,
            failures: 0,
            vendor_time: false,
            message: String::new(),
            link: None,
            remote: false,
            probe: None,
            first: false,
            ask_at: None,
            agent: t.agent.into(),
            user: t.user.into(),
            window_scope: None,
            counted: Vec::new(),
            step: 0,
            probing: false,
            probe_spent: false,
        }
    }
    pub(super) fn scope_to(&mut self, t: Target<'_>) {
        self.key = t.model_key();
        self.model = t.model.into()
    }
    fn other(&mut self, t: Target<'_>, times: &Times<'_>, o: &Options<'_>) -> Duration {
        let Times {
            table, now, window, ..
        } = *times;
        let mut keys = vec![t.model_key()];
        if self.reason != Unserved && !t.model.is_empty() {
            keys.insert(0, t.key.into())
        }
        let again = keys.iter().any(|k| {
            table
                .get(k, now)
                .is_some_and(|p| matches!(p.reason, Other | Unserved | Overloaded))
        });
        self.by = By::Backoff;
        for k in keys {
            let n = table
                .failures(&k, now)
                .saturating_add(u32::from(!again))
                .max(1);
            if !again {
                self.counted.push((k.clone(), n))
            }
            if n > self.failures {
                self.failures = n;
                if k != t.key {
                    self.scope_to(t)
                }
            }
        }
        if let Some(w) = window
            && self.reason != Unserved
            && t.account()
            && !matches!(self.status, 401 | 403)
        {
            self.by = By::Window;
            self.key = t.key.into();
            self.model.clear();
            return w.min(DAY * 8);
        }
        exponential(self.failures, o.rest_cap, MINUTE * 10)
    }
}

pub(super) struct Classified<'a> {
    pub body: &'a ErrorBody,
    pub reason: Reason,
    pub message: &'a str,
}

pub(super) fn plan(
    t: Target<'_>,
    reply: &Reply<'_>,
    o: &Options<'_>,
    table: &RestTable,
    classified: Classified<'_>,
) -> Option<Rest> {
    let Classified {
        body: b,
        reason: why,
        message,
    } = classified;
    let now = reply.now;
    let h = reply.headers;
    let s = &b.words;
    if o.limit_rest_off && (matches!(why, Credit | Quota | Rate) || b.status == 429) {
        return None;
    }
    let share = if o.ordered_or_drain { 100. } else { 98. };
    let credits =
        t.agent == "codex" && o.spend_credits && o.allowance.is_some_and(Allowance::on_credits);
    let full = o
        .allowance
        .filter(|a| why == Credit || !credits && (t.account() || !a.on_credits()))
        .and_then(|a| a.full(t.model, share, now))
        .and_then(|at| remaining(at, now));
    if o.no_fail_rest
        && matches!(why, Other | Overloaded)
        && !matches!(b.status, 401 | 403)
        && (!t.account() || full.is_none())
    {
        return None;
    }
    let mut r = Rest::new(t, b.status, why, now);
    if why == Quota && !t.account() {
        r.user = t.allowance_id.into();
    }
    r.message = message.into();
    r.remote = remote(t, why, h);
    let pooled = why == Quota
        && t.account()
        && (matches!(t.agent, "gemini" | "antigravity")
            || o.allowance.is_some_and(|a| a.pooled(t.model, share, now)));
    if r.remote
        || pooled
        || matches!(why, Unserved | Overloaded)
        || model_limit(t, why, b, h)
        || matches!(why, Credit | Quota) && (t.paid_beside_free || t.own_free)
        || why == Rate && (t.free_pool(b, o.shared_pool) || t.own_free)
    {
        r.scope_to(t)
    }
    let times = Times {
        now,
        table,
        credits,
        retry: retry_after(h, now),
        noted: header(h, "x-magpie-resets-at")
            .parse()
            .ok()
            .and_then(|n| epoch(n, now)),
        body: reset(s, &b.json, now),
        window: full,
    };
    Some(times.schedule(t, r, o, b))
}
impl Times<'_> {
    fn schedule(&self, t: Target<'_>, mut r: Rest, o: &Options<'_>, b: &ErrorBody) -> Rest {
        let now = self.now;
        let table = self.table;
        let s = &b.words;
        let why = r.reason;
        let prev = table.history(&r.key, now);
        let mut guess = false;
        let d = match why {
            Credit => {
                let (d, g) = self.credit(t, &mut r, s, prev);
                guess = g;
                d
            }
            Quota if self.credits => {
                r.by = By::Credits;
                MINUTE
            }
            Quota => {
                let (d, g) = self.quota(t, &mut r, s, o.quota_rest);
                guess = g;
                d
            }
            Rate => self.rate(&mut r, prev, o.rest_cap),
            Restricted if t.google() && GOOGLE_TO_S.is_match(s) => {
                r.by = By::Disabled;
                DAY * 30
            }
            Restricted => {
                r.by = By::Restricted;
                HOUR * 2
            }
            Verify => {
                r.by = By::Verify;
                r.link = super::body::verify_link(b).map(str::to_owned);
                MINUTE * 30
            }
            Overloaded => {
                r.by = By::Overloaded;
                r.failures = table.run(&r.key, now, Overloaded);
                let n = (1u32 << r.failures.saturating_sub(1).min(10)).min(20);
                let jitter = o
                    .overload_jitter
                    .filter(|j| j.is_finite())
                    .unwrap_or(1.)
                    .clamp(0.8, 1.2);
                let delay = Duration::from_secs_f64(30. * n as f64 * jitter);
                if let Some(wait) = self.retry.filter(|w| *w > delay) {
                    r.vendor_time = true;
                    wait.min(MINUTE * 10)
                } else {
                    delay
                }
            }
            _ => r.other(t, self, o),
        };
        r.until = now.after(d);
        if r.by == By::Window {
            r.window_scope = o.allowance.and_then(|a| a.window_scope.clone());
        }
        r.vendor_time |= matches!(r.by, By::RetryAfter | By::Resets | By::Window);
        if guess {
            r.first = prev.is_none_or(|p| !matches!(p.reason, Credit | Quota));
            r.ask_at = Some(now.after(MINUTE));
        }
        if self.retry.is_none()
            && !t.account()
            && t.list_probe
            && r.key == t.key
            && why == Other
            && r.by == By::Backoff
            && matches!(r.status, 0 | 408 | 500..)
            && let Some(at) = table::probe_at(now, r.until, 0)
        {
            r.probe_spent = table.missed(t.key, now);
            r.probe = (!r.probe_spent).then_some(at);
        }
        r
    }
}
