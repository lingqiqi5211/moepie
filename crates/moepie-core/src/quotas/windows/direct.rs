use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    time::Duration,
};

use super::{Histories, models, period};
use crate::{
    accounts::antigravity::timeline::Event,
    clock::Timestamp,
    quotas::{Card, Point, Window, history::records_share},
    usage::Record,
};

const DROP_EPS: f64 = 0.05;
const MAX_COMPLETION_MS: i64 = 30 * 60 * 1_000;

pub(super) struct Account<'a> {
    pub(super) card: &'a Card,
    pub(super) id: &'a str,
    pub(super) aliases: &'a [&'a str],
}

pub(super) struct Direct<'a> {
    attribution: Attribution<'a>,
    gateway: Gateway,
    logs: Vec<Pending>,
}

impl<'a> Direct<'a> {
    pub(super) fn new(
        accounts: &'a [Account<'a>],
        lines: &Histories,
        events: Vec<Event>,
        now: Timestamp,
    ) -> Self {
        Self {
            attribution: Attribution::new(accounts, |card, w| lines.points(card, w), events, now),
            gateway: Gateway::default(),
            logs: Vec::new(),
        }
    }

    /// The caller supplies local gateway rows with their original IDs.
    pub(super) fn remember_gateway(&mut self, row: &Record) {
        if matches!(row.source.as_str(), "" | "gateway") && counted(row) {
            self.gateway.remember(row);
        }
    }

    /// `at` is the parsed request start. The caller verifies local provenance.
    pub(super) fn push_log(&mut self, at: Timestamp, row: Record) {
        if row.source == "log"
            && counted(&row)
            && let Some(provider) = quota_provider(&row)
            && self.attribution.tracks.contains_key(provider)
        {
            self.logs.push(Pending { at, provider, row });
        }
    }

    pub(super) fn finish(self, mut emit: impl FnMut(Timestamp, Record)) -> Option<Timestamp> {
        let skipped = self.gateway.skipped(&self.logs);
        let mut first: Option<Timestamp> = None;
        for (call, skip) in self.logs.into_iter().zip(skipped) {
            if skip {
                continue;
            }
            let Some(account) = self.attribution.choose(&call) else {
                continue;
            };
            first = Some(first.map_or(call.at, |previous| previous.min(call.at)));
            let mut row = call.row;
            row.provider = call.provider.into();
            row.account_id = account.id.into();
            row.provider_account.clone_from(&account.card.user);
            emit(call.at, row);
        }
        first
    }
}

fn counted(row: &Record) -> bool {
    !row.is_rejected() && !row.handed_on && row.input.saturating_add(row.output) > 0
}

fn quota_provider(row: &Record) -> Option<&'static str> {
    let upstream = row.session_provider.trim().to_ascii_lowercase();
    let upstream = upstream.as_str();
    match row.agent.as_str() {
        "claude" | "claude-desktop" => {
            matches!(upstream, "" | "anthropic" | "claude").then_some("claude")
        }
        "codex" => matches!(upstream, "" | "openai" | "codex").then_some("codex"),
        "agy" => matches!(upstream, "" | "antigravity" | "google").then_some("antigravity"),
        _ => match upstream {
            "copilot" | "github-copilot" => Some("copilot"),
            "anthropic" | "claude" => Some("claude"),
            "codex" => Some("codex"),
            "workbuddy" | "workbuddy-ai" => Some("workbuddy"),
            _ => None,
        },
    }
}

struct Pending {
    at: Timestamp,
    provider: &'static str,
    row: Record,
}

#[derive(Default)]
struct Ids<K> {
    request: HashMap<K, Option<usize>>,
    response: HashMap<K, Option<usize>>,
}

fn index<K: AsRef<str> + Eq + Hash>(map: &mut HashMap<K, Option<usize>>, key: K, position: usize) {
    if !key.as_ref().is_empty() {
        map.entry(key)
            .and_modify(|entry| *entry = None)
            .or_insert(Some(position));
    }
}

