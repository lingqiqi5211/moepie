//! Scheduling decisions consume timestamps only. The host owns cancellation
//! and invokes refreshes on its background beat.
use super::{
    Discovery, FetchError, Listing, ListingSource, Live, Metadata, Preferences, Refresh, merge,
};
use crate::providers::{ProviderError, ProviderSettings, ProviderStore};
use jiff::Timestamp;
use regex_lite::Regex;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

pub const FIRST_LIST_CHECK: Duration = Duration::from_secs(30);
pub const LIST_CHECK: Duration = Duration::from_secs(60);
pub const METADATA_CHECK: Duration = Duration::from_secs(3600);

pub fn refresh_interval(raw: &str) -> Result<Option<Duration>, FetchError> {
    let text = raw.trim().to_lowercase();
    let mut left = text.as_str();
    if matches!(left, "" | "off" | "never" | "no" | "none" | "0" | "-") {
        return Ok(None);
    }
    let mut secs = 0.;
    while !left.is_empty() {
        let i = left
            .find(|c: char| c != '.' && !c.is_ascii_digit())
            .ok_or(FetchError::Invalid)?;
        let n = left[..i].parse::<f64>().map_err(|_| FetchError::Invalid)?;
        left = &left[i..];
        let (unit, scale) = [
            ("d", 86400.),
            ("h", 3600.),
            ("ms", 0.001),
            ("m", 60.),
            ("s", 1.),
            ("us", 0.000001),
            ("µs", 0.000001),
            ("ns", 0.000000001),
        ]
        .into_iter()
        .find(|(u, _)| left.starts_with(u))
        .ok_or(FetchError::Invalid)?;
        left = &left[unit.len()..];
        if unit == "d" && (!left.is_empty() || secs != 0.) {
            return Err(FetchError::Invalid);
        }
        secs += n * scale;
    }
    if !(600.0..=9223372036.0).contains(&secs) {
        return Err(FetchError::Invalid);
    }
    Ok(Some(Duration::from_secs_f64(secs)))
}
fn elapsed(now: Timestamp, then: Option<Timestamp>, interval: Duration) -> bool {
    then.is_none_or(|at| {
        at > now || now.as_nanosecond() - at.as_nanosecond() >= interval.as_nanos() as i128
    })
}
#[derive(Default)]
pub struct Schedule {
    attempts: HashMap<String, Timestamp>,
    initial: HashMap<String, Timestamp>,
    last_metadata: Option<Timestamp>,
    retry: Duration,
}
impl Schedule {
    /// Check newly discovered accounts and incomplete decision lists on the
    /// host's 15 second beat. Retry failures independently of scheduled lists.
    /// `ready` comes from the host for account-only entries whose login
    /// state is deliberately absent from ProviderSettings.
    pub fn initial_due(
        &mut self,
        p: &ProviderSettings,
        live: Option<&Live>,
        ready: bool,
        now: Timestamp,
    ) -> bool {
        let missing = live.is_none_or(|v| v.models.is_empty());
        if !p.enabled
            || !ready
            || !(p.account_only && missing
                || live.unwrap_or(&Live::default()).needs_decision_facts(p))
        {
            return false;
        }
        if !elapsed(
            now,
            self.initial.get(&p.id).copied(),
            Duration::from_secs(60),
        ) {
            return false;
        }
        self.initial.insert(p.id.clone(), now);
        true
    }
    /// These directories have no recurring fetch to repair a damaged file.
    pub fn initial_only(p: &ProviderSettings) -> bool {
        p.account_only || merge::decisions_only(p)
    }
    /// Recurring schedule independent of the last attempt and its backoff.
    pub fn interval(p: &ProviderSettings, now: Timestamp) -> Option<Duration> {
        if !p.enabled {
            return None;
        }
        Self::configured_interval(p, now)
    }
    /// The saved interval remains visible while the provider is paused.
    pub fn configured_interval(p: &ProviderSettings, now: Timestamp) -> Option<Duration> {
        if Self::initial_only(p) {
            return None;
        }
        let d = Discovery::read(p).ok()?;
        if merge::static_plan(p, &d) && !p.plans_mixed(now) {
            return None;
        }
        if d.refresh_every.trim().is_empty() && p.is_remote() {
            Some(Duration::from_secs(600))
        } else if d.refresh_every.trim().is_empty() && super::vendor::opencode(p).is_some() {
            Some(Duration::from_secs(21600))
        } else {
            refresh_interval(&d.refresh_every).ok().flatten()
        }
    }
    pub fn list_due(
        &mut self,
        p: &ProviderSettings,
        last: Option<Timestamp>,
        now: Timestamp,
    ) -> bool {
        let Some(every) = Self::interval(p, now) else {
            return false;
        };
        if !elapsed(now, last, every)
            || !elapsed(
                now,
                self.attempts.get(&p.id).copied(),
                every.min(Duration::from_secs(900)),
            )
        {
            return false;
        }
        self.attempts.insert(p.id.clone(), now);
        true
    }
    pub fn metadata_due(&mut self, last: Option<Timestamp>, missing: bool, now: Timestamp) -> bool {
        let age = Duration::from_secs(if missing { 21600 } else { 86400 });
        let threshold = if missing && self.retry.is_zero() {
            age
        } else {
            self.retry
        };
        if !elapsed(now, last, age) || !elapsed(now, self.last_metadata, threshold) {
            return false;
        }
        self.last_metadata = Some(now);
        true
    }
    pub fn metadata_finished(&mut self, success: bool) -> Duration {
        if success {
            self.retry = Duration::ZERO;
            return METADATA_CHECK;
        }
        self.retry = (self.retry * 2).clamp(Duration::from_secs(120), METADATA_CHECK);
        self.retry
    }
}
fn write<T: serde::Serialize>(
    p: &mut ProviderSettings,
    key: &str,
    value: T,
) -> Result<(), ProviderError> {
    p.discovery.insert(
        key.into(),
        serde_json::value::to_raw_value(&value).map_err(|_| ProviderError::Invalid)?,
    );
    Ok(())
}
fn compile(rule: &str) -> Result<Regex, ProviderError> {
    let pattern = if let Some(re) = rule.strip_prefix("re:") {
        if re.trim().is_empty() {
            return Err(ProviderError::Invalid);
        }
        re.to_owned()
    } else if rule.contains('*') {
        rule.split('*')
            .map(regex_lite::escape)
            .collect::<Vec<_>>()
            .join(".*")
    } else {
        return Err(ProviderError::Invalid);
    };
    Regex::new(&format!("(?i)^(?:{pattern})$")).map_err(|_| ProviderError::Invalid)
}
impl Discovery {
    /// Normalize a new rule set before changing a provider. With no previous
    /// list, Refresh::apply also matches rows already in the current list.
    pub fn clean_rules(rules: &[String]) -> Result<Vec<String>, ProviderError> {
        let mut out = Vec::new();
        for rule in rules.iter().map(|s| s.trim()).filter(|r| !r.is_empty()) {
            if !out.iter().any(|s| s == rule) {
                compile(rule)?;
                out.push(rule.to_owned());
            }
        }
        Ok(out)
    }
}
impl super::Snapshot {
    /// Reconcile an explicit user selection before saving it with the old
    /// revision. A refresh suspends missing picks and must not use this path.
    pub fn save_picks(
        &self,
        old: &ProviderSettings,
        next: &mut ProviderSettings,
    ) -> Result<(), ProviderError> {
        if next.models.is_empty() {
            // Even if the last pick had already disappeared, an explicit
            // none/all/best replaces it and cancels automatic restoration.
            next.discovery.remove("delisted");
            next.discovery.remove("pickedFrom");
            return Ok(());
        }
        let listing = self.listing(&old.id);
        let unchanged = old.models == next.models
            && listing.is_none_or(|list| {
                list.exposed
                    .iter()
                    .all(|e| next.models.contains(&e.model.id))
            });
        if unchanged {
            return Ok(());
        }
        let previous = Discovery::read(old).map_err(|_| ProviderError::Invalid)?;
        let mut gone = previous.delisted;
        gone.retain(|id| !next.models.contains(id));
        let mut from: Vec<_> = listing
            .into_iter()
            .flat_map(|list| &list.available)
            .map(|e| e.model.id.clone())
            .collect();
        if gone.is_empty() {
            next.discovery.remove("delisted");
        } else {
            write(next, "delisted", gone)?;
            // A shortened list cannot tell us which absent models the user
            // had explicitly left out when they last made a selection.
            if !from.is_empty() {
                for id in previous.picked_from.unwrap_or_default() {
                    if !from.contains(&id) {
                        from.push(id);
                    }
                }
            }
        }
        if from.is_empty() {
            next.discovery.remove("pickedFrom");
        } else {
            write(next, "pickedFrom", from)?;
        }
        Ok(())
    }
}

