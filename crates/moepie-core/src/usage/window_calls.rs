//! Quota reports need the first local call and a bounded slice from the same
//! database snapshot. Neither display clears nor merge targets affect usage.
use super::{Error, Record, SqliteLedger, database};
use jiff::Timestamp;
use rusqlite::{OptionalExtension, params};

impl SqliteLedger {
    /// Visit original billing identities in start order. The account covered
    /// by the window is shared across callers, so this is a host-only query.
    pub fn window_calls(
        &self,
        from: Timestamp,
        through: Timestamp,
        visit: &mut dyn FnMut(Timestamp, Record),
    ) -> Result<Option<Timestamp>, Error> {
        let root = self
            .database_path()
            .parent()
            .ok_or(Error::Invalid("usage root"))?;
        let owners = if root.join("attribution.json").try_exists()? {
            crate::migrate::Attribution::open(root)
                .map_err(|_| Error::Invalid("usage attribution"))?
        } else {
            Default::default()
        };
        let mut db = database::connect(self.database_path(), false)?;
        let tx = db.transaction()?;
        let mask =
            database::flags::REMOTE | database::flags::UNCOUNTED | database::flags::HANDED_ON;
        let first = tx
            .query_row(
                "SELECT sec,nano FROM calls WHERE flags & ?=0 AND source NOT IN ('reported','log')
             ORDER BY sec,nano,id LIMIT 1",
                [mask],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i32>(1)?)),
            )
            .optional()?
            .map(|(sec, nano)| Timestamp::new(sec, nano).map_err(|_| Error::Invalid("call time")))
            .transpose()?;
        let mut stmt = tx.prepare(
            "SELECT sec,nano,line,account_id FROM calls JOIN details USING(id)
             WHERE flags & ?=0 AND source<>'reported' AND (input>0 OR output>0)
             AND (sec,nano)>=(?,?) AND (sec,nano)<=(?,?) ORDER BY sec,nano,id",
        )?;
        let mut rows = stmt.query(params![
            mask,
            from.as_second(),
            from.subsec_nanosecond(),
            through.as_second(),
            through.subsec_nanosecond()
        ])?;
        while let Some(row) = rows.next()? {
            let at = Timestamp::new(row.get(0)?, row.get(1)?)
                .map_err(|_| Error::Invalid("call time"))?;
            let mut record: Record = serde_json::from_str(
                row.get_ref(2)?
                    .as_str()
                    .map_err(|_| Error::Invalid("stored usage record"))?,
            )
            .map_err(|_| Error::Invalid("stored usage record"))?;
            record.account_id = row.get(3)?;
            let id = owners.owner(&record.provider, at);
            if id != record.provider && record.source != "log" {
                let owner = id.to_owned();
                record.priced_as = Some(std::mem::replace(&mut record.provider, owner));
            }
            visit(at, record);
        }
        Ok(first)
    }
}
