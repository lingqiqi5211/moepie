//! Shared tariff contract for catalog snapshots, usage queries and budgets.

use jiff::{Timestamp, civil::Weekday, tz::TimeZone};

/// One immutable snapshot. Lookups must be local and must not perform IO.
/// Replace the snapshot when prices, aliases or other billing inputs change.
pub trait PriceLookup: Send + Sync {
    /// USD per million tokens for this exact billing identity. Resolve overrides,
    /// provider renames, listed names, equivalent models, free models and list
    /// prices (including subscriptions). Apply the provider's rate and local
    /// rate window at `at`. Leave the UTC peak flag and context tiers intact.
    /// `None` is unknown. A free call has `Some(Price::default())`.
    fn price(&self, provider: &str, model: &str, at: Timestamp) -> Option<Price>;

    /// Public API equivalent for a quota estimate. A billing lookup alone
    /// cannot distinguish a negotiated price from a public list price.
    fn api_price(&self, _provider: &str, _model: &str, _at: Timestamp) -> Option<Price> {
        None
    }

    /// Last resort after both the recorded and served names miss.
    fn effort_family(&self, model: &str) -> Option<String> {
        effort_family(model).map(str::to_owned)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Price {
    pub base: Rates,
    pub tiers: Vec<Tier>,
    pub peak: Peak,
}

/// All fields are USD per million tokens. A missing hourly rate is zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rates {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub cache_write_1h: f64,
}

/// Full rates for the entire call when the prompt strictly exceeds `above`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tier {
    pub above: i64,
    pub rates: Rates,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Peak {
    #[default]
    None,
    DeepSeek,
    Weekdays,
}

pub(crate) fn effort_family(id: &str) -> Option<&str> {
    [
        "-extra-high",
        "-extra-low",
        "-xhigh",
        "-minimal",
        "-low",
        "-medium",
        "-high",
    ]
    .iter()
    .find_map(|s| id.strip_suffix(s).filter(|f| !f.is_empty()))
}

impl Peak {
    pub fn active(self, at: Timestamp) -> bool {
        if self == Self::None {
            return false;
        }
        let utc = TimeZone::UTC.to_datetime(at);
        if matches!(utc.weekday(), Weekday::Saturday | Weekday::Sunday)
            || !matches!(utc.hour(), 1..=3 | 6..=9)
        {
            return false;
        }
        // During these hours the China and UTC calendar dates coincide.
        self != Self::DeepSeek
            || !china_holidays(utc.year())
                .iter()
                .any(|&(month, first, last)| {
                    utc.month() == month && (first..=last).contains(&utc.day())
                })
    }
}

// (month, first day, last day), inclusive. Add the next State Council notice
// each year. In an unknown year the weekday schedule still applies.
fn china_holidays(year: i16) -> &'static [(i8, i8, i8)] {
    match year {
        // https://www.news.cn/politics/20251104/88bcffd88ae249e58c699b8772548e3d/c.html
        2026 => &[
            (1, 1, 3),
            (2, 15, 23),
            (4, 4, 6),
            (5, 1, 5),
            (6, 19, 21),
            (9, 25, 27),
            (10, 1, 7),
        ],
        // https://www.gov.cn/zhengce/zhengceku/202611/content_7085102.htm
        2027 => &[
            (1, 1, 3),
            (2, 5, 13),
            (4, 3, 5),
            (5, 1, 5),
            (6, 9, 9),
            (9, 15, 15),
            (10, 1, 7),
        ],
        _ => &[],
    }
}

#[cfg(test)]
#[path = "../../../tests/unit-rust/src/private/pricing.rs"]
mod tests;

impl Price {
    /// Apply a provider multiplier to every component before selecting a tier.
    pub fn scaled(mut self, factor: f64) -> Self {
        self.base = self.base.scaled(factor);
        for tier in &mut self.tiers {
            tier.rates = tier.rates.scaled(factor);
        }
        self
    }

