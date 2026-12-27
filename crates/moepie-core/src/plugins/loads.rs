//! Load reports are scoped to one host generation. No disk or process access.
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::time::Instant;

pub const FRESH: Duration = Duration::from_secs(300);
type Readings = BTreeMap<String, (f64, Instant)>;
#[derive(Default)]
pub struct Loads(BTreeMap<(String, String), Readings>);

impl Loads {
    pub fn note(
        &mut self,
        provider: String,
        account: String,
        values: BTreeMap<String, f64>,
        now: Instant,
    ) {
        if provider.is_empty()
            || provider.len() > 800
            || account.len() > 1040
            || values.is_empty()
            || !account.is_empty() && account.split('#').next() != Some(&provider)
        {
            return;
        }
        self.0.retain(|_, models| {
            models.retain(|_, (_, at)| now.duration_since(*at) <= FRESH);
            !models.is_empty()
        });
        let key = (provider, account);
        if !self.0.contains_key(&key)
            && (self.0.len() >= 4096
                || !key.1.is_empty()
                    && self
                        .0
                        .keys()
                        .filter(|(p, a)| *p == key.0 && !a.is_empty())
                        .count()
                        >= 200)
        {
            return;
        }
        let models = self.0.entry(key).or_default();
        for (model, value) in values {
            if model.is_empty() || model.len() > 800 {
                continue;
            }
            let name = model.to_lowercase();
            if value < 0.0 || !value.is_finite() {
                models.remove(&name);
            } else if models.len() < 1000 || models.contains_key(&name) {
                models.insert(name, (value.min(10000.), now));
            }
        }
    }

    pub fn get(
        &self,
        provider: &str,
        account: &str,
        model: &str,
        now: Instant,
    ) -> Option<(f64, Instant)> {
        let model = model.to_lowercase();
        [account, ""].into_iter().find_map(|who| {
            let readings = self.0.get(&(provider.into(), who.into()))?;
            readings
                .get(&model)
                .or_else(|| readings.get(model.rsplit_once('@')?.0))
                .filter(|(_, at)| now.duration_since(*at) <= FRESH)
                .copied()
        })
    }

    pub fn fresh(&self, now: Instant) -> impl Iterator<Item = (&str, &str, &str, f64)> {
        self.0
            .iter()
            .flat_map(move |((provider, account), models)| {
                models
                    .iter()
                    .filter(move |(_, (_, at))| now.duration_since(*at) <= FRESH)
                    .map(move |(model, (value, _))| {
                        (provider.as_str(), account.as_str(), model.as_str(), *value)
                    })
            })
    }
}
