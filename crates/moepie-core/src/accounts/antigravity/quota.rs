//! AI Code model buckets and agy's own shared-pool usage reports.
use super::models::{Experience, split};
use crate::{
    allowance::{Allowance, Limit},
    clock::Timestamp,
    logins::Error,
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

const FIVE_HOURS: Duration = Duration::from_secs(5 * 3600);
const WEEK: Duration = Duration::from_secs(7 * 86400);

#[derive(Clone)]
pub struct Window {
    pub pool: String,
    pub name: String,
    pub models: BTreeSet<String>,
    pub remaining: f64,
    pub resets: Option<Timestamp>,
    pub span: Duration,
}

impl Window {
    fn attach(&mut self, model: &Experience) {
        self.models.insert(model.model.id.clone());
        self.models.insert(split(&model.model.id).0.into());
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Bucket {
    #[serde(alias = "id")]
    bucket_id: String,
    window: String,
    refresh_window_label: String,
    #[serde(alias = "remaining_fraction")]
    remaining_fraction: Option<f64>,
    #[serde(alias = "reset_time")]
    reset_time: String,
    display_name: String,
    disabled: bool,
    model: ModelKey,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ModelKey {
    model_id: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Group {
    #[serde(alias = "name")]
    display_name: String,
    description: String,
    buckets: Vec<Bucket>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Summary {
    groups: Vec<Group>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    buckets: Vec<Bucket>,
    quota_summary: Option<Summary>,
}

#[derive(Deserialize)]
struct CliReport {
    status: String,
    command: Command,
}

#[derive(Deserialize)]
struct Command {
    name: String,
    data: Summary,
}

fn reading(bucket: &Bucket, pool: &str, name: String, span: Duration) -> Result<Window, Error> {
    let remaining = bucket.remaining_fraction.unwrap_or(0.);
    if !(0. ..=1.).contains(&remaining) {
        return Err(Error::Network);
    }
    let resets = (!bucket.reset_time.is_empty())
        .then(|| bucket.reset_time.parse())
        .transpose()
        .map_err(|_| Error::Network)?;
    Ok(Window {
        pool: pool.into(),
        name,
        models: BTreeSet::new(),
        remaining,
        resets,
        span,
    })
}

fn pool_name(name: &str) -> String {
    let name = name.trim();
    let end = if name.to_ascii_lowercase().ends_with(" models") {
        name.len() - 7
    } else {
        name.len()
    };
    name[..end].trim().replace(" and ", " & ")
}

fn window_label(bucket: &Bucket) -> &str {
    if bucket.window.is_empty() {
        &bucket.refresh_window_label
    } else {
        &bucket.window
    }
}

fn windows(group: &Group, timed_only: bool) -> Result<Vec<Window>, Error> {
    let pool = pool_name(&group.display_name);
    if pool.is_empty() || pool.len() > 160 || pool.chars().any(char::is_control) {
        return Ok(Vec::new());
    }
    let buckets = group.buckets.iter().filter(|b| !b.disabled);
    let has_timed = buckets.clone().any(|b| {
        matches!(
            window_label(b).to_ascii_lowercase().as_str(),
            "5h" | "weekly"
        )
    });
    if pool.eq_ignore_ascii_case("all") && !has_timed {
        return Ok(Vec::new());
    }
    buckets
        .filter_map(|b| {
            let (name, span) = match window_label(b).to_ascii_lowercase().as_str() {
                "5h" => ("5 hours", FIVE_HOURS),
                "weekly" => ("7 days", WEEK),
                _ if timed_only => return None,
                _ => (
                    [b.display_name.as_str(), window_label(b), &b.bucket_id]
                        .into_iter()
                        .find(|s| !s.is_empty())?,
                    Duration::ZERO,
                ),
            };
            Some(reading(b, &pool, name.into(), span))
        })
        .collect()
}

fn versioned(pool: &str) -> bool {
    pool.bytes().any(|c| c.is_ascii_digit())
}

fn names_model(pool: &str, model: &Experience) -> bool {
    versioned(pool)
        && [&model.model.name, &model.model.id.replace('-', " ")]
            .iter()
            .any(|name| {
                name.to_ascii_lowercase()
                    .strip_prefix(&pool.to_ascii_lowercase())
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with([' ', '(']))
            })
}

fn family(model: &Experience) -> &str {
    model.model.id.split(['-', '_']).next().unwrap_or_default()
}

pub fn from_cli(data: &[u8], models: &[Experience]) -> Result<Vec<Window>, Error> {
    let report: CliReport = serde_json::from_slice(data).map_err(|_| Error::Network)?;
    if report.status != "SUCCESS" || report.command.name != "usage" {
        return Err(Error::Network);
    }
    let mut result = Vec::new();
    for group in &report.command.data.groups {
        result.extend(windows(group, true)?);
    }
    if result.is_empty() {
        return Err(Error::Network);
    }
    for model in models {
        let pool = result
            .iter()
            .find(|w| names_model(&w.pool, model))
            .or_else(|| {
                let family = family(model);
                result.iter().find(|w| {
                    !family.is_empty()
                        && !versioned(&w.pool)
                        && w.pool.to_ascii_lowercase().contains(family)
                })
            })
            .map(|w| w.pool.clone());
        if let Some(pool) = pool {
            for w in result.iter_mut().filter(|w| w.pool == pool) {
                w.attach(model);
            }
        }
    }
    Ok(result)
}

pub fn from_ai_code(
    data: &[u8],
    models: &[Experience],
    now: Timestamp,
) -> Result<Vec<Window>, Error> {
    let report: Report = serde_json::from_slice(data).map_err(|_| Error::Network)?;
    let groups = report.quota_summary.unwrap_or_default().groups;
    let mut grouped = Vec::new();
    for group in &groups {
        grouped.push((group, windows(group, false)?));
    }
    let buckets: BTreeMap<_, _> = report
        .buckets
        .iter()
        .filter(|b| !b.model.model_id.is_empty())
        .map(|b| (b.model.model_id.as_str(), b))
        .collect();
    let mut separate = Vec::new();
    for model in models {
        let id = &model.model.id;
        let bucket = [model.quota_id.as_str(), id.as_str(), split(id).0]
            .into_iter()
            .find_map(|id| buckets.get(id));
        let observed = bucket
            .map(|b| reading(b, "", model.model.name.clone(), FIVE_HOURS))
            .transpose()?;
        let matched = grouped
            .iter_mut()
            .find(|(_, windows)| windows.first().is_some_and(|w| names_model(&w.pool, model)));
        if let Some((_, windows)) = matched {
            for w in windows {
                w.attach(model);
            }
            continue;
        }
        let Some(mut observed) = observed else {
            continue;
        };
        if let Some((_, windows)) = grouped.iter_mut().find(|(group, windows)| {
            let family = family(model);
            !family.is_empty()
                && windows.iter().any(|w| w.span == FIVE_HOURS)
                && windows.first().is_some_and(|w| !versioned(&w.pool))
                && format!("{} {}", group.display_name, group.description)
                    .to_ascii_lowercase()
                    .contains(family)
                && windows.iter().any(|w| same_reading(w, &observed))
        }) {
            for w in windows {
                w.attach(model);
            }
        } else {
            if observed
                .resets
                .is_some_and(|t| t.as_second() - now.as_second() > 5 * 3600 + 60)
            {
                observed.span = WEEK;
            }
            observed.pool = model.model.name.split(" (").next().unwrap_or(id).into();
            observed.attach(model);
            separate.push(observed);
        }
    }
    separate.extend(grouped.into_iter().flat_map(|(_, windows)| windows));
    Ok(separate)
}

fn same_reading(a: &Window, b: &Window) -> bool {
    (a.remaining - b.remaining).abs() <= 0.005
        && a.resets
            .zip(b.resets)
            .is_none_or(|(a, b)| a.as_millisecond().abs_diff(b.as_millisecond()) < 60_000)
}

pub fn allowance(windows: &[Window], aliases: &BTreeMap<String, String>) -> Allowance {
    let limits = windows
        .iter()
        .filter(|w| !w.models.is_empty())
        .map(|w| {
            let mut ids: BTreeSet<_> = w.models.iter().map(|id| id.to_lowercase()).collect();
            ids.extend(
                aliases
                    .iter()
                    .filter(|(_, original)| w.models.contains(*original))
                    .map(|(alias, _)| alias.to_lowercase()),
            );
            Limit {
                used: (1. - w.remaining) * 100.,
                resets: w.resets,
                span: w.span,
                name: w.name.clone(),
                matches: Some(Arc::new(move |model| ids.contains(model))),
                ..Limit::default()
            }
        })
        .collect();
    Allowance {
        limits,
        ..Allowance::default()
    }
}
