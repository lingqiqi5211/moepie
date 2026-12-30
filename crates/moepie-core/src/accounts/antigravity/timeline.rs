//! Confirmed changes of the account selected by agy, including 0.1.x history.
use crate::{
    accounts::{Error, discovery_disabled},
    clock::Timestamp,
    fs_store::{self, Access, FileLock},
};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};

const FILE: &str = "agy-active-history.json";
const KEEP_MS: i64 = 45 * 24 * 60 * 60 * 1_000;
const MAX_EVENTS: usize = 1_000;

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub struct Event {
    #[serde(with = "time")]
    pub at: Timestamp,
    pub user: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prev: String,
}

/// Read the confirmed observations, including the last event before `since`.
/// User names are the on-disk identity used by 0.1.x and stay inside the host.
pub fn read(root: &Path, since: Option<Timestamp>) -> Result<Vec<Event>, Error> {
    check_discovery(root)?;
    let mut events = load(&root.join(FILE))?;
    if let Some(at) = since {
        let start = anchor(&events, at);
        events.drain(..start);
    }
    Ok(events)
}

/// Call only after a switch or external sign-in has been confirmed. A failed
/// write leaves the previous history usable and cannot undo the system switch.
pub fn record(root: &Path, mut event: Event) -> Result<(), Error> {
    check_discovery(root)?;
    if !normalize(&mut event) {
        return Err(Error::InvalidData);
    }
    event.at =
        Timestamp::from_millisecond(event.at.as_millisecond()).map_err(|_| Error::InvalidData)?;
    let lock = FileLock::take(
        &root.join("agy-active-history.json.lock"),
        Duration::from_secs(10),
    )
    .map_err(|_| Error::Lock)?;
    if !lock.cross_process() {
        return Err(Error::Lock);
    }
    check_discovery(root)?;
    let path = root.join(FILE);
    let mut events = load(&path)?;
    let index = events.partition_point(|entry| entry.at <= event.at);
    events.insert(index, event);
    events.dedup_by(|later, earlier| later.user.eq_ignore_ascii_case(&earlier.user));
    let cutoff = events.last().unwrap().at.as_millisecond() - KEEP_MS;
    let cutoff = Timestamp::from_millisecond(cutoff).unwrap_or(Timestamp::MIN);
    let start = anchor(&events, cutoff).max(events.len().saturating_sub(MAX_EVENTS));
    let bytes = serde_json::to_vec(&events[start..]).map_err(|_| Error::Write)?;
    fs_store::write_atomic(&path, &bytes, Access::Private).map_err(|_| Error::Write)
}

fn check_discovery(root: &Path) -> Result<(), Error> {
    if discovery_disabled(root)? {
        return Err(Error::DiscoveryOff);
    }
    Ok(())
}

fn load(path: &Path) -> Result<Vec<Event>, Error> {
    let Some(bytes) = fs_store::read(path).map_err(|_| Error::Read)? else {
        return Ok(Vec::new());
    };
    let mut events: Vec<Event> = serde_json::from_slice(&bytes).map_err(|_| Error::InvalidData)?;
    events.retain_mut(normalize);
    events.sort_by_key(|entry| entry.at);
    Ok(events)
}

fn anchor(events: &[Event], since: Timestamp) -> usize {
    events
        .partition_point(|entry| entry.at < since)
        .saturating_sub(1)
}

fn normalize(event: &mut Event) -> bool {
    event.user = event.user.trim().to_owned();
    event.prev = event.prev.trim().to_owned();
    if event.prev.eq_ignore_ascii_case(&event.user) {
        event.prev.clear();
    }
    super::valid_user(&event.user)
        && (event.prev.is_empty() || super::valid_user(&event.prev))
        && event.at > Timestamp::MIN
}

mod time {
    use super::Timestamp;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(at: &Timestamp, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(at)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<Timestamp, D::Error> {
        String::deserialize(input)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}