#[derive(Default)]
struct Gateway {
    ids: Ids<String>,
    responses: Vec<String>,
}

impl Gateway {
    fn remember(&mut self, row: &Record) {
        if row.request_id.is_empty() && row.response_id.is_empty() {
            return;
        }
        let position = self.responses.len();
        index(&mut self.ids.request, row.request_id.clone(), position);
        index(&mut self.ids.response, row.response_id.clone(), position);
        self.responses.push(row.response_id.clone());
    }

    fn skipped(&self, logs: &[Pending]) -> Vec<bool> {
        let mut skipped = vec![false; logs.len()];
        let mut copies = HashSet::new();
        let mut local = Ids::default();
        for (position, call) in logs.iter().enumerate() {
            if let Some(copy) = CopyKey::of(call)
                && !copies.insert(copy)
            {
                skipped[position] = true;
                continue;
            }
            index(&mut local.request, call.row.request_id.as_str(), position);
            if call.provider == "codex" {
                index(&mut local.response, call.row.response_id.as_str(), position);
            }
        }

        let mut paired = HashSet::new();
        for (&id, &position) in &local.response {
            if let (Some(log), Some(Some(gateway))) = (position, self.ids.response.get(id)) {
                skipped[log] = true;
                paired.insert(*gateway);
            }
        }
        for (&id, &position) in &local.request {
            let (Some(log), Some(Some(gateway))) = (position, self.ids.request.get(id)) else {
                continue;
            };
            let local_response = &logs[log].row.response_id;
            let gateway_response = &self.responses[*gateway];
            let compatible = local_response.is_empty()
                || gateway_response.is_empty()
                || local_response == gateway_response;
            if !skipped[log] && compatible && paired.insert(*gateway) {
                skipped[log] = true;
            }
        }
        skipped
    }
}

#[derive(Eq, Hash, PartialEq)]
struct CopyKey<'a> {
    provider: &'a str,
    actor: &'a str,
    account: &'a str,
    session_account: &'a str,
    request: &'a str,
    response: &'a str,
    operation: &'a str,
    model: &'a str,
    effort: &'a str,
    at: Timestamp,
    tokens: [i64; 6],
    status: i64,
}

impl<'a> CopyKey<'a> {
    fn of(call: &'a Pending) -> Option<Self> {
        let row = &call.row;
        let actor = [&row.subagent, &row.native_session, &row.session]
            .into_iter()
            .find(|id| !id.is_empty())
            .map_or("", String::as_str);
        if row.request_id.is_empty()
            && (call.provider != "codex" || row.response_id.is_empty() || actor.is_empty())
        {
            return None;
        }
        Some(Self {
            provider: call.provider,
            actor,
            account: &row.account_id,
            session_account: &row.session_account,
            request: &row.request_id,
            response: &row.response_id,
            operation: &row.operation,
            model: &row.model,
            effort: &row.effort,
            at: call.at,
            tokens: [
                row.input,
                row.output,
                row.cache_read,
                row.cache_write,
                row.cache_write_1h,
                row.reasoning,
            ],
            status: row.status,
        })
    }
}

struct Attribution<'a> {
    tracks: HashMap<&'a str, Vec<Track<'a>>>,
    events: Vec<Event>,
}

