use crate::{
    pricing::{Price, PriceLookup},
    usage::Error,
};
use jiff::Timestamp;

/// Every member is a possible destination. Each ID within a member is a
/// spelling of the same model (resolved, owned, listed). Use a single
/// immutable routing snapshot, including stand-ins and bare group names.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a> {
    pub provider: &'a str,
    pub models: &'a [&'a str],
}

/// Supplied by routing. Empty `targets` falls back to a qualified name.
/// `served` is the set of all priced models for the unknown-model fallback.
/// Resolve literal effort suffixes that are part of an ID before passing
/// targets. No network or provider discovery runs during admission.
#[derive(Default, Clone, Copy)]
pub struct Estimate<'a> {
    pub body_bytes: i64,
    pub model: &'a str,
    pub targets: &'a [Target<'a>],
    pub served: &'a [Price],
}

impl Estimate<'_> {
    pub fn input(self) -> i64 {
        self.body_bytes.max(0) / 4
    }
    pub fn per_token(self, prices: &dyn PriceLookup, at: Timestamp) -> Result<f64, Error> {
        let prompt = self.input().min(i64::from(i32::MAX));
        let input = |price: &Price| {
            let rates = price.at(prompt, at);
            rates.is_finite().then_some(rates.input / 1e6)
        };
        let lookup = |provider: &str, model: &str| {
            prices.price(provider, model, at).as_ref().and_then(input)
        };
        let mut reached = None;
        if self.targets.is_empty() {
            let name = self.model.trim().trim_end_matches("[1m]");
            if let Some((provider, model)) = name.split_once('/')
                && !provider.is_empty()
                && !model.is_empty()
                && !matches!(provider, "group" | "auto")
            {
                reached = lookup(provider, model).or_else(|| {
                    let (id, suffix) = model.rsplit_once(':')?;
                    matches!(
                        suffix.to_ascii_lowercase().as_str(),
                        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                    )
                    .then(|| lookup(provider, id))
                    .flatten()
                });
            }
        } else {
            for target in self.targets {
                let Some(rate) = target
                    .models
                    .iter()
                    .filter_map(|m| lookup(target.provider, m))
                    .reduce(f64::max)
                else {
                    reached = None;
                    break;
                };
                reached = Some(reached.map_or(rate, |r| r.max(rate)));
            }
        }
        let rate = reached
            .or_else(|| self.served.iter().filter_map(input).reduce(f64::max))
            .unwrap_or(30.0 / 1e6);
        if !rate.is_finite() || rate < 0. {
            return Err(Error::Invalid("reservation price"));
        }
        Ok(rate)
    }
}
