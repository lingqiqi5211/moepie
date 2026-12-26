//! Immutable per-query pricing and presentation inputs. The database stores
//! only the amounts supplied by callers. Never persist an estimated price.
use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{
    Connection,
    functions::{Aggregate, Context, FunctionFlags},
};

use super::{Error, Record, SqliteLedger};
use crate::pricing::{Charge, Price, PriceLookup, Tokens};

/// Catalog and settings projection. Results are for display only. PriceLookup
/// receives the original identities and call time even after a provider merge.
pub trait UsageNames: Send + Sync + std::panic::RefUnwindSafe {
    fn provider<'a>(&'a self, id: &'a str, _at: Timestamp) -> &'a str {
        id
    }
    fn alias<'a>(&'a self, model: &'a str) -> &'a str {
        model
    }
    fn agent<'a>(&'a self, product: &'a str) -> &'a str {
        product
    }
    fn sent<'a>(&'a self, _provider: &str, model: &'a str, _effort: &str) -> &'a str {
        model
    }
    fn wire_name<'a>(
        &'a self,
        provider: &str,
        model: &'a str,
        effort: &str,
    ) -> std::borrow::Cow<'a, str> {
        self.sent(provider, model, effort).into()
    }
    fn listed(&self, _provider: &str, _model: &str) -> Option<&str> {
        None
    }
}

#[derive(Clone)]
pub struct UsageView {
    pub prices: Arc<dyn PriceLookup>,
    pub names: Arc<dyn UsageNames>,
}

struct Empty;
impl UsageNames for Empty {}
impl PriceLookup for Empty {
    fn price(&self, _: &str, _: &str, _: Timestamp) -> Option<Price> {
        None
    }
}
impl Default for UsageView {
    fn default() -> Self {
        Self {
            prices: Arc::new(Empty),
            names: Arc::new(Empty),
        }
    }
}

impl SqliteLedger {
    /// Replace both snapshots together. An in-progress read keeps its view.
    pub fn set_view(&self, view: UsageView) -> Result<(), Error> {
        let mut current = self
            .view
            .write()
            .map_err(|_| Error::Invalid("usage view"))?;
        *current = view;
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> Result<UsageView, Error> {
        Ok(self
            .view
            .read()
            .map_err(|_| Error::Invalid("usage view"))?
            .clone())
    }
}

impl Record {
    pub fn price_id(&self) -> &str {
        self.priced_as.as_deref().unwrap_or(&self.provider)
    }

    pub fn charge(&self, prices: &dyn PriceLookup) -> Result<Charge, Error> {
        let at = self
            .time
            .parse()
            .map_err(|_| Error::Invalid("start time"))?;
        Ok(Tokens {
            input: self.input,
            output: self.output,
            read: self.cache_read,
            write: self.cache_write,
            hourly: self.cache_write_1h,
        }
        .quote(
            prices,
            crate::pricing::BillingModel {
                provider: self.price_id(),
                model: &self.model,
                served: &self.served,
            },
            at,
            self.cost,
        ))
    }
}

// Neumaier summation keeps small amounts beside large ones. Round only when
// formatting a presentation field such as the CSV amount.
#[derive(Default)]
struct Money {
    sum: f64,
    correction: f64,
}
impl Money {
    fn add(&mut self, value: f64) {
        let next = self.sum + value;
        self.correction += if self.sum.abs() >= value.abs() {
            (self.sum - next) + value
        } else {
            (value - next) + self.sum
        };
        self.sum = next;
    }
    fn total(self) -> f64 {
        self.sum + self.correction
    }
}

#[derive(Default)]
struct Invoice {
    cost: Option<Money>,
    unpriced: i64,
    saved: Money,
}

struct Billing(Arc<dyn PriceLookup>);

pub(super) fn instant(ctx: &Context<'_>, i: usize) -> rusqlite::Result<Timestamp> {
    Timestamp::new(ctx.get(i)?, ctx.get(i + 1)?)
        .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))
}
fn text<'a>(ctx: &'a Context<'_>, i: usize) -> rusqlite::Result<&'a str> {
    ctx.get_raw(i)
        .as_str()
        .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))
}

impl Aggregate<Invoice, String> for Billing {
    fn init(&self, _: &mut Context<'_>) -> rusqlite::Result<Invoice> {
        Ok(Invoice::default())
    }
    fn step(&self, ctx: &mut Context<'_>, bill: &mut Invoice) -> rusqlite::Result<()> {
        let tokens = Tokens {
            input: ctx.get(0)?,
            output: ctx.get(1)?,
            read: ctx.get(2)?,
            write: ctx.get(3)?,
            hourly: ctx.get(4)?,
        };
        if tokens.input.saturating_add(tokens.output) <= 0 {
            return Ok(());
        }
        let charge = tokens.quote(
            &*self.0,
            crate::pricing::BillingModel {
                provider: text(ctx, 5)?,
                model: text(ctx, 6)?,
                served: text(ctx, 7)?,
            },
            instant(ctx, 8)?,
            ctx.get(10)?,
        );
        if let Some(cost) = charge.cost_usd {
            bill.cost.get_or_insert_default().add(cost);
            bill.saved.add(charge.cache_saved_usd);
        } else {
            bill.unpriced += 1;
        }
        Ok(())
    }
    fn finalize(&self, _: &mut Context<'_>, bill: Option<Invoice>) -> rusqlite::Result<String> {
        let bill = bill.unwrap_or_default();
        let cost = bill.cost.map(Money::total);
        let saved = bill.saved.total();
        if cost.is_some_and(|v| !v.is_finite()) || !saved.is_finite() {
            return Err(rusqlite::Error::UserFunctionError(Box::new(
                Error::Invalid("non-finite charge"),
            )));
        }
        serde_json::to_string(&(cost, bill.unpriced, saved))
            .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))
    }
}

pub(super) const FLAGS: FunctionFlags = FunctionFlags::SQLITE_UTF8
    .union(FunctionFlags::SQLITE_DIRECTONLY)
    .union(FunctionFlags::SQLITE_DETERMINISTIC);

pub(super) fn register(db: &Connection, view: &UsageView) -> Result<(), Error> {
    db.create_aggregate_function("invoice", 11, FLAGS, Billing(view.prices.clone()))?;
    let names = view.names.clone();
    db.create_scalar_function("usage_model", 1, FLAGS, move |ctx| {
        Ok(names.alias(text(ctx, 0)?).to_owned())
    })?;
    let names = view.names.clone();
    db.create_scalar_function("usage_provider", 3, FLAGS, move |ctx| {
        Ok(names.provider(text(ctx, 0)?, instant(ctx, 1)?).to_owned())
    })?;
    Ok(())
}
