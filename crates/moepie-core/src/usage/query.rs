use std::path::Path;

use jiff::tz::TimeZone;
use rusqlite::{Connection, params_from_iter, types::Value};

use super::cache::ReadView;
use super::{
    CompletedCall, Decode, Dimension, Error, Filter, Ledger, Page, Point, Record, Report, Row,
    Rows, SqliteLedger, Totals, Unit, aggregate, database,
};

/// Column names are selected here. All values, including cursor components,
/// are bound parameters, never part of the SQL text.
impl Dimension {
    pub(super) fn column(self) -> &'static str {
        match self {
            Self::Provider => "usage_provider(provider,sec,nano)",
            Self::ProviderAccount => "account",
            Self::AccountId => "account_id",
            Self::Model | Self::ModelAtProvider | Self::ModelSummary => "model",
            Self::Served => "served",
            Self::App => "app",
            Self::Agent => "agent",
            Self::CallerKey => "caller_key",
            Self::ProviderKey => "provider_key",
            Self::Session => "session",
            Self::Upstream => "upstream",
            Self::Source => "source",
        }
    }
}

pub(super) struct Selection {
    pub tail: bool,
    pub sql: String,
    pub args: Vec<Value>,
}

impl Selection {
    pub fn new(f: &Filter) -> Result<Self, Error> {
        let mut s = Self {
            tail: false,
            sql: format!(" WHERE {}", super::cleared::VISIBLE),
            args: Vec::new(),
        };
        if matches!((f.from, f.to), (Some(lo), Some(hi)) if lo > hi) {
            return Err(Error::Invalid("reversed usage interval"));
        }
        for (bound, op) in [(f.from, ">="), (f.to, "<")] {
            if let Some(t) = bound {
                s.sql.push_str(&format!(" AND (sec,nano){op}(?,?)"));
                s.args.push(t.as_second().into());
                s.args.push(t.subsec_nanosecond().into());
            }
        }
        use Dimension::*;
        for (dimension, value) in [
            (Provider, &f.provider),
            (AccountId, &f.account_id),
            (ProviderAccount, &f.provider_account),
            (Model, &f.model),
            (Served, &f.served),
            (App, &f.app),
            (Agent, &f.agent),
            (CallerKey, &f.caller_key_id),
            (ProviderKey, &f.provider_key_id),
            (Session, &f.session),
            (Source, &f.source),
        ] {
            if let Some(v) = value {
                s.sql.push_str(&format!(" AND {}=?", dimension.column()));
                s.args.push(v.clone().into());
            }
        }
        if let Some(id) = f.route_id {
            s.sql.push_str(" AND route_id=?");
            s.args.push(id.into());
        }
        Ok(s)
    }

    pub fn snapshot(&mut self, db: &Connection, high: Option<i64>) -> Result<i64, Error> {
        let max: i64 = db.query_row("SELECT coalesce(max(id),0) FROM calls", [], |r| r.get(0))?;
        let high = high.unwrap_or(max);
        if !(0..=max).contains(&high) {
            return Err(Error::Invalid("usage cursor"));
        }
        self.sql.push_str(" AND id<=?");
        self.args.push(high.into());
        Ok(high)
    }
}

impl Page {
    pub(super) fn decode<T: serde::de::DeserializeOwned>(&self) -> Result<Option<T>, Error> {
        // The public management cap is 200. The legacy route also asks for
        // pages of 500 and can compose several pages for larger exports.
        if !(1..=1000).contains(&self.limit) {
            return Err(Error::Invalid("page size"));
        }
        self.cursor
            .as_ref()
            .map(|s| serde_json::from_str(s).map_err(|_| Error::Invalid("usage cursor")))
            .transpose()
    }
}

pub(super) const COLUMNS: &str = "id,sec,nano,app,account_id,decode_out,decode_ms,line";
const TABLES: &str = "calls JOIN details USING(id)";

