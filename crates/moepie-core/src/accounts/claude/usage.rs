//! Interpret the JSON result of `claude -p /usage` without retaining CLI messages.

use super::reset::reset;
use crate::clock::{TimeZone, Timestamp};
use regex_lite::Regex;
use serde::Deserialize;
use std::{sync::LazyLock, time::Duration};

const SESSION: Duration = Duration::from_secs(5 * 3600);
const WEEK: Duration = Duration::from_secs(7 * 24 * 3600);
const UNAVAILABLE: &str =
    "You are currently using your subscription to power your Claude Code usage";

static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").unwrap());
static DENIED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(401|403)\b|not (logged|signed) in|signed out|sign-in (has )?expired|unauthorized|forbidden|authentication (failed|required)|invalid (access )?token|(session|usage) limit|hit your limit").unwrap()
});
static LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^Current (session|week(?: \(([^)]+)\))?):\s*([0-9.]+)% used(?:\s*·\s*resets (.+))?$",
    )
    .unwrap()
});

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum UsageError {
    #[error("Claude Code did not report usage this time")]
    Temporary,
    #[error("Claude Code denied the usage request")]
    Denied,
    #[error("Claude Code returned an unreadable usage result")]
    Invalid,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub name: String,
    pub model: String,
    pub span: Duration,
    pub used: f64,
    pub resets_at: Option<Timestamp>,
    pub not_read_since: Option<Timestamp>,
    pub display: Option<&'static str>,
}

impl Window {
    pub(super) fn new(
        scope: &str,
        span: Duration,
        used: f64,
        resets_at: Option<Timestamp>,
    ) -> Self {
        let name = if span == SESSION {
            "5 hours".into()
        } else if scope.is_empty() {
            "7 days".into()
        } else {
            format!("7 days · {scope}")
        };
        Self {
            name,
            model: scope.to_lowercase().replace([' ', '.'], "-"),
            span,
            used,
            resets_at,
            not_read_since: None,
            display: None,
        }
    }

    pub(super) fn elapsed(&mut self, sampled: Timestamp, now: Timestamp) {
        if let Some(reset) = self.resets_at.filter(|&t| t <= now) {
            self.not_read_since = (reset > sampled).then_some(reset);
            self.used = 0.0;
            self.resets_at = None;
        }
    }
}

#[derive(Deserialize)]
struct ResultLine {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    is_error: bool,
    #[serde(default)]
    result: String,
}

pub(super) fn result(bytes: &[u8]) -> Result<String, UsageError> {
    let item = serde_json::from_slice::<ResultLine>(bytes)
        .ok()
        .or_else(|| {
            serde_json::from_slice::<Vec<ResultLine>>(bytes)
                .ok()?
                .into_iter()
                .rev()
                .find(|r| r.kind == "result")
        })
        .ok_or(UsageError::Invalid)?;
    if DENIED.is_match(&item.result) {
        return Err(UsageError::Denied);
    }
    if item.is_error {
        return Err(UsageError::Invalid);
    }
    Ok(item.result)
}

fn window(line: &str, now: Timestamp, local: &TimeZone) -> Option<Window> {
    let parts = LINE.captures(line.trim())?;
    let span = if &parts[1] == "session" {
        SESSION
    } else {
        WEEK
    };
    let mut scope = parts.get(2).map_or("", |m| m.as_str().trim());
    if scope.to_ascii_lowercase().ends_with(" only") {
        scope = scope[..scope.len() - 5].trim();
    }
    if scope.eq_ignore_ascii_case("all models") {
        scope = "";
    }
    let used: f64 = parts[3].parse().ok()?;
    if !used.is_finite() || scope.len() > 100 || scope.chars().any(char::is_control) {
        return None;
    }
    let resets_at = parts
        .get(4)
        .and_then(|s| reset(s.as_str(), now, local, span));
    Some(Window::new(scope, span, used, resets_at))
}

pub fn parse(text: &str, now: Timestamp, local: &TimeZone) -> Result<Vec<Window>, UsageError> {
    let cleaned = ANSI.replace_all(text, "");
    let text = cleaned.trim();
    if DENIED.is_match(text) {
        return Err(UsageError::Denied);
    }
    let mut out: Vec<Window> = Vec::new();
    for w in text.lines().filter_map(|line| window(line, now, local)) {
        if !out.iter().any(|old| old.name == w.name) {
            out.push(w);
        }
    }
    if text.to_ascii_lowercase().contains("using your overages") {
        let resets_at = out
            .iter()
            .filter(|w| w.used >= 100.0)
            .filter_map(|w| w.resets_at)
            .max();
        out.push(Window {
            name: "Extra usage".into(),
            model: String::new(),
            span: Duration::ZERO,
            used: 100.0,
            resets_at,
            not_read_since: None,
            display: Some("In use"),
        });
    }
    if !out.is_empty() {
        Ok(out)
    } else if text.is_empty()
        || text
            .lines()
            .any(|s| s.trim().trim_end_matches('.') == UNAVAILABLE)
    {
        Err(UsageError::Temporary)
    } else {
        Err(UsageError::Invalid)
    }
}
