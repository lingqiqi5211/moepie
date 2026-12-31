use super::{Cards, Entry, History, RawMap, Shared, State, Write, balances, daily, lock, seats};
use crate::{
    clock::Timestamp,
    fs_store::{self, Access},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::{sync::mpsc, task::spawn_blocking};

const LAST_FILE: &str = "quotas.json";
const HISTORY_FILE: &str = "quota-history.json";
const BALANCE_FILE: &str = "balance-history.json";
const SEATS_FILE: &str = "seats.json";

#[derive(Serialize)]
#[serde(untagged)]
enum Snapshot<'a> {
    Original(&'a RawValue),
    Current(&'a Entry),
}

pub(super) struct Disk {
    dir: PathBuf,
    cards_ok: bool,
    history_ok: bool,
    balances_ok: bool,
    seats_ok: bool,
    unreadable_cards: RawMap,
}

fn load<T: DeserializeOwned + Default>(dir: &Path, name: &str) -> (T, bool) {
    let value = fs_store::read(&dir.join(name)).and_then(|bytes| {
        bytes.map_or(Ok(None), |bytes| {
            serde_json::from_slice::<Option<T>>(&bytes).map_err(io::Error::other)
        })
    });
    match value {
        Ok(parsed) => (parsed.unwrap_or_default(), true),
        Err(_) => {
            eprintln!("quotas: {name} is unreadable");
            (T::default(), false)
        }
    }
}

impl Disk {
    pub(super) fn open(
        dir: PathBuf,
        now: Timestamp,
        zone: crate::clock::TimeZone,
    ) -> (State, Self) {
        let (raw, cards_ok) = load::<RawMap>(&dir, LAST_FILE);
        let mut cards = Cards::new();
        let mut unreadable_cards = RawMap::new();
        for (key, value) in raw {
            if let Ok(mut entry) = serde_json::from_str::<Entry>(value.get()) {
                // Public cards use the typed entry. Preserve unknown private
                // fields of untouched rows on disk for other readers.
                entry.original = Some(Arc::from(value));
                cards.insert(key, entry);
            } else {
                unreadable_cards.insert(key, value);
            }
        }
        let (raw_history, history_ok) = load::<RawMap>(&dir, HISTORY_FILE);
        let history = History::load(raw_history, now);
        let (raw_balances, balances_ok) = load::<RawMap>(&dir, BALANCE_FILE);
        let balances = balances::History::load(raw_balances);
        let (raw_seats, seats_ok) = load::<RawMap>(&dir, SEATS_FILE);
        let seat_matches = seats::Memo::load(raw_seats);
        if !unreadable_cards.is_empty() || history.has_unreadable() {
            eprintln!("quotas: unreadable rows were preserved");
        }
        (
            State {
                cards,
                history,
                balances,
                daily: daily::Journal::open(&dir, zone),
                seat_matches,
                ..Default::default()
            },
            Self {
                dir,
                cards_ok,
                history_ok,
                balances_ok,
                seats_ok,
                unreadable_cards,
            },
        )
    }

    fn save(&self, state: &Shared) -> io::Result<()> {
        let (cards, history, balances, seats) = {
            let mut s = lock(state);
            (
                std::mem::take(&mut s.dirty_cards).then(|| s.cards.clone()),
                std::mem::take(&mut s.dirty_history).then(|| s.history.clone()),
                std::mem::take(&mut s.dirty_balances).then(|| s.balances.clone()),
                std::mem::take(&mut s.dirty_seat_matches).then(|| s.seat_matches.clone()),
            )
        };
        let a = cards
            .map(|cards| {
                let entries: BTreeMap<_, _> = cards
                    .iter()
                    .map(|(key, entry)| {
                        let value = entry
                            .original
                            .as_deref()
                            .map_or(Snapshot::Current(entry), Snapshot::Original);
                        (key, value)
                    })
                    .chain(
                        self.unreadable_cards
                            .iter()
                            .map(|(key, raw)| (key, Snapshot::Original(raw.as_ref()))),
                    )
                    .collect();
                self.write(LAST_FILE, &entries, self.cards_ok)
            })
            .transpose();
        let b = history
            .map(|history| {
                let snapshot = history.snapshot().map_err(io::Error::other)?;
                self.write(HISTORY_FILE, &snapshot, self.history_ok)
            })
            .transpose();
        let c = balances
            .map(|balances| {
                let snapshot = balances.snapshot().map_err(io::Error::other)?;
                self.write(BALANCE_FILE, &snapshot, self.balances_ok)
            })
            .transpose();
        let d = seats
            .map(|seats| {
                let snapshot = seats.snapshot().map_err(io::Error::other)?;
                self.write(SEATS_FILE, &snapshot, self.seats_ok)
            })
            .transpose();
        if a.is_err() || b.is_err() || c.is_err() || d.is_err() {
            let mut s = lock(state);
            s.dirty_cards |= a.is_err();
            s.dirty_history |= b.is_err();
            s.dirty_balances |= c.is_err();
            s.dirty_seat_matches |= d.is_err();
        }
        let (zone, batch) = lock(state).daily.take();
        let saved = if batch.is_empty() {
            Ok(())
        } else {
            let result = daily::save(&self.dir, &batch, &zone);
            lock(state).daily.finish(batch, result)
        };
        a.and(b).and(c).and(d).and(saved)
    }

    fn write<T: Serialize>(&self, name: &str, value: &T, readable: bool) -> io::Result<()> {
        if !readable {
            return Err(io::Error::other("unreadable quota data"));
        }
        let bytes =
            serde_json::to_vec(value).map_err(|_| io::Error::other("invalid quota data"))?;
        fs_store::write_atomic(&self.dir.join(name), &bytes, Access::Private)
            .map_err(|e| io::Error::new(e.kind(), "quota data write failed"))
    }
}

pub(super) async fn writer(disk: Disk, state: Shared, mut receive: mpsc::Receiver<Write>) {
    let disk = Arc::new(disk);
    loop {
        let command = receive.recv().await;
        let (disk, state) = (disk.clone(), state.clone());
        let result = spawn_blocking(move || disk.save(&state))
            .await
            .unwrap_or_else(|_| Err(io::Error::other("quota writer failed")));
        match command {
            Some(Write::Changed) => {
                if result.is_err() {
                    eprintln!("quotas: quota data could not be saved");
                }
            }
            Some(Write::Finish(reply)) => {
                let _ = reply.send(result);
                break;
            }
            None => break,
        }
    }
}