pub(super) fn read_row(
    row: &rusqlite::Row<'_>,
    detail: bool,
    view: &super::UsageView,
) -> Result<Row, Error> {
    let mut record: Record = serde_json::from_str(&row.get::<_, String>("line")?)
        .map_err(|_| Error::Invalid("stored usage record"))?;
    record.app = row.get("app")?;
    record.account_id = row.get("account_id")?;
    record.cache_unknown = record.cache_not_counted();
    let at = jiff::Timestamp::new(row.get("sec")?, row.get("nano")?)
        .map_err(|_| Error::Invalid("call time"))?;
    let shown = view.names.provider(&record.provider, at);
    if shown != record.provider {
        let shown = shown.to_owned();
        record.priced_as = Some(std::mem::replace(&mut record.provider, shown));
    }
    if detail && let Some(attempts) = row.get::<_, Option<String>>("attempts")? {
        record.attempts =
            serde_json::from_str(&attempts).map_err(|_| Error::Invalid("stored attempts"))?;
    }
    let decode = match (row.get("decode_out")?, row.get("decode_ms")?) {
        (Some(tokens), Some(ms)) => Some(Decode { tokens, ms }),
        (None, None) => None,
        _ => return Err(Error::Invalid("incomplete stored decode window")),
    };
    Ok(Row {
        id: row.get("id")?,
        charge: record.charge(&*view.prices)?,
        record,
        decode,
    })
}

impl SqliteLedger {
    /// The newest distinct models chosen in Codex by this exact gateway key.
    /// Failed turns count. Limit the result before reading any detail records.
    pub fn codex_choices(&self, key: &str, now: jiff::Timestamp) -> Result<Vec<String>, Error> {
        let (db, _) = self.reader()?;
        let from = now
            .checked_sub(std::time::Duration::from_secs(30 * 86400))
            .unwrap_or(jiff::Timestamp::MIN);
        let sql = format!(
            "WITH choices AS (
                SELECT line->>'req' AS requested, sec, nano, id
                FROM {TABLES}
                WHERE caller_key=? AND agent='codex' AND source<>'reported'
                  AND (sec,nano)>=(?,?) AND (sec,nano)<=(?,?)
                  AND coalesce(line->>'kind','')='' AND line->>'req'<>'' AND {}
            ), latest AS (
                SELECT requested,sec,nano,
                       row_number() OVER(PARTITION BY requested ORDER BY sec DESC,nano DESC,id DESC) AS place
                FROM choices
            )
            SELECT requested FROM latest WHERE place=1 ORDER BY sec DESC,nano DESC,requested LIMIT 100",
            super::cleared::VISIBLE,
        );
        let mut stmt = db.prepare(&sql)?;
        let args = rusqlite::params![
            key,
            from.as_second(),
            from.subsec_nanosecond(),
            now.as_second(),
            now.subsec_nanosecond()
        ];
        let choices = stmt
            .query_map(args, |row| row.get(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(choices)
    }

    /// Stream one ordered statement with one pricing and visibility snapshot.
    /// Pagination in the caller is independent of its totals and facets.
    pub fn visit_requests(
        &self,
        filter: &Filter,
        mut visit: impl FnMut(jiff::Timestamp, Row) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let (db, view) = self.reader()?;
        let selection = Selection::new(filter)?;
        let mut stmt = db.prepare(&format!(
            "SELECT {COLUMNS},attempts FROM {TABLES} {} AND flags & {}=0 ORDER BY sec DESC,nano DESC,id DESC",
            selection.sql, database::flags::QUIET
        ))?;
        let mut rows = stmt.query(params_from_iter(&selection.args))?;
        while let Some(row) = rows.next()? {
            let at = jiff::Timestamp::new(row.get("sec")?, row.get("nano")?)
                .map_err(|_| Error::Invalid("call time"))?;
            visit(at, read_row(row, true, &view)?)?;
        }
        Ok(())
    }

    pub(super) fn reader(&self) -> Result<(Connection, super::UsageView), Error> {
        let db = database::connect(&self.path, false)?;
        let view = self.snapshot()?;
        super::billing::register(&db, &view)?;
        super::model::register(&db, &view)?;
        super::cleared::register(&db, &view)?;
        Ok((db, view))
    }
}

impl Ledger for SqliteLedger {
    fn open(directory: &Path) -> Result<Self, Error> {
        Self::open(directory)
    }
    fn try_append(&self, call: CompletedCall) -> Result<(), Error> {
        self.try_append(call)
    }
    fn flush(&self) -> Result<(), Error> {
        self.flush()
    }