    /// Fill missing hourly writes when constructing a Claude tariff. Catalogs
    /// can do this before mapping a canonical name to a provider-specific ID.
    pub fn one_hour_for(&mut self, id: &str) {
        if self.base.cache_write > 0.0
            && self.base.cache_write_1h <= 0.0
            && id.to_ascii_lowercase().contains("claude")
        {
            self.base.cache_write_1h = 2.0 * self.base.input;
            for tier in &mut self.tiers {
                if tier.rates.cache_write_1h <= 0.0 {
                    tier.rates.cache_write_1h = 2.0 * tier.rates.input;
                }
            }
        }
    }

    pub fn at(&self, prompt: i64, at: Timestamp) -> Rates {
        let rates = self
            .tiers
            .iter()
            .filter(|t| prompt > t.above)
            .max_by_key(|t| t.above)
            .map_or(self.base, |t| t.rates);
        if self.peak.active(at) {
            rates.scaled(2.0)
        } else {
            rates
        }
    }
}

impl Rates {
    pub(crate) fn is_finite(self) -> bool {
        [
            self.input,
            self.output,
            self.cache_read,
            self.cache_write,
            self.cache_write_1h,
        ]
        .into_iter()
        .all(f64::is_finite)
    }

    fn scaled(self, factor: f64) -> Self {
        Self {
            input: self.input * factor,
            output: self.output * factor,
            cache_read: self.cache_read * factor,
            cache_write: self.cache_write * factor,
            cache_write_1h: self.cache_write_1h * factor,
        }
    }
}

/// Output already includes reasoning. Cache writes include hourly writes.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tokens {
    pub input: i64,
    pub output: i64,
    pub read: i64,
    pub write: i64,
    pub hourly: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Charge {
    pub cost_usd: Option<f64>,
    pub cache_saved_usd: f64,
}

pub struct BillingModel<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub served: &'a str,
}

impl Tokens {
    pub fn cost(self, price: &Price, at: Timestamp) -> Charge {
        let hourly = self.hourly.clamp(0, self.write.max(0));
        let prompt = self
            .input
            .saturating_add(self.read)
            .saturating_add(self.write);
        let r = price.at(prompt, at);
        if !r.is_finite() {
            return Charge::default();
        }
        let hour = if r.cache_write_1h > 0.0 {
            r.cache_write_1h
        } else {
            r.cache_write
        };
        let cost = (self.input as f64 * r.input
            + self.output as f64 * r.output
            + self.read as f64 * r.cache_read
            + (self.write - hourly) as f64 * r.cache_write
            + hourly as f64 * hour)
            / 1e6;
        let saved = self.read.max(0) as f64 * (r.input - r.cache_read).max(0.0) / 1e6;
        if !cost.is_finite() || !saved.is_finite() {
            return Charge::default();
        }
        Charge {
            cost_usd: Some(cost),
            cache_saved_usd: saved,
        }
    }

    /// Usage rows with no input or output show a blank amount and do not
    /// increment the missing-price counter. A supplied amount has no inferred savings.
    pub fn quote(
        self,
        prices: &dyn PriceLookup,
        billed: BillingModel<'_>,
        at: Timestamp,
        own: Option<f64>,
    ) -> Charge {
        let BillingModel {
            provider,
            model,
            served,
        } = billed;
        if self.input.saturating_add(self.output) <= 0 {
            return Charge::default();
        }
        if own.is_some() {
            return Charge {
                cost_usd: own.filter(|v| v.is_finite()),
                ..Charge::default()
            };
        }
        let lookup = |id: &str| {
            prices.price(provider, id, at).map(|mut p| {
                p.one_hour_for(id);
                self.cost(&p, at)
            })
        };
        let served = served.trim();
        lookup(model)
            .or_else(|| {
                if !served.is_empty() && served != model {
                    lookup(served)
                } else {
                    None
                }
            })
            .or_else(|| {
                prices
                    .effort_family(model)
                    .filter(|s| !s.is_empty() && s != model)
                    .and_then(|f| lookup(&f))
            })
            .unwrap_or_default()
    }
}
