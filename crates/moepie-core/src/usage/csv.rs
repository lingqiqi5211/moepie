use super::{
    Error, Filter, Row, SqliteLedger, UsageNames,
    query::{COLUMNS, Selection, read_row},
};
use jiff::fmt::temporal::{DateTimeParser, DateTimePrinter};
use rusqlite::params_from_iter;
use std::io::{self, Write};

pub const CSV_HEADER: [&str; 47] = [
    "time",
    "agent",
    "requested_model",
    "provider",
    "host",
    "model",
    "served_model",
    "swapped",
    "effort",
    "input_tokens",
    "output_tokens",
    "cache_write_tokens",
    "cache_read_tokens",
    "reasoning_tokens",
    "cost_usd",
    "duration_ms",
    "ttft_ms",
    "status",
    "error",
    "session",
    "kind",
    "provider_key_id",
    "provider_key_name",
    "provider_account",
    "route_id",
    "request_id",
    "endpoint",
    "error_message",
    "error_type",
    "source",
    "rejected",
    "session_provider",
    "session_account",
    "session_official_login",
    "caller_key_id",
    "caller_key_name",
    "response_id",
    "upstream",
    "cache_write_5m_tokens",
    "cache_write_1h_tokens",
    "tries",
    "handed_on",
    "tier_asked",
    "tier_sent",
    "tier_served",
    "upstream_stop",
    "credits",
];

// Go encoding/csv quotes leading Unicode whitespace and the PostgreSQL
// terminator. In LF mode it preserves CR and LF even inside quoted data.
fn line(w: &mut impl Write, fields: [&str; CSV_HEADER.len()]) -> io::Result<()> {
    for (i, s) in fields.into_iter().enumerate() {
        if i > 0 {
            w.write_all(b",")?;
        }
        if s == r"\." || s.contains([',', '"', '\r', '\n']) || s.starts_with(char::is_whitespace) {
            w.write_all(b"\"")?;
            for (i, part) in s.split('"').enumerate() {
                if i > 0 {
                    w.write_all(b"\"\"")?;
                }
                w.write_all(part.as_bytes())?;
            }
            w.write_all(b"\"")?;
        } else {
            w.write_all(s.as_bytes())?;
        }
    }
    w.write_all(b"\n")
}

fn time(s: &str) -> Result<String, Error> {
    let offset = DateTimeParser::new()
        .parse_pieces(s)
        .ok()
        .and_then(|p| p.to_numeric_offset())
        .ok_or(Error::Invalid("usage offset"))?;
    let at = s.parse().map_err(|_| Error::Invalid("usage time"))?;
    let printer = DateTimePrinter::new().precision(Some(0));
    Ok(if offset.seconds() == 0 {
        printer.timestamp_to_string(&at)
    } else {
        printer.timestamp_with_offset_to_string(&at, offset)
    })
}

fn optional(n: i64, present: bool) -> String {
    if present {
        n.to_string()
    } else {
        String::new()
    }
}

impl Row {
    /// Write a single row without the header. Use the same names snapshot
    /// for all rows of a merged export.
    pub fn write_csv(&self, w: &mut impl Write, names: &dyn UsageNames) -> Result<(), Error> {
        let r = &self.record;
        let hourly = r.cache_write_1h.min(r.cache_write);
        let agent = r
            .agent
            .trim()
            .split(['/', ' '])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("other");
        let instant = r.time.parse().map_err(|_| Error::Invalid("usage time"))?;
        line(
            w,
            [
                &time(&r.time)?,
                names.agent(agent),
                &r.requested,
                names.provider(&r.provider, instant),
                &r.host,
                &r.model,
                &r.served,
                &r.swapped(names).to_string(),
                &r.effort,
                &r.input.to_string(),
                &r.output.to_string(),
                &r.cache_write.to_string(),
                &r.cache_read.to_string(),
                &r.reasoning.to_string(),
                &self
                    .charge
                    .cost_usd
                    .map(|v| format!("{v:.6}"))
                    .unwrap_or_default(),
                &r.ms.to_string(),
                &optional(r.ttft_ms, r.ttft_ms > 0),
                &r.status.to_string(),
                &r.failed().to_string(),
                &r.session,
                &r.kind,
                &r.provider_key_id,
                &r.provider_key_name,
                r.account(),
                &optional(r.route_id, r.route_id != 0),
                &r.request_id,
                &r.endpoint,
                &r.error,
                &r.err_type,
                &r.source,
                &r.is_rejected().to_string(),
                &r.session_provider,
                &r.session_account,
                &r.session_official_login.to_string(),
                &r.caller_key_id,
                &r.caller_key_name,
                &r.response_id,
                &r.upstream,
                &(r.cache_write - hourly).to_string(),
                &hourly.to_string(),
                &optional(r.tries, r.tries > 0),
                &r.handed_on.to_string(),
                &r.tier_asked,
                &r.tier_sent,
                &r.tier_served,
                &r.stop,
                &r.credits.map(|v| v.to_string()).unwrap_or_default(),
            ],
        )?;
        Ok(())
    }
}

impl SqliteLedger {
    /// One snapshot, newest first. Walk the time index backwards to avoid
    /// a full sort even for filters with their own indexes. Stop on IO error.
    pub fn write_csv(&self, filter: &Filter, writer: impl Write) -> Result<(), Error> {
        let (db, view) = self.reader()?;
        let s = Selection::new(filter)?;
        let mut stmt = db.prepare(&format!(
            "SELECT {COLUMNS} FROM calls INDEXED BY by_time JOIN details USING(id) {}
            AND source NOT IN ('probe','mcp','search') ORDER BY sec DESC,nano DESC,id DESC",
            s.sql
        ))?;
        let mut rows = stmt.query(params_from_iter(&s.args))?;
        let mut out = io::BufWriter::new(writer);
        line(&mut out, CSV_HEADER)?;
        while let Some(row) = rows.next()? {
            read_row(row, false, &view)?.write_csv(&mut out, &*view.names)?;
        }
        out.flush()?;
        Ok(())
    }
}
