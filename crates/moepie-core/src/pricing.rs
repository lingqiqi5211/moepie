//! Shared tariff contract for catalog snapshots, usage queries and budgets.

use jiff::Timestamp;

/// One immutable snapshot. Lookups must be local and must not perform IO.
/// Replace the snapshot when prices, aliases or other billing inputs change.
pub trait PriceLookup: Send + Sync {
    /// USD per million tokens for this exact billing identity. Resolve overrides,
    /// provider renames, listed names, equivalent models, free models and list
    /// prices (including subscriptions). Apply the provider's rate and local
    /// rate window at `at`. Leave the UTC peak flag and context tiers intact.
    /// `None` is unknown. A free call has `Some(Price::default())`.
    fn price(&self, provider: &str, model: &str, at: Timestamp) -> Option<Price>;

    /// Last resort after both the recorded and served names miss.
    fn effort_family(&self, _model: &str) -> Option<String> {
        None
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