    fn request(&self, id: i64) -> Result<Option<Row>, Error> {
        let (db, view) = self.reader()?;
        let mut stmt = db.prepare(&format!(
            "SELECT {COLUMNS},attempts FROM {TABLES} WHERE id=? AND {}",
            super::cleared::VISIBLE
        ))?;
        let mut rows = stmt.query([id])?;
        rows.next()?.map(|r| read_row(r, true, &view)).transpose()
    }

    fn requests(&self, filter: &Filter, page: &Page) -> Result<Rows, Error> {
        let (db, view) = self.reader()?;
        let mut selection = Selection::new(filter)?;
        selection
            .sql
            .push_str(&format!(" AND flags & {}=0", database::flags::QUIET));
        let cursor = page.decode::<(i64, i64, i32, i64)>()?;
        let high = selection.snapshot(&db, cursor.map(|c| c.0))?;
        if let Some((_, sec, nano, id)) = cursor {
            if !(1..=high).contains(&id) {
                return Err(Error::Invalid("usage cursor"));
            }
            selection.sql.push_str(" AND (sec,nano,id)<(?,?,?)");
            selection
                .args
                .extend([Value::from(sec), nano.into(), id.into()]);
        }
        let mut stmt = db.prepare(&format!(
            "SELECT {COLUMNS} FROM {TABLES} {} ORDER BY sec DESC,nano DESC,id DESC LIMIT ?",
            selection.sql
        ))?;
        selection.args.push((i64::from(page.limit) + 1).into());
        let mut rows = stmt.query(params_from_iter(&selection.args))?;
        let mut items = Vec::new();
        let mut last = None;
        let mut next_cursor = None;
        while let Some(row) = rows.next()? {
            if items.len() == usize::from(page.limit) {
                next_cursor = last;
                break;
            }
            let item = read_row(row, false, &view)?;
            if items.len() + 1 == usize::from(page.limit) {
                let sec: i64 = row.get("sec")?;
                let nano: i32 = row.get("nano")?;
                last = Some(format!("[{high},{sec},{nano},{}]", item.id));
            }
            items.push(item);
        }
        Ok(Rows { items, next_cursor })
    }

    fn totals(&self, filter: &Filter) -> Result<Totals, Error> {
        let (db, view) = self.reader()?;
        Ok(self
            .cache
            .read(
                ReadView {
                    db: &db,
                    view: &view,
                },
                filter,
                None,
                &Page::default(),
            )?
            .totals)
    }

    fn groups(&self, filter: &Filter, by: Dimension, page: &Page) -> Result<Report, Error> {
        let (db, view) = self.reader()?;
        if page.cursor.is_some() || by == Dimension::ModelSummary {
            return aggregate::groups(&db, Selection::new(filter)?, by, page, None);
        }
        self.cache.read(
            ReadView {
                db: &db,
                view: &view,
            },
            filter,
            Some(by),
            page,
        )
    }

    fn series(&self, filter: &Filter, unit: Unit, zone: &TimeZone) -> Result<Vec<Point>, Error> {
        let (mut db, view) = self.reader()?;
        let tx = db.transaction()?;
        self.cache.series(
            ReadView {
                db: &tx,
                view: &view,
            },
            filter,
            unit,
            zone,
        )
    }
}
