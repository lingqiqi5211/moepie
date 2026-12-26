//! Spend ignores presentation cutoffs. An immutable prices snapshot and
//! append-only IDs allow one indexed read followed by small tail reads.
use super::{Account, Scope};
use crate::{
    pricing::{PriceLookup, Tokens},
    usage::{Error, database::flags},
};
use jiff::Timestamp;
use rusqlite::{Connection, params};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

#[derive(Default, Clone, Copy)]
pub(super) struct Spend {
    pub calls: i64,
    pub tokens: i64,
    pub reads: i64,
    pub output: i64,
    pub cost: f64,
    pub unpriced: i64,
}

#[derive(Default)]
pub(super) struct Cache(Mutex<VecDeque<Entry>>);
struct Entry {
    scope: Scope,
    id: String,
    start: Timestamp,
    prices: Arc<dyn PriceLookup>,
    high: i64,
    spend: Spend,
}

const COLUMNS: &str =
    "id,flags,sec,nano,provider,model,served,input,output,cache_read,cache_write,cache_1h,cost";
const EXCLUDED: i64 = flags::UNCOUNTED | flags::REMOTE;

pub(super) fn add(a: i64, b: i64) -> Result<i64, Error> {
    a.checked_add(b)
        .filter(|_| b >= 0)
        .ok_or(Error::Invalid("budget count"))
}

impl Spend {
    fn record(
        &mut self,
        r: &rusqlite::Row<'_>,
        prices: &dyn PriceLookup,
        scope: Scope,
    ) -> Result<(), Error> {
        let flags: i64 = r.get(1)?;
        if scope == Scope::Key || flags & flags::HANDED_ON == 0 {
            self.calls = add(self.calls, 1)?;
        }
        let t = Tokens {
            input: r.get(7)?,
            output: r.get(8)?,
            read: r.get(9)?,
            write: r.get(10)?,
            hourly: r.get(11)?,
        };
        self.tokens = add(add(add(self.tokens, t.input)?, t.output)?, t.write)?;
        self.output = add(self.output, t.output)?;
        self.reads = add(self.reads, t.read)?;
        if t.input == 0 && t.output == 0 {
            return Ok(());
        }
        let at = Timestamp::new(r.get(2)?, r.get(3)?).map_err(|_| Error::Invalid("call time"))?;
        let text = |i: usize| {
            r.get_ref(i)?
                .as_str()
                .map_err(|_| Error::Invalid("billing identity"))
        };
        let quote = t.quote(
            prices,
            crate::pricing::BillingModel {
                provider: text(4)?,
                model: text(5)?,
                served: text(6)?,
            },
            at,
            r.get(12)?,
        );
        // Use the original sequential addition for strict >= comparisons at
        // the cap. Rounding each call or changing the order can change admission.
        if let Some(cost) = quote.cost_usd {
            // A credit belongs in the ledger, but must never buy more quota.
            self.cost += cost.max(0.);
            if !self.cost.is_finite() {
                return Err(Error::Invalid("invalid spend"));
            }
        } else {
            self.unpriced = add(self.unpriced, 1)?;
        }
        Ok(())
    }
}

impl Cache {
    pub fn read(
        &self,
        db: &Connection,
        prices: &Arc<dyn PriceLookup>,
        account: Account<'_>,
        start: Timestamp,
    ) -> Result<Spend, Error> {
        let high: i64 = db.query_row("SELECT coalesce(max(id),0) FROM calls", [], |r| r.get(0))?;
        let entries = || self.0.lock().map_err(|_| Error::Invalid("budget cache"));
        let same = |e: &Entry| e.scope == account.scope && e.id == account.id && e.start == start;
        let cached = entries()?
            .iter()
            .find(|e| same(e) && e.high <= high && Arc::ptr_eq(prices, &e.prices))
            .map(|e| (e.high, e.spend));
        let (after, mut spend) = cached.unwrap_or_default();
        if cached.is_some() && after == high {
            return Ok(spend);
        }
        let clause =
            format!("id>?4 AND (sec,nano)>=(?2,?3) AND flags&{EXCLUDED}=0 AND source<>'reported'");
        // Seek by identity and date on first read. A tail may include a
        // backdated call, so advance by row ID regardless of its timestamp.
        let part = |index: &str, who: &str| {
            format!("SELECT {COLUMNS} FROM calls {index} WHERE {clause} AND {who}")
        };
        let sql = match (account.scope, after > 0 && high - after < 8192) {
            (Scope::Key, true) => part("NOT INDEXED", "(caller_key=?1 OR issuer=?1)"),
            (Scope::Provider, true) => part("NOT INDEXED", "provider=?1"),
            (Scope::Key, false) => format!(
                "{} UNION ALL {} ORDER BY id",
                part("INDEXED BY by_key", "caller_key=?1"),
                part(
                    "INDEXED BY by_issuer",
                    "issuer<>'' AND issuer=?1 AND caller_key<>?1"
                )
            ),
            (Scope::Provider, false) => format!(
                "{} ORDER BY id",
                part("INDEXED BY by_provider", "provider=?1")
            ),
        };
        let mut statement = db.prepare(&sql)?;
        let mut rows = statement.query(params![
            account.id,
            start.as_second(),
            start.subsec_nanosecond(),
            after
        ])?;
        while let Some(row) = rows.next()? {
            spend.record(row, &**prices, account.scope)?;
        }
        let mut entries = entries()?;
        entries.retain(|e| !same(e));
        if entries.len() >= 256 {
            entries.pop_front();
        }
        entries.push_back(Entry {
            scope: account.scope,
            id: account.id.into(),
            start,
            high,
            prices: prices.clone(),
            spend,
        });
        Ok(spend)
    }
}
