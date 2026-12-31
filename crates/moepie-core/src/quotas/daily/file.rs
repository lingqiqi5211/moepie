//! Replay only the samples accepted since the last save. Another gateway may
//! have updated a different account in the meantime.
use super::{Book, Card, TimeZone, Timestamp};
use crate::{
    clock::SystemClock,
    fs_store::{self, Access, StateFile},
};
use std::{io, path::Path, sync::Arc};

const FILE: &str = "credits-daily.json";

pub(in crate::quotas) struct Sample {
    card: Card,
    owner: String,
    at: Timestamp,
}

pub(in crate::quotas) struct Journal {
    book: Book,
    pending: Vec<Sample>,
    zone: TimeZone,
}

// In-memory test stores have no writer or host timezone to discover.
impl Default for Journal {
    fn default() -> Self {
        Self {
            book: Book::default(),
            pending: Vec::new(),
            zone: TimeZone::UTC,
        }
    }
}

impl Journal {
    pub(in crate::quotas) fn open(dir: &Path, zone: TimeZone) -> Self {
        let book = match fs_store::read(&dir.join(FILE)) {
            Ok(None) => None,
            Ok(Some(bytes)) => match serde_json::from_slice(&bytes) {
                Ok(book) => Some(book),
                Err(_) => {
                    eprintln!("quotas: malformed daily credits, will preserve before recovery");
                    None
                }
            },
            Err(_) => {
                eprintln!("quotas: daily credits unavailable");
                None
            }
        };
        Self {
            book: book.unwrap_or_default(),
            pending: Vec::new(),
            zone,
        }
    }

    pub(in crate::quotas) fn note(&mut self, card: &Card, owner: &str, at: Timestamp) {
        if !self.book.record(card, owner, at, &self.zone) {
            return;
        }
        self.pending.push(Sample {
            // Store the observation, never the computed total.
            card: Card {
                provider: card.provider.clone(),
                user: card.user.clone(),
                windows: card.windows.clone(),
                ..Card::default()
            },
            owner: owner.to_owned(),
            at,
        });
    }

    pub(in crate::quotas) fn project(&self, card: &mut Card, owner: &str, at: Timestamp) {
        self.book.project(card, owner, at, &self.zone);
    }

    pub(in crate::quotas) fn take(&mut self) -> (TimeZone, Vec<Sample>) {
        (self.zone.clone(), std::mem::take(&mut self.pending))
    }

    pub(in crate::quotas) fn finish(
        &mut self,
        mut batch: Vec<Sample>,
        result: io::Result<Book>,
    ) -> io::Result<()> {
        match result {
            Ok(mut book) => {
                replay(&mut book, &self.pending, &self.zone);
                self.book = book;
                Ok(())
            }
            Err(e) => {
                batch.append(&mut self.pending);
                self.pending = batch;
                Err(e)
            }
        }
    }
}

fn replay(book: &mut Book, batch: &[Sample], zone: &TimeZone) -> bool {
    let mut changed = false;
    for sample in batch {
        changed |= book.record(&sample.card, &sample.owner, sample.at, zone);
    }
    changed
}

pub(in crate::quotas) fn save(dir: &Path, batch: &[Sample], zone: &TimeZone) -> io::Result<Book> {
    let file = StateFile::<Book>::new(dir.join(FILE), Arc::new(SystemClock));
    let (path, _lock) = file.lock_target().map_err(io::Error::other)?;
    let mut book = match fs_store::read(&path)? {
        Some(bytes) => match serde_json::from_slice(&bytes) {
            Ok(book) => book,
            Err(_) => {
                file.set_aside(&path, &bytes)?;
                Book::default()
            }
        },
        None => Book::default(),
    };
    if replay(&mut book, batch, zone) {
        let data = serde_json::to_vec(&book).map_err(io::Error::other)?;
        fs_store::write_atomic(&path, &data, Access::Private)?;
    }
    Ok(book)
}