impl<'a> Attribution<'a> {
    fn new<'h>(
        accounts: &'a [Account<'a>],
        points: impl Fn(&Card, &Window) -> &'h [Point],
        mut events: Vec<Event>,
        now: Timestamp,
    ) -> Self {
        let mut tracks: HashMap<&str, Vec<Track<'a>>> = HashMap::new();
        for account in accounts.iter().filter(|account| eligible(account)) {
            let card = account.card;
            let at = period::read_at(card, now);
            let mut lines: Vec<_> = card
                .windows
                .iter()
                .filter(|w| share_window(w, &card.windows))
                .map(|w| QuotaLine {
                    window: w,
                    brackets: line_brackets(w, at, points(card, w)),
                })
                .collect();
            lines.sort_by_key(|line| {
                let span = line.window.named_span();
                if span.is_zero() { Duration::MAX } else { span }
            });
            tracks
                .entry(card.provider.as_str())
                .or_default()
                .push(Track { account, lines });
        }
        events.retain(|event| event.at <= now);
        events.sort_by_key(|event| event.at);
        Self { tracks, events }
    }

    fn choose(&self, call: &Pending) -> Option<&'a Account<'a>> {
        let tracks = self.tracks.get(call.provider)?;
        let row = &call.row;
        if !row.account_id.is_empty() {
            let account = single(
                tracks
                    .iter()
                    .map(|track| track.account)
                    .filter(|account| account.id == row.account_id),
            )?;
            if !row.session_account.is_empty()
                && resolve(tracks, &row.session_account).is_none_or(|other| other.id != account.id)
            {
                return None;
            }
            return Some(account);
        }
        if !row.session_account.is_empty() {
            return resolve(tracks, &row.session_account);
        }
        if call.provider == "claude" && !row.model.to_ascii_lowercase().contains("claude") {
            return None;
        }
        single(tracks.iter().map(|track| track.account))
            .or_else(|| {
                single(
                    tracks
                        .iter()
                        .filter(|track| track.counts(&row.model, |w| w.used > 0.0))
                        .map(|track| track.account),
                )
            })
            .or_else(|| self.by_time(tracks, call))
    }

    fn by_time(&self, tracks: &[Track<'a>], call: &Pending) -> Option<&'a Account<'a>> {
        let end = completion(call.at, call.row.ms);
        let mut hits = drops(tracks, &call.row.model, end);
        if hits.is_empty() && end != call.at {
            hits = drops(tracks, &call.row.model, call.at);
        }
        if let Some(account) = single(hits.iter().map(|(account, _)| *account)) {
            return Some(account);
        }
        if call.provider != "antigravity" {
            return None;
        }
        let (user, confirmed) = active_at(&self.events, call.at)?;
        let active = resolve(tracks, user)?;
        if hits.is_empty() {
            return (confirmed
                && tracks.iter().any(|track| {
                    track.account.id == active.id && track.counts(&call.row.model, |_| true)
                }))
            .then_some(active);
        }
        let active_hit = hits.iter().any(|(account, _)| account.id == active.id);
        (active_hit
            && hits.iter().all(|(account, bracket)| {
                account.id == active.id || self.was_active(tracks, account, *bracket)
            }))
        .then_some(active)
    }

    fn was_active(&self, tracks: &[Track<'a>], account: &Account<'_>, bracket: Bracket) -> bool {
        let matches = |user: &str| resolve(tracks, user).is_some_and(|seat| seat.id == account.id);
        let after_lo = self.events.partition_point(|event| event.at <= bracket.lo);
        active_at(&self.events, bracket.lo).is_some_and(|(user, _)| matches(user))
            || self.events[after_lo..]
                .iter()
                .take_while(|event| event.at <= bracket.hi)
                .any(|event| matches(&event.user))
    }
}

fn eligible(account: &Account<'_>) -> bool {
    let card = account.card;
    !account.id.is_empty()
        && !card.user.is_empty()
        && card.error.is_empty()
        && card.from.is_empty()
        && card.balance.is_empty()
        && !card.gateway_key
}

fn share_window(w: &Window, all: &[Window]) -> bool {
    records_share(w) && models::known(all, w)
}

fn single<'a>(mut accounts: impl Iterator<Item = &'a Account<'a>>) -> Option<&'a Account<'a>> {
    let first = accounts.next()?;
    accounts
        .all(|account| account.id == first.id)
        .then_some(first)
}

fn resolve<'a>(tracks: &[Track<'a>], value: &str) -> Option<&'a Account<'a>> {
    if value.is_empty() {
        return None;
    }
    single(tracks.iter().map(|track| track.account).filter(|account| {
        account.id == value
            || account
                .aliases
                .iter()
                .any(|alias| alias.eq_ignore_ascii_case(value))
    }))
}

