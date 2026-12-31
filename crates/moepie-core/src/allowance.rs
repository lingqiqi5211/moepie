//! A reading supplied by the caller. Percentages run from zero to 100.
use jiff::Timestamp;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

const DAY: Duration = Duration::from_secs(86400);
const WEEK: Duration = Duration::from_secs(7 * 86400);
pub const FRESH_PACE: f64 = 100.0 / 168.0;
pub type Matcher = Arc<dyn Fn(&str) -> bool + Send + Sync>;
#[derive(Default, Clone)]
pub struct Limit {
    pub used: f64,
    pub resets: Option<Timestamp>,
    pub span: Duration,
    /// Lowercase substring. A matcher, when present, must also accept the model.
    pub model: String,
    pub amount: f64,
    pub of: f64,
    pub unit: String,
    pub matches: Option<Matcher>,
    pub partial: bool,
    pub name: String,
    pub runs_out: Option<Timestamp>,
    pub credits: bool,
    pub balance: Option<f64>,
}
impl Limit {
    fn scoped(&self) -> bool {
        !self.model.is_empty() || self.matches.is_some()
    }
    fn expired(&self, now: Timestamp) -> bool {
        self.resets.is_some_and(|at| at <= now)
    }
    fn current(&self, now: Timestamp) -> f64 {
        if self.expired(now) { 0. } else { self.used }
    }
}
#[derive(Default, Clone)]
pub struct Window {
    pub limit: Limit,
    pub aside: bool,
    pub text: bool,
    pub unlimited: bool,
    /// Only set for an Antigravity reading that groups effort variants.
    pub family: bool,
    pub reset_secs: u64,
}
#[derive(Clone)]
pub struct Allowance {
    pub limits: Vec<Limit>,
    /// A window sampled for a particular project expires on a project change.
    /// The routing layer never needs the private project identifier.
    pub window_scope: Option<std::sync::Weak<()>>,
    /// Supply only for an enabled auto-reset with remaining resets and usage.
    pub reset_runs_out: Option<Timestamp>,
    pub reset_lead: Duration,
}
impl Default for Allowance {
    fn default() -> Self {
        Self {
            limits: vec![],
            window_scope: None,
            reset_runs_out: None,
            reset_lead: Duration::from_secs(1800),
        }
    }
}

fn family(id: &str) -> &str {
    [
        "-extra-high",
        "-extra-low",
        "-xhigh",
        "-minimal",
        "-low",
        "-medium",
        "-high",
    ]
    .into_iter()
    .find_map(|s| id.strip_suffix(s).filter(|v| !v.is_empty()))
    .unwrap_or(id)
}
fn earlier(a: Option<Timestamp>, b: Option<Timestamp>) -> Option<Timestamp> {
    a.into_iter().chain(b).min()
}
fn seconds(a: Timestamp, b: Timestamp) -> f64 {
    (a.as_nanosecond() - b.as_nanosecond()) as f64 / 1e9
}

impl Allowance {
    pub fn from_windows(windows: Vec<Window>, now: Timestamp) -> Self {
        let mut groups = HashMap::<String, Vec<String>>::new();
        for w in &windows {
            if w.family && !w.aside && !w.limit.model.is_empty() {
                groups
                    .entry(family(&w.limit.model).into())
                    .or_default()
                    .push(w.limit.model.clone());
            }
        }
        let families: HashMap<_, Matcher> = groups
            .into_iter()
            .filter(|(_, v)| v.len() > 1)
            .map(|(k, mut v)| {
                v.push(k.clone());
                let ids: HashSet<_> = v.into_iter().collect();
                (k, Arc::new(move |id: &str| ids.contains(id)) as Matcher)
            })
            .collect();
        let limits = windows
            .into_iter()
            .filter(|w| !w.aside && !w.text)
            .map(|w| {
                let mut l = w.limit;
                if w.family
                    && l.matches.is_none()
                    && let Some(m) = families.get(family(&l.model))
                {
                    l.model.clear();
                    l.matches = Some(m.clone());
                }
                if l.resets.is_none() && w.reset_secs > 0 {
                    l.resets = now.checked_add(Duration::from_secs(w.reset_secs)).ok();
                }
                if l.balance.is_some_and(|b| b <= 0.) {
                    l.used = l.used.max(100.);
                }
                l
            })
            .collect();
        Self {
            limits,
            ..Self::default()
        }
    }
    fn matching(&self, model: &str) -> impl Iterator<Item = &Limit> {
        let model = model.to_lowercase();
        self.limits.iter().filter(move |l| {
            model.contains(&l.model) && l.matches.as_ref().is_none_or(|f| f(&model))
        })
    }
    pub fn on_credits(&self) -> bool {
        self.limits.iter().any(|l| l.credits)
    }
    pub fn week_used_up(&self, now: Timestamp) -> bool {
        self.limits
            .iter()
            .any(|l| !l.scoped() && l.span >= DAY && l.used >= 100. && l.resets > Some(now))
    }
    pub fn restarts(&self, now: Timestamp) -> Option<Timestamp> {
        let end = self.reset_runs_out.filter(|t| *t > now)?;
        let at = end.checked_sub(self.reset_lead).unwrap_or(now);
        let stopped = self
            .limits
            .iter()
            .any(|l| !l.scoped() && l.used >= 100. && l.resets.is_none_or(|t| t >= at));
        Some(if stopped { now } else { at.max(now) })
    }