/// Provider revision and catalog inputs shared by preview and commit.
pub struct RefreshInput<'a> {
    pub source: &'a ProviderSettings,
    pub old: Option<&'a Live>,
    pub prefs: &'a Preferences,
    pub db: &'a Metadata,
}

impl RefreshInput<'_> {
    fn listing(&self, p: &ProviderSettings, live: &Live) -> Result<Listing, ProviderError> {
        let updated = Discovery::read(p).map_err(|_| ProviderError::Invalid)?;
        let at = live.timestamp().unwrap_or(Timestamp::UNIX_EPOCH);
        let source = ListingSource {
            p,
            d: &updated,
            prefs: self.prefs,
            db: self.db,
        };
        Ok(Listing::build(source, Some(live), at))
    }
}

impl Refresh {
    /// Apply changes to the exact record used for this request. Never overwrite
    /// a manual edit, a broken configuration or an explicit header choice.
    pub fn apply(
        &self,
        store: &impl ProviderStore,
        input: RefreshInput<'_>,
    ) -> Result<(), ProviderError> {
        let source = input.source;
        let p = self.preview(input)?;
        if p.revision() != source.revision() {
            store.update(&source.id, &source.revision(), |current| {
                *current = p;
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Combine a refresh with unsaved discovery rules in a single revision.
    /// Passing no previous list evaluates the rules on all current models.
    pub fn preview(&self, input: RefreshInput<'_>) -> Result<ProviderSettings, ProviderError> {
        self.preview_with_additions(input).map(|(p, _)| p)
    }

    /// Report only matches added by rules, excluding inherited picks and
    /// models restored after a temporary disappearance.
    pub fn preview_with_additions(
        &self,
        input: RefreshInput<'_>,
    ) -> Result<(ProviderSettings, Vec<String>), ProviderError> {
        let mut added = Vec::new();
        let mut p = input.source.clone();
        if let Some(v) = &self.learned_auth
            && p.auth_header.as_deref().is_none_or(str::is_empty)
        {
            p.auth_header = Some(v.clone());
        }
        if let Some(base) = &self.added_version {
            for ep in [&mut p.endpoints.chat, &mut p.endpoints.responses]
                .into_iter()
                .flatten()
            {
                if ep.trim_end_matches('/') == base {
                    *ep = format!("{base}/v1");
                }
            }
        }
        if !merge::decisions_only(&p) && !p.account_only && !self.live.models.is_empty() {
            let d = Discovery::read(&p).map_err(|_| ProviderError::Invalid)?;
            let ids = |live: &Live| {
                let mut ms = live.models.clone();
                merge::local_ids(&p, input.prefs, &mut ms);
                ms.into_iter().map(|m| m.id).collect::<HashSet<_>>()
            };
            let before = input.old.map(ids).unwrap_or_default();
            let now = ids(&self.live);
            let mut gone = d.delisted.clone();
            p.models.retain(|m| {
                if before.contains(m) && !now.contains(m) {
                    if !gone.contains(m) {
                        gone.push(m.clone());
                    }
                    false
                } else {
                    true
                }
            });
            gone.retain(|m| {
                if now.contains(m) {
                    if !p.models.contains(m) {
                        p.models.push(m.clone());
                    }
                    false
                } else {
                    true
                }
            });
            if gone != d.delisted {
                write(&mut p, "delisted", gone)?;
            }
            let rules: Vec<_> = d
                .auto_include
                .iter()
                .filter_map(|r| compile(r.trim()).ok())
                .collect();
            if !rules.is_empty() {
                let listing = input.listing(&p, &self.live)?;
                let mut served: Vec<_> =
                    listing.exposed.iter().map(|e| e.model.id.clone()).collect();
                added = listing
                    .available
                    .iter()
                    .map(|e| &e.model.id)
                    .filter(|id| {
                        !before.contains(*id)
                            && !served.contains(id)
                            && rules.iter().any(|re| re.is_match(id))
                    })
                    .cloned()
                    .collect();
                if !added.is_empty() {
                    p.models = added.clone();
                    p.models.append(&mut served);
                    write(&mut p, "noModels", false)?;
                    write(&mut p, "bestInFamily", false)?;
                    write(
                        &mut p,
                        "pickedFrom",
                        listing
                            .available
                            .iter()
                            .map(|e| &e.model.id)
                            .collect::<Vec<_>>(),
                    )?;
                }
            }
        }
        Ok((p, added))
    }
}