struct Track<'a> {
    account: &'a Account<'a>,
    lines: Vec<QuotaLine<'a>>,
}

struct QuotaLine<'a> {
    window: &'a Window,
    brackets: Vec<Bracket>,
}

impl Track<'_> {
    fn counts(&self, model: &str, accepts: impl Fn(&Window) -> bool) -> bool {
        let windows = &self.account.card.windows;
        self.lines
            .iter()
            .any(|line| accepts(line.window) && models::counts(windows, line.window, model))
    }

    fn drop_at(&self, model: &str, at: Timestamp) -> Option<Bracket> {
        let windows = &self.account.card.windows;
        for line in &self.lines {
            if !models::counts(windows, line.window, model) {
                continue;
            }
            let i = line.brackets.partition_point(|bracket| bracket.hi < at);
            let Some(bracket) = line.brackets.get(i).filter(|bracket| bracket.lo <= at) else {
                continue;
            };
            if bracket.dropped {
                return Some(*bracket);
            }
            if bracket.left_before > DROP_EPS {
                return None;
            }
        }
        None
    }
}

fn drops<'a>(tracks: &[Track<'a>], model: &str, at: Timestamp) -> Vec<(&'a Account<'a>, Bracket)> {
    tracks
        .iter()
        .filter_map(|track| {
            track
                .drop_at(model, at)
                .map(|bracket| (track.account, bracket))
        })
        .collect()
}

#[derive(Clone, Copy)]
struct Bracket {
    lo: Timestamp,
    hi: Timestamp,
    left_before: f64,
    dropped: bool,
}

fn line_brackets(w: &Window, at: Timestamp, history: &[Point]) -> Vec<Bracket> {
    let history = &history[..history.partition_point(|p| p.at <= at)];
    let live = Point::of(w, at, at);
    let append = history.last().is_none_or(|last| last.at < live.at);
    brackets(history.iter().copied().chain(append.then_some(live)))
}

fn brackets(points: impl IntoIterator<Item = Point>) -> Vec<Bracket> {
    let mut result: Vec<Bracket> = Vec::new();
    let mut previous = None;
    for point in points {
        let (start, left_before) = match previous {
            Some(last) if !point.starts_cycle_after(last) => (Some(last.at), last.left),
            _ => (cycle_floor(point, previous), 100.0),
        };
        previous = Some(point);
        if let Some(start) = start {
            let lo = result.last().map_or(start, |last| start.max(last.hi));
            if lo < point.at {
                result.push(Bracket {
                    lo,
                    hi: point.at,
                    left_before,
                    dropped: point.left < left_before - DROP_EPS,
                });
            }
        }
    }
    result
}

fn cycle_floor(point: Point, previous: Option<Point>) -> Option<Timestamp> {
    let start = point.start.filter(|start| *start < point.at);
    let reset = previous
        .and_then(|last| last.resets_at)
        .filter(|reset| *reset <= point.at);
    let full = previous
        .filter(|last| last.left >= 100.0 - DROP_EPS && last.at < point.at)
        .map(|last| last.at);
    start
        .max(reset)
        .max(full)
        .or_else(|| previous.map(|last| last.at))
}

fn completion(at: Timestamp, millis: i64) -> Timestamp {
    let millis = millis.clamp(0, MAX_COMPLETION_MS) as u64;
    at.checked_add(Duration::from_millis(millis))
        .unwrap_or(Timestamp::MAX)
}

fn active_at(events: &[Event], at: Timestamp) -> Option<(&str, bool)> {
    let i = events.partition_point(|event| event.at <= at);
    if i > 0 {
        Some((events[i - 1].user.as_str(), true))
    } else {
        let prev = events.first()?.prev.as_str();
        (!prev.is_empty()).then_some((prev, false))
    }
}

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/quota_direct/tests.rs"]
mod tests;
