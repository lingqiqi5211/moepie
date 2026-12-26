use rusqlite::{Connection, params_from_iter};

use super::{Dimension, Error, Group, Page, Report, Totals, database::flags::*, query::Selection};

// Same accumulators for an entire selection, a group or one timeline point.
// A handed-on attempt consumed tokens and traffic, but is not another final
// request. Only successful streamed replies have a non-null ttft column.
fn metrics() -> String {
    format!(
        "count(*) FILTER(WHERE flags & {HANDED_ON}=0) AS requests,
        count(*) FILTER(WHERE flags & {HANDED_ON}=0 AND flags & {FAILED}) AS errors,
        count(*) FILTER(WHERE flags & {HANDED_ON}=0 AND flags & {RETRIED}) AS retried,
        count(*) FILTER(WHERE flags & {HANDED_ON}=0 AND flags & {LOOP}) AS loops,
        sum(input) AS input,sum(output) AS output,sum(reasoning) AS reasoning,
        sum(cache_read) AS cache_read,sum(cache_write) AS cache_write,sum(cache_1h) AS cache_1h,
        sum(input+cache_read+cache_write) FILTER(WHERE flags & {CACHE_UNKNOWN}) AS unknown,
        count(*) FILTER(WHERE flags & {CACHE_UNKNOWN}) AS unknown_calls,
        count(ttft) AS timed,sum(ttft) AS ttft,
        count(decode_ms) FILTER(WHERE ttft IS NOT NULL) AS decode_n,
        sum(decode_ms) FILTER(WHERE ttft IS NOT NULL) AS decode_ms,
        sum(decode_out) FILTER(WHERE ttft IS NOT NULL) AS decode_out,
        sum(credits) AS credits,count(credits) AS credited,
        invoice(input,output,cache_read,cache_write,cache_1h,provider,model,served,sec,nano,cost) AS bill,
        sum(up) AS up,sum(down) AS down,sum(saved) AS saved,
        count(*) FILTER(WHERE up>0) AS up_calls,
        sum(up) FILTER(WHERE flags & {MEASURED}) AS up_measured,
        sum(system) FILTER(WHERE flags & {MEASURED}) AS system,
        sum(tools) FILTER(WHERE flags & {MEASURED}) AS tools,
        sum(images) FILTER(WHERE flags & {MEASURED}) AS images"
    )
}

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Totals> {
    let sum = |name: &str| {
        row.get::<_, Option<i64>>(name)
            .map(Option::unwrap_or_default)
    };
    let (cost_usd, unpriced, cache_saved_usd) =
        serde_json::from_str(&row.get::<_, String>("bill")?)
            .map_err(|e| rusqlite::Error::UserFunctionError(Box::new(e)))?;
    Ok(Totals {
        requests: row.get("requests")?,
        errors: row.get("errors")?,
        retried: row.get("retried")?,
        loops: row.get("loops")?,
        input: sum("input")?,
        output: sum("output")?,
        reasoning: sum("reasoning")?,
        cache_read: sum("cache_read")?,
        cache_write: sum("cache_write")?,
        cache_write_1h: sum("cache_1h")?,
        cache_unknown: sum("unknown")?,
        cache_unknown_calls: row.get("unknown_calls")?,
        timed: row.get("timed")?,
        ttft_ms: sum("ttft")?,
        decode_n: row.get("decode_n")?,
        decode_ms: sum("decode_ms")?,
        decode_out: sum("decode_out")?,
        credits: row.get("credits")?,
        credited: row.get("credited")?,
        cost_usd,
        unpriced,
        cache_saved_usd,
        up_bytes: sum("up")?,
        down_bytes: sum("down")?,
        image_files_saved: sum("saved")?,
        up_calls: row.get("up_calls")?,
        up_measured: sum("up_measured")?,
        up_system: sum("system")?,
        up_tools: sum("tools")?,
        up_images: sum("images")?,
    })
}

pub(super) fn totals(db: &Connection, s: &Selection) -> Result<Totals, Error> {
    let sql = format!(
        "SELECT {} FROM {} {} AND flags & {UNCOUNTED}=0",
        metrics(),
        s.table(),
        s.sql
    );
    Ok(db
        .prepare_cached(&sql)?
        .query_row(params_from_iter(&s.args), read)?)
}

