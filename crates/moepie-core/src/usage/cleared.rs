//! Presentation cutoffs are independent of the append-only call log. Budget
//! and allowance readers deliberately never install this filter.
use std::collections::HashMap;

use jiff::Timestamp;
use rusqlite::{Connection, params};

use super::{Error, SqliteLedger, UsageView, billing, database};

pub(super) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS usage_clears (
    revision INTEGER PRIMARY KEY AUTOINCREMENT,
    provider TEXT NOT NULL, model TEXT NOT NULL, cutoff INTEGER NOT NULL CHECK(cutoff>0),
    UNIQUE(provider,model)) STRICT";

impl SqliteLedger {
    /// An empty provider and model clear everything. Use the displayed provider
    /// and summary model to include the IDs counted under a usage alias.
    pub fn clear_usage(&self, provider: &str, model: &str, at: Timestamp) -> Result<(), Error> {
        let (provider, model) = (provider.trim(), model.trim());
        let ms = at.as_millisecond();
        if (!provider.is_empty() && model.is_empty()) || ms <= 0 {
            return Err(Error::Invalid("usage clear"));
        }
        let db = database::connect(&self.path, true)?;
        let _write = self.write_guard();
        db.execute(
            "INSERT OR REPLACE INTO usage_clears(provider,model,cutoff)
             SELECT ?1,?2,max(?3,coalesce((SELECT cutoff FROM usage_clears WHERE provider=?1 AND model=?2),0))",
            params![provider, model, ms],
        )?;
        Ok(())
    }
}

pub(super) const VISIBLE: &str = "(NOT has_clears() OR usage_visible(provider,model,sec,nano))";

pub(super) fn register(db: &Connection, view: &UsageView) -> Result<(), Error> {
    let mut all = None;
    let mut by_model = HashMap::<String, HashMap<String, Timestamp>>::new();
    let mut revision = 0i64;
    let mut stmt = db.prepare("SELECT provider,model,cutoff,revision FROM usage_clears")?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        revision = revision.max(r.get(3)?);
        let provider: String = r.get(0)?;
        let model: String = r.get(1)?;
        let at =
            Timestamp::from_millisecond(r.get(2)?).map_err(|_| Error::Invalid("usage cutoff"))?;
        if model.is_empty() && provider.is_empty() {
            all = Some(at);
        } else {
            by_model.entry(provider).or_default().insert(model, at);
        }
    }
    db.create_scalar_function("clear_revision", 0, billing::FLAGS, move |_| Ok(revision))?;
    let any = all.is_some() || !by_model.is_empty();
    db.create_scalar_function("has_clears", 0, billing::FLAGS, move |_| Ok(any))?;
    let names = view.names.clone();
    db.create_scalar_function("usage_visible", 4, billing::FLAGS, move |ctx| {
        let at = billing::instant(ctx, 2)?;
        if all.is_some_and(|cutoff| at <= cutoff) {
            return Ok(false);
        }
        let provider = ctx.get::<String>(0)?;
        let Some(marks) = by_model.get(names.provider(&provider, at)) else {
            return Ok(true);
        };
        let model = ctx.get::<String>(1)?;
        Ok([model.as_str(), names.alias(&model)]
            .iter()
            .all(|&id| marks.get(id).is_none_or(|&cutoff| at > cutoff)))
    })?;
    Ok(())
}
