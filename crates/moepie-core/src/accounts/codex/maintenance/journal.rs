//! A reservation is committed before a request can consume a card. The file
//! lock covers only the journal transaction. A timeout leaves the reservation
//! in place, since the server may have acted after the client stopped waiting.
use crate::{
    clock::{SystemClock, Timestamp},
    fs_store::{self, Access, FileLock, StateFile},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{collections::BTreeMap, io, path::Path, sync::Arc, time::Duration};

const WEEK: Duration = Duration::from_secs(7 * 86400);
const MAX_RECORDS: usize = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetReason {
    Week,
    Expiring,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetOutcome {
    Reset,
    NothingToReset,
    NoCredit,
    AlreadyRedeemed,
}

#[derive(Clone, Copy)]
pub struct ResetRequest<'a> {
    pub account: &'a str,
    pub user: &'a str,
    pub card: &'a str,
    pub until: Timestamp,
    pub expires: Option<Timestamp>,
    pub reason: ResetReason,
    pub revision: Option<&'a str>,
}

#[derive(Debug)]
pub struct Redeem {
    pub id: String,
}

#[derive(Default, Deserialize, Serialize)]
struct Data {
    resets: Vec<Record>,
}

#[derive(Deserialize, Serialize)]
struct Record {
    id: String,
    account: String,
    card: String,
    // Seconds are rounded up when written, to cover the full window.
    until: i64,
    reason: ResetReason,
    expires: Option<i64>,
    outcome: Option<ResetOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    used_at: Option<String>,
}

#[derive(Deserialize, Serialize)]
struct LegacyUse {
    user: String,
    why: String,
    at: String,
    #[serde(flatten)]
    extra: BTreeMap<String, serde_json::Value>,
}

pub struct Journal<'a> {
    root: &'a Path,
}

impl<'a> Journal<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self { root }
    }

    /// Read before the network observation. Another worker's reservation or
    /// redemption invalidates observations that could predate it.
    pub fn revision(&self, account: &str, now: Timestamp) -> io::Result<Option<String>> {
        let data: Data = read(&self.file())?.unwrap_or_default();
        Ok(revision(&data, account, now).map(str::to_owned))
    }

    pub fn reserve(&self, request: ResetRequest<'_>, now: Timestamp) -> io::Result<Option<Redeem>> {
        if request.until <= now || request.account.is_empty() || request.card.is_empty() {
            return Ok(None);
        }
        self.update(|data| {
            data.resets.retain(|row| row.retained(now));
            if revision(data, request.account, now) != request.revision
                || data.resets.iter().any(|row| {
                    row.applies_to(request.account)
                        && (row.card == request.card
                            || row.active(now)
                                && (row.outcome.is_none()
                                    || row.reason == ResetReason::Week
                                        && request.reason == ResetReason::Week))
                })
                || legacy_blocks(self.root, request, now, data)?
            {
                return Ok(None);
            }
            if data.resets.len() >= MAX_RECORDS {
                return Err(io::Error::other("Codex reset journal is full"));
            }
            let id = redeem_id()?;
            let until =
                request.until.as_second() + i64::from(request.until.subsec_nanosecond() != 0);
            data.resets.push(Record {
                id: id.clone(),
                account: request.account.into(),
                card: request.card.into(),
                until,
                reason: request.reason,
                expires: request.expires.map(|t| t.as_second()),
                outcome: None,
                used_at: None,
            });
            Ok(Some(Redeem { id }))
        })
    }

    /// Call with `None` only before sending, or with an explicit server
    /// outcome. An ambiguous reply must leave the record pending.
    pub fn finish(&self, claim: &Redeem, outcome: Option<ResetOutcome>) -> io::Result<()> {
        self.update(|data| {
            if let Some(at) = data.pending_index(claim) {
                match outcome {
                    Some(ResetOutcome::Reset | ResetOutcome::AlreadyRedeemed) => {
                        data.resets[at].outcome = outcome;
                    }
                    _ => {
                        data.resets.remove(at);
                    }
                }
            }
            Ok(())
        })
    }

    pub fn confirm_used(
        &self,
        claim: &Redeem,
        user: &str,
        at: Timestamp,
        windows: u32,
    ) -> io::Result<()> {
        self.update(|data| {
            let Some(index) = data.pending_index(claim) else {
                return Ok(());
            };
            let row = &mut data.resets[index];
            // After a crash between these writes, the pending reservation and
            // the legacy history both guard against another spend.
            let stamp = self.record_use(user, at, row.reason, windows)?;
            row.outcome = Some(ResetOutcome::Reset);
            row.used_at = Some(stamp);
            Ok(())
        })
    }

    fn record_use(
        &self,
        user: &str,
        at: Timestamp,
        reason: ResetReason,
        windows: u32,
    ) -> io::Result<String> {
        let stamp = at.to_string();
        let file = self.root.join("codex-resets-used.json");
        let _lock = lock(&file)?;
        let mut uses = read_history(&file)?.unwrap_or_default();
        let cutoff = at
            .checked_sub(Duration::from_secs(90 * 86400))
            .unwrap_or(Timestamp::MIN);
        uses.retain(|row| row.at.parse::<Timestamp>().map_or(true, |t| t >= cutoff));
        let why = match reason {
            ResetReason::Week => "week",
            ResetReason::Expiring => "expiring",
        };
        if uses
            .iter()
            .any(|row| row.user == user && row.at == stamp && row.why == why)
        {
            return Ok(stamp);
        }
        uses.push(LegacyUse {
            user: user.into(),
            why: why.into(),
            at: stamp.clone(),
            extra: if windows > 0 {
                BTreeMap::from([("windows".into(), windows.into())])
            } else {
                BTreeMap::new()
            },
        });
        let start = uses.len().saturating_sub(200);
        fs_store::write_atomic(&file, &serde_json::to_vec(&uses[start..])?, Access::Private)?;
        Ok(stamp)
    }

    fn file(&self) -> std::path::PathBuf {
        self.root.join("v2/codex-maintenance.json")
    }

    fn update<T>(&self, change: impl FnOnce(&mut Data) -> io::Result<T>) -> io::Result<T> {
        let file = self.file();
        let _lock = lock(&file)?;
        let mut data: Data = read(&file)?.unwrap_or_default();
        let result = change(&mut data)?;
        fs_store::write_atomic(&file, &serde_json::to_vec(&data)?, Access::Private)?;
        Ok(result)
    }
}

