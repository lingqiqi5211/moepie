//! Keep totals, labels and all dimensions on the same SQLite read snapshot.
use super::{
    Dimension, Error, Filter, Group, SqliteLedger, Totals, aggregate, database::flags::UNCOUNTED,
    query::Selection,
};
use rusqlite::{Connection, params_from_iter};
use std::{cmp::Reverse, collections::BTreeMap};

#[derive(Default)]
pub struct Summary {
    pub totals: Totals,
    pub agents: Vec<Group>,
    pub models: Vec<Group>,
    pub keys: Vec<Group>,
    pub accounts: Vec<Group>,
    pub callers: Vec<Group>,
    pub sessions: Vec<Group>,
    pub session_count: usize,
    /// Recorded names survive key removal. Never read credentials to label a report.
    pub key_names: BTreeMap<(String, String), String>,
    pub caller_names: BTreeMap<String, String>,
}

impl SqliteLedger {
    pub fn summary(&self, filter: &Filter) -> Result<Summary, Error> {
        let (mut db, _view) = self.reader()?;
        let tx = db.transaction()?;
        let selection = Selection::new(filter)?;
        let mut out = Summary {
            totals: aggregate::totals(&tx, &selection)?,
            ..Default::default()
        };
        if out.totals.requests == 0 {
            return Ok(out);
        }
        out.labels(&tx, &selection)?;
        out.agents = ranked(&tx, filter, Dimension::Agent)?;
        out.models = ranked(&tx, filter, Dimension::ModelSummary)?;
        out.callers = ranked(&tx, filter, Dimension::CallerKey)?;
        out.keys = ranked(&tx, filter, Dimension::ProviderKey)?;
        out.accounts = ranked(&tx, filter, Dimension::ProviderAccount)?;
        out.sessions = ranked(&tx, filter, Dimension::Session)?;
        out.session_count = out.sessions.len();
        out.sessions.truncate(10);
        Ok(out)
    }
}

fn ranked(db: &Connection, filter: &Filter, by: Dimension) -> Result<Vec<Group>, Error> {
    let mut groups = aggregate::group_rows(db, Selection::new(filter)?, by, None)?.groups;
    groups.retain(|g| g.value.is_some() || by == Dimension::Agent);
    groups.sort_by_key(|g| {
        let t = &g.totals;
        Reverse((t.input.saturating_add(t.output), t.requests))
    });
    Ok(groups)
}

impl Summary {
    fn labels(&mut self, db: &Connection, selection: &Selection) -> Result<(), Error> {
        let sql = format!(
            "SELECT usage_provider(provider,sec,nano),provider_key,caller_key,
            coalesce(line->>'providerKeyName',''),coalesce(line->>'callerKeyName','')
            FROM calls JOIN details USING(id) {} AND flags & {UNCOUNTED}=0
            AND (provider_key<>'' OR caller_key<>'') ORDER BY sec DESC,nano DESC,id DESC",
            selection.sql
        );
        let mut stmt = db.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(&selection.args))?;
        while let Some(row) = rows.next()? {
            let key: String = row.get(1)?;
            let caller: String = row.get(2)?;
            // Rows are newest first. A blank name for one dimension must not
            // hide an earlier label or discard the other dimension's name.
            let upstream: String = row.get(3)?;
            let gateway: String = row.get(4)?;
            if !key.is_empty() && !upstream.trim().is_empty() {
                self.key_names.entry((row.get(0)?, key)).or_insert(upstream);
            }
            if !caller.is_empty() && !gateway.trim().is_empty() {
                self.caller_names.entry(caller).or_insert(gateway);
            }
        }
        Ok(())
    }
}
