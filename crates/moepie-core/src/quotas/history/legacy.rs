use super::{History, Lines, Point};
use crate::{clock::Timestamp, quotas::store::RawMap};
use serde_json::value::{RawValue, to_raw_value};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
pub(super) struct Unreadable {
    accounts: RawMap,
    lines: BTreeMap<String, RawMap>,
    points: BTreeMap<(String, String), Vec<Box<RawValue>>>,
}

impl History {
    pub(in crate::quotas) fn load(raw: RawMap, now: Timestamp) -> Self {
        let mut unreadable = Unreadable::default();
        let mut lines = BTreeMap::new();
        for (account, raw) in raw {
            let Ok(group) = serde_json::from_str::<Option<RawMap>>(raw.get()) else {
                unreadable.accounts.insert(account, raw);
                continue;
            };
            let parsed = unreadable.read_lines(&account, group.unwrap_or_default());
            lines.insert(account, parsed);
        }
        let mut history = Self {
            lines,
            unreadable: Arc::new(unreadable),
        };
        history.normalize(now);
        history
    }

    pub(in crate::quotas) fn has_unreadable(&self) -> bool {
        let raw = &self.unreadable;
        !raw.accounts.is_empty() || !raw.lines.is_empty() || !raw.points.is_empty()
    }

    pub(in crate::quotas) fn snapshot(&self) -> serde_json::Result<RawMap> {
        let mut out = RawMap::new();
        for (account, lines) in &self.lines {
            let mut stored = RawMap::new();
            for (name, points) in lines {
                let key = (account.clone(), name.clone());
                let line = if let Some(bad) = self.unreadable.points.get(&key) {
                    write_points(points, bad)?
                } else {
                    to_raw_value(points)?
                };
                stored.insert(name.clone(), line);
            }
            out.insert(account.clone(), to_raw_value(&stored)?);
        }
        for ((account, line), points) in &self.unreadable.points {
            if !self
                .lines
                .get(account)
                .is_some_and(|rows| rows.contains_key(line))
            {
                merge_line(&mut out, account, line, to_raw_value(points)?)?;
            }
        }
        for (account, lines) in &self.unreadable.lines {
            for (line, raw) in lines {
                merge_line(&mut out, account, line, raw.clone())?;
            }
        }
        out.extend(self.unreadable.accounts.clone());
        Ok(out)
    }
}

impl Unreadable {
    fn read_lines(&mut self, account: &str, group: RawMap) -> Lines {
        let mut lines = Lines::new();
        for (name, series) in group {
            let Ok(raw) = serde_json::from_str::<Option<Vec<Box<RawValue>>>>(series.get()) else {
                self.lines
                    .entry(account.to_owned())
                    .or_default()
                    .insert(name, series);
                continue;
            };
            let (mut good, mut bad) = (Vec::new(), Vec::new());
            for point in raw.unwrap_or_default() {
                match serde_json::from_str::<Point>(point.get()) {
                    Ok(p) => good.push(p),
                    Err(_) => bad.push(point),
                }
            }
            if !bad.is_empty() {
                self.points.insert((account.to_owned(), name.clone()), bad);
            }
            lines.insert(name, good);
        }
        lines
    }
}

fn write_points(points: &[Point], bad: &[Box<RawValue>]) -> serde_json::Result<Box<RawValue>> {
    let mut raw = points
        .iter()
        .map(to_raw_value)
        .collect::<serde_json::Result<Vec<_>>>()?;
    raw.extend(bad.iter().cloned());
    to_raw_value(&raw)
}

fn merge_line(
    out: &mut RawMap,
    account: &str,
    line: &str,
    value: Box<RawValue>,
) -> serde_json::Result<()> {
    let mut rows = out
        .get(account)
        .map_or_else(|| Ok(RawMap::new()), |raw| serde_json::from_str(raw.get()))?;
    rows.insert(line.to_owned(), value);
    out.insert(account.to_owned(), to_raw_value(&rows)?);
    Ok(())
}