    // Displayed usage forgets elapsed windows. Renewal projects the *next* window,
    // including an unused window which has not started yet.
    fn ordered(
        &self,
        model: &str,
        now: Timestamp,
        project: bool,
    ) -> Vec<(&Limit, f64, Option<Timestamp>)> {
        let restart = self.restarts(now);
        let mut rows: Vec<_> = self
            .matching(model)
            .map(|l| {
                let mut at = l.resets.filter(|t| *t > now);
                let mut used = l.current(now);
                if project {
                    if at.is_none() {
                        used = 0.;
                        if !l.span.is_zero() {
                            at = now.checked_add(l.span).ok();
                        }
                    }
                    at = earlier(earlier(at, l.runs_out.filter(|t| *t > now)), restart);
                }
                (l, used, at)
            })
            .collect();
        rows.sort_by_key(|(l, _, at)| std::cmp::Reverse((l.span, *at)));
        rows
    }
    pub fn for_model(&self, model: &str, now: Timestamp) -> (f64, Vec<Option<Timestamp>>) {
        let rows = self.ordered(model, now, false);
        (
            rows.iter().fold(0_f64, |u, r| u.max(r.1)),
            rows.iter().map(|r| r.2).collect(),
        )
    }
    pub fn fullest(&self, model: &str, now: Timestamp) -> Option<Timestamp> {
        self.matching(model)
            .fold((-1., None), |(u, at), l| {
                let v = l.current(now);
                let t = l.resets.filter(|t| *t > now);
                if v > u || v == u && t > at {
                    (v, t)
                } else {
                    (u, at)
                }
            })
            .1
    }
    pub fn count(&self, model: &str, now: Timestamp) -> (f64, f64, &str) {
        let mut best = -1.;
        let mut result = (0., 0., "");
        for l in self.matching(model) {
            if l.current(now) > best {
                best = l.current(now);
                result = (if l.expired(now) { 0. } else { l.amount }, l.of, &l.unit);
            }
        }
        result
    }
    pub fn renewal(&self, model: &str, now: Timestamp) -> Vec<Option<Timestamp>> {
        self.ordered(model, now, true)
            .into_iter()
            .map(|r| r.2)
            .collect()
    }
    /// Leading budgets that cannot run out even if the next budget is fully used.
    pub fn unreached(&self, model: &str, now: Timestamp) -> usize {
        self.ordered(model, now, true)
            .windows(2)
            .take_while(|pair| {
                let (big, used, Some(end)) = pair[0] else {
                    return false;
                };
                let (next, _, Some(start)) = pair[1] else {
                    return false;
                };
                big.of > 0.
                    && next.of > 0.
                    && big.unit == next.unit
                    && next.span >= DAY
                    && big.span > next.span
                    && start < end
                    && big.of * (100. - used.clamp(0., 100.)) / 100.
                        > next.of * seconds(end, start) / next.span.as_secs_f64()
            })
            .count()
    }
    pub fn left(&self, model: &str) -> Option<(f64, &str)> {
        self.matching(model)
            .filter_map(|l| Some((l.balance?, l.unit.as_str())))
            .min_by(|a, b| a.0.total_cmp(&b.0))
    }
    pub fn lapse(&self, model: &str, now: Timestamp) -> Option<Timestamp> {
        self.matching(model)
            .filter_map(|l| l.runs_out)
            .filter(|t| *t > now)
            .min()
    }
    pub fn full(&self, model: &str, share: f64, now: Timestamp) -> Option<Timestamp> {
        self.matching(model)
            .filter(|l| l.used >= share)
            .filter_map(|l| l.resets)
            .filter(|t| *t > now)
            .max()
    }
    pub fn pooled(&self, model: &str, share: f64, now: Timestamp) -> bool {
        let mut full = false;
        for l in self.matching(model) {
            if l.used >= share && !l.expired(now) {
                if !l.scoped() {
                    return false;
                }
                full = true;
            }
        }
        full || !self.limits.is_empty() && self.limits.iter().all(Limit::scoped)
    }
    /// Percentage points per hour, with the limiting deadline if known.
    pub fn pace(&self, model: &str, now: Timestamp) -> (f64, Option<Timestamp>) {
        let restart = self.restarts(now);
        let mut long = None;
        let mut short = None;
        let mut used = 0_f64;
        let mut partial = false;
        for l in self.matching(model) {
            partial |= l.partial;
            let u = l.current(now).clamp(0., 100.);
            let span = if l.span.is_zero() { WEEK } else { l.span };
            let mut due = l.resets.filter(|t| *t > now);
            let mut until = due.map_or(span.as_secs_f64(), |t| seconds(t, now));
            if let Some(at) = restart
                && seconds(at, now) < until
            {
                due = Some(at);
                until = seconds(at, now);
            }
            let pace = (100. - u) / (until.max(3600.) / 3600.);
            let best = if span < DAY {
                used = used.max(u);
                &mut short
            } else {
                &mut long
            };
            if best.is_none_or(|(p, _)| pace < p) {
                *best = Some((pace, due));
            }
        }
        long.or(short.filter(|_| !partial))
            .unwrap_or(((100. - used) / 168., None))
    }
}