impl Selection {
    fn table(&self) -> &'static str {
        // The small delta is contiguous by rowid. A time index would walk
        // the whole selected month before applying the rowid lower bound.
        if self.tail {
            "calls NOT INDEXED"
        } else {
            "calls"
        }
    }
}

pub(super) fn groups(
    db: &Connection,
    s: Selection,
    by: Dimension,
    page: &Page,
    ceiling: Option<i64>,
) -> Result<Report, Error> {
    group_rows(db, s, by, Some((page, ceiling)))
}

/// A full summary already holds a read transaction and has calculated its
/// totals. Scan each dimension once, without repeating the invoice per page.
pub(super) fn group_rows(
    db: &Connection,
    mut s: Selection,
    by: Dimension,
    paging: Option<(&Page, Option<i64>)>,
) -> Result<Report, Error> {
    let (cursor, high, limit) = if let Some((page, ceiling)) = paging {
        let cursor = page.decode::<(i64, String, String, String)>()?;
        let high = s.snapshot(db, cursor.as_ref().map(|c| c.0).or(ceiling))?;
        (cursor, high, usize::from(page.limit))
    } else {
        (None, 0, usize::MAX)
    };
    let column = match by {
        Dimension::ModelSummary => "usage_model(model)",
        _ => by.column(),
    };
    let (tag, table) = match by {
        Dimension::ModelSummary => {
            super::model::register(db)?;
            ("modelSummary", "calls JOIN details USING(id)")
        }
        Dimension::ModelAtProvider => ("modelAt", s.table()),
        _ => (column, s.table()),
    };
    let owner = match by {
        Dimension::ModelSummary => {
            "model_scope(usage_provider(provider,sec,nano),model,served,coalesce(line->>'host',''))"
        }
        Dimension::Session => "CASE WHEN session<>'' THEN agent ELSE '' END",
        Dimension::ProviderAccount | Dimension::ModelAtProvider | Dimension::ProviderKey => {
            Dimension::Provider.column()
        }
        _ => "''",
    };
    let totals = match paging {
        Some(_) => totals(db, &s)?,
        None => Totals::default(),
    };
    if let Some((_, dimension, key, scope)) = cursor {
        if dimension != tag {
            return Err(Error::Invalid("wrong group cursor"));
        }
        s.sql.push_str(&format!(" AND ({column},{owner})>(?,?)"));
        s.args.push(key.into());
        s.args.push(scope.into());
    }
    s.args
        .push(paging.map_or(-1, |(p, _)| i64::from(p.limit) + 1).into());
    let sql = format!(
        "SELECT {column} AS bucket, {owner} AS owner, {} FROM {table} {} AND flags & {UNCOUNTED}=0
        GROUP BY bucket,owner ORDER BY bucket,owner LIMIT ?",
        metrics(),
        s.sql
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(params_from_iter(&s.args))?;
    let mut groups = Vec::new();
    let mut next_cursor = None;
    let mut last = None;
    while let Some(row) = rows.next()? {
        if groups.len() == limit {
            next_cursor = last;
            break;
        }
        let key: String = row.get("bucket")?;
        let scope: String = row.get("owner")?;
        if groups.len() + 1 == limit {
            last = Some(
                serde_json::to_string(&(high, tag, &key, &scope))
                    .map_err(|_| Error::Invalid("group cursor"))?,
            );
        }
        let mut group = Group {
            value: (!key.is_empty()).then_some(key),
            session_agent: None,
            provider: None,
            router: None,
            place: None,
            totals: read(row)?,
        };
        match by {
            Dimension::Session => group.session_agent = (!scope.is_empty()).then_some(scope),
            Dimension::ModelSummary => {
                let (provider, pick, place): (String, String, String) =
                    serde_json::from_str(&scope).map_err(|_| Error::Invalid("model scope"))?;
                group.provider = (!provider.is_empty()).then_some(provider);
                group.place = (!place.is_empty()).then_some(place);
                if !pick.is_empty() {
                    group.router = group.value.replace(pick);
                }
            }
            _ => group.provider = (!scope.is_empty()).then_some(scope),
        }
        groups.push(group);
    }
    Ok(Report {
        totals,
        groups,
        next_cursor,
    })
}
