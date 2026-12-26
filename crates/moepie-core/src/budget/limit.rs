use jiff::{Timestamp, ToSpan, tz::TimeZone};
use serde::{Deserialize, Serialize};

use crate::usage::Error;

pub const MAX_LIMITS: usize = 5;
pub const MAX_DAYS: u16 = 3650;
pub const MAX_HOURS: u16 = 8760;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Period {
    #[default]
    #[serde(alias = "")]
    Day,
    Week,
    Month,
    Days,
    Hours,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Limit {
    pub period: Period,
    pub days: u16,
    pub hours: u16,
    pub tokens: i64,
    pub cost: f64,
    pub cache_reads: bool,
    #[serde(with = "since", skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
}

mod since {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        at: &Option<Timestamp>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        at.map(|t| t.to_string()).serialize(s)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        d: D,
    ) -> Result<Option<Timestamp>, D::Error> {
        Option::<String>::deserialize(d)?
            .map(|s| s.parse().map_err(serde::de::Error::custom))
            .transpose()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub start: Timestamp,
    pub reset: Timestamp,
}

impl Limit {
    /// The issued-key response omits empty fields. Stored limits retain the
    /// full schema so this projection does not change revision checks.
    pub fn issued_json(&self) -> serde_json::Value {
        let mut cap = serde_json::json!(self);
        if let Some(obj) = cap.as_object_mut() {
            obj.retain(|_, v| v.as_f64() != Some(0.) && v != false);
        }
        cap
    }

    /// Validate a new provider cap before persistence, with the same precision
    /// the limiter uses. An explicit removal is handled separately by callers.
    pub fn provider_amount(cost: f64) -> Result<f64, Error> {
        if cost > 1_000_000. {
            return Err(Error::Invalid("provider budget exceeds USD 1000000"));
        }
        Self {
            cost,
            ..Self::default()
        }
        .normalized()?
        .map(|limit| limit.cost)
        .ok_or(Error::Invalid("amount below limit precision"))
    }
    fn rounded_cost(self) -> f64 {
        (self.cost * 1e4).round() / 1e4
    }
    fn normalized(mut self) -> Result<Option<Self>, Error> {
        if self.tokens < 0 || self.cost < 0. || !self.rounded_cost().is_finite() {
            return Err(Error::Invalid("negative or invalid limit"));
        }
        self.cost = self.rounded_cost();
        if self.tokens == 0 && self.cost == 0. {
            return Ok(None);
        }
        if self.period != Period::Days {
            self.days = 0;
        }
        if self.period != Period::Hours {
            self.hours = 0;
        }
        self.cycle()?;
        Ok(Some(self))
    }
    fn cycle(self) -> Result<Option<i128>, Error> {
        let hours = match self.period {
            Period::Days if (1..=MAX_DAYS).contains(&self.days) => i128::from(self.days) * 24,
            Period::Hours if (1..=MAX_HOURS).contains(&self.hours) => i128::from(self.hours),
            Period::Days | Period::Hours => return Err(Error::Invalid("limit cycle")),
            _ => return Ok(None),
        };
        Ok(Some(hours * 3_600_000_000_000))
    }
    fn same(self, other: Self) -> bool {
        (self.period, self.days, self.hours) == (other.period, other.days, other.hours)
    }

    /// Calendar windows use local dates. Cycles use elapsed time, even over DST.
    pub fn window(self, now: Timestamp, zone: &TimeZone) -> Result<Window, Error> {
        let invalid = |_: jiff::Error| Error::Invalid("limit window");
        if let Some(cycle) = self.cycle()? {
            let anchor = self.since.map_or(0, |s| s.as_nanosecond().max(0));
            let start = anchor + (now.as_nanosecond() - anchor).max(0) / cycle * cycle;
            return Ok(Window {
                start: Timestamp::from_nanosecond(start).map_err(invalid)?,
                reset: Timestamp::from_nanosecond(start + cycle).map_err(invalid)?,
            });
        }
        let today = zone.to_datetime(now).date();
        let start = match self.period {
            Period::Week => today
                .checked_sub((today.weekday().to_monday_one_offset() - 1).days())
                .map_err(invalid)?,
            Period::Month => today.first_of_month(),
            _ => today,
        };
        let reset = start
            .checked_add(match self.period {
                Period::Week => 7.days(),
                Period::Month => 1.month(),
                _ => 1.day(),
            })
            .map_err(invalid)?;
        let reset = zone.to_timestamp(reset.at(0, 0, 0, 0)).map_err(invalid)?;
        let start = zone.to_timestamp(start.at(0, 0, 0, 0)).map_err(invalid)?;
        Ok(Window {
            start: self
                .since
                .filter(|t| *t > start && *t < reset)
                .unwrap_or(start),
            reset,
        })
    }
}

/// An ordered set of validated limits. Persist each change in the caller's
/// access policy. Reading a saved cycle never silently moves its anchor.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Limits(Vec<Limit>);
impl Limits {
    pub fn new(limits: impl IntoIterator<Item = Limit>) -> Result<Self, Error> {
        let mut items = Vec::new();
        for limit in limits {
            if let Some(l) = limit.normalized()? {
                if items.len() >= MAX_LIMITS || items.iter().any(|old| l.same(*old)) {
                    return Err(Error::Invalid("duplicate or excessive limits"));
                }
                items.push(l);
            }
        }
        Ok(Self(items))
    }
    /// A missing, malformed or unreadable configuration is not an empty array.
    pub fn read(input: std::io::Result<&[u8]>) -> Result<Self, Error> {
        Self::new(
            serde_json::from_slice::<Vec<Limit>>(input?)
                .map_err(|_| Error::Invalid("limit configuration"))?,
        )
    }
    pub fn as_slice(&self) -> &[Limit] {
        &self.0
    }
    /// Change a key's cap, append at len, or remove with an empty cap. Ignore
    /// caller-supplied anchors. A cap edit preserves the previous cycle.
    pub fn set(&mut self, index: usize, value: Limit, now: Timestamp) -> Result<(), Error> {
        let mut next = self.0.clone();
        if index > next.len() {
            return Err(Error::Invalid("limit index"));
        }
        if value.cost > 0. && value.rounded_cost() == 0. {
            return Err(Error::Invalid("amount below limit precision"));
        }
        if let Some(mut limit) = value.normalized()? {
            let cyclic = limit.cycle()?.is_some();
            limit.since = next
                .get(index)
                .filter(|old| limit.same(**old))
                .and_then(|v| v.since)
                .or(cyclic.then_some(now));
            if let Some(slot) = next.get_mut(index) {
                *slot = limit;
            } else {
                next.push(limit);
            }
        } else if index < next.len() {
            next.remove(index);
        } else {
            return Err(Error::Invalid("limit index"));
        }
        *self = Self::new(next)?;
        Ok(())
    }
    pub fn reset(&mut self, index: Option<usize>, now: Timestamp) -> Result<(), Error> {
        if self.0.is_empty() || index.is_some_and(|i| i >= self.0.len()) {
            return Err(Error::Invalid("limit index"));
        }
        for (i, l) in self.0.iter_mut().enumerate() {
            if index.is_none_or(|n| n == i) {
                l.since = Some(now);
            }
        }
        Ok(())
    }
}