impl Data {
    fn pending_index(&self, claim: &Redeem) -> Option<usize> {
        self.resets
            .iter()
            .position(|row| row.id == claim.id && row.outcome.is_none())
    }
}

impl Record {
    fn applies_to(&self, seat: &str) -> bool {
        self.account == seat
            // Earlier preview journals could only name the workspace.
            || seat.split_once('\n').is_some_and(|(_, workspace)| self.account == workspace)
    }

    fn active(&self, now: Timestamp) -> bool {
        self.until > now.as_second()
    }

    fn retained(&self, now: Timestamp) -> bool {
        self.active(now)
            || self.expires.is_none_or(|t| t > now.as_second())
            || self
                .used_at
                .as_deref()
                .is_some_and(|at| within_week(at, now).unwrap_or(true))
    }
}

fn revision<'a>(data: &'a Data, account: &str, now: Timestamp) -> Option<&'a str> {
    data.resets
        .iter()
        .rev()
        .find(|row| row.applies_to(account) && row.active(now))
        .map(|row| row.id.as_str())
}

pub(super) fn lock(path: &Path) -> io::Result<FileLock> {
    let lock = FileLock::take(&path.with_added_extension("lock"), Duration::from_secs(2))?;
    if !lock.cross_process() {
        return Err(io::Error::other(
            "Codex maintenance state cannot be locked across processes",
        ));
    }
    Ok(lock)
}

pub(super) fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    fs_store::read(path)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::from))
        .transpose()
}

fn legacy_blocks(
    root: &Path,
    request: ResetRequest<'_>,
    now: Timestamp,
    data: &Data,
) -> io::Result<bool> {
    #[derive(Deserialize)]
    struct Spent {
        until: String,
    }
    let used = read_history(&root.join("codex-resets-used.json"))?;
    let file = root.join("codex-autoreset.json");
    let spent: Option<BTreeMap<String, Spent>> = if let Some(bytes) = fs_store::read(&file)? {
        match serde_json::from_slice::<Option<BTreeMap<String, Spent>>>(&bytes) {
            Ok(rows)
                if rows
                    .iter()
                    .flatten()
                    .all(|(_, row)| stamp(&row.until).is_ok()) =>
            {
                rows
            }
            _ => {
                StateFile::<()>::new(&file, Arc::new(SystemClock)).set_aside(&file, &bytes)?;
                if used.is_none() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Codex legacy reset state is unreadable",
                    ));
                }
                None
            }
        }
    } else {
        None
    };
    if request.reason != ResetReason::Week {
        return Ok(false);
    }
    if let Some(spent) = spent {
        for (user, row) in spent {
            if (user == "*" || user.eq_ignore_ascii_case(request.user)) && stamp(&row.until)? > now
            {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    for row in used.into_iter().flatten() {
        if row.why == "week"
            && row.user.eq_ignore_ascii_case(request.user)
            && within_week(&row.at, now)?
            && !data.resets.iter().any(|r| {
                r.applies_to(request.account) && r.used_at.as_deref() == Some(row.at.as_str())
            })
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_history(path: &Path) -> io::Result<Option<Vec<LegacyUse>>> {
    let Some(bytes) = fs_store::read(path)? else {
        return Ok(None);
    };
    if let Ok(rows) = serde_json::from_slice::<Option<Vec<LegacyUse>>>(&bytes) {
        let rows = rows.unwrap_or_default();
        if rows.iter().all(|row| stamp(&row.at).is_ok()) {
            return Ok(Some(rows));
        }
    }
    StateFile::<Vec<LegacyUse>>::new(path, Arc::new(SystemClock)).set_aside(path, &bytes)?;
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "Codex reset history is unreadable",
    ))
}

fn within_week(at: &str, now: Timestamp) -> io::Result<bool> {
    Ok(stamp(at)?.checked_add(WEEK).is_ok_and(|end| end > now))
}

fn stamp(value: &str) -> io::Result<Timestamp> {
    value.parse().map_err(io::Error::other)
}

fn redeem_id() -> io::Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| io::Error::other("Codex reset request ID unavailable"))?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = u128::from_be_bytes(bytes);
    let tail = hex & 0x0000_ffff_ffff_ffff;
    Ok(format!(
        "{:08x}-{:04x}-{:04x}-{:04x}-{tail:012x}",
        (hex >> 96) as u32,
        (hex >> 80) as u16,
        (hex >> 64) as u16,
        (hex >> 48) as u16,
    ))
}
