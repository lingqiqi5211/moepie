//! Private credential messages share the host pipes, but never a user reply.
//! Each pipe pair has its own capabilities. Only the disk queue is shared.
use super::{Failure, FromHost, Id, ToHost, Version, rpc};
use rpc::login::WriteGuard;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::time::Instant;

pub(super) mod disk;
mod queue;
mod scope;
use queue::{Attempt, Job, SeatGens};
use scope::Scope;

#[cfg(test)]
#[path = "../../../../tests/unit-rust/src/private/auth_contention.rs"]
mod contention;
// Observe the transaction boundary without exposing request or account data.
#[derive(Clone, Copy)]
enum Step {
    Queued,
    Locked,
    Read,
    Backup,
    Replace,
}

static OBSERVER: std::sync::OnceLock<fn(&Path, Step)> = std::sync::OnceLock::new();

fn progress(root: &Path, step: Step) {
    if let Some(observe) = OBSERVER.get() {
        observe(root, step);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Login,
    Logout,
    Set,
    Late,
    Renew,
    Check,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Ok,
    Busy,
    Changed,
    Cancelled,
    Legacy,
    Unsupported,
    Failed,
    Unknown,
}

// Keep original JSON spellings for comparisons with the Bun snapshot. No
// path, diagnostic string or other account's replacement can be supplied.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body: Option<String>,
    expected: BTreeMap<String, Option<String>>,
    markers: BTreeMap<String, String>,
    reconnect: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed: Option<rpc::AuthVersion>,
}

pub(super) struct Receipt {
    previous: Option<rpc::AuthVersion>,
    version: Option<rpc::AuthVersion>,
}

pub(super) type ResultOfSave = Result<Receipt, Status>;

fn reject_legacy(root: &Path) -> Result<(), Status> {
    crate::migrate::legacy_idle(root).map_err(|_| Status::Legacy)
}

struct Reserve {
    id: Id,
    ticket: Id,
    key: String,
    binding: Option<String>,
}

struct Save {
    id: Id,
    serial: Id,
    kind: Kind,
    change: Box<Change>,
    before: u64,
    binding: Option<String>,
    index: Option<usize>,
    ticket: Option<Id>,
}

struct Permit {
    end: Instant,
    guard: Option<WriteGuard>,
    seat_gen: Option<u64>,
}

struct Active {
    id: Id,
    ticket: Option<Id>,
    index: Option<usize>,
    late: bool,
    attempt: Arc<Attempt>,
}

#[derive(Default)]
pub(super) struct Book {
    scope: Scope,
    root: Option<PathBuf>,
    gens: Arc<SeatGens>,
    active: BTreeMap<Id, Active>,
    last: u32,
}

impl Book {
    pub(super) fn new(root: Option<PathBuf>) -> Self {
        Self {
            root,
            ..Self::default()
        }
    }

    pub(super) fn begin(&mut self, id: Id, request: &ToHost, end: Instant) {
        if self.root.is_some() {
            self.scope.begin(id, request, end, &self.gens);
        }
    }

    pub(super) fn reply(&mut self, id: Id, reply: &FromHost) -> Result<(), Failure> {
        if self.root.is_some() {
            self.scope.reply(id, reply)?;
        }
        Ok(())
    }

    pub(super) fn discard(&mut self, id: Id) {
        self.scope.discard(id);
        // A vendor exchange registered during this call owns its own receipt.
        for work in self
            .active
            .values()
            .filter(|w| w.id == id && w.ticket.is_none() && !w.late)
        {
            work.attempt.cancel();
        }
    }

    pub(super) fn has_recent(&self) -> bool {
        self.scope.has_recent()
    }

    pub(super) fn retire(&mut self) {
        self.scope.retire();
        for work in self.active.values().filter(|w| w.ticket.is_none()) {
            work.attempt.cancel();
        }
    }

    pub(super) fn disconnect(&mut self) {
        for work in self.active.values() {
            work.attempt.cancel();
        }
        self.active.clear();
        self.root = None;
    }

    pub(super) fn initializing(&mut self, id: Id, index: usize, until: Option<Instant>) {
        self.scope.initializing(id, index, until);
        if until.is_none() {
            for work in self
                .active
                .values()
                .filter(|w| w.id == id && w.index == Some(index))
            {
                work.attempt.cancel();
            }
        }
    }

    pub(super) fn initialized(
        &mut self,
        plugins: &[super::Outcome],
        prefer: &BTreeMap<String, String>,
    ) {
        self.scope.initialized(plugins, prefer);
    }

    pub(super) fn dispatch(
        &mut self,
        channel: Weak<rpc::Channel>,
        frame: FromHost,
    ) -> Result<Option<ToHost>, Failure> {
        match frame {
            FromHost::SaveAuth {
                id,
                serial,
                kind,
                change,
                before,
                binding,
                index,
                ticket,
                ..
            } => {
                if serial.get() <= self.last {
                    return Err(Failure::Protocol);
                }
                self.last = serial.get();
                let save = Save {
                    id,
                    serial,
                    kind,
                    change,
                    before,
                    binding,
                    index,
                    ticket,
                };
                if let Err(status) = self.enqueue(channel, save) {
                    return Ok(Some(receipt(id, serial, Err(status))));
                }
            }
            FromHost::CancelAuth { id, serial, .. } => {
                if serial.get() > self.last {
                    return Err(Failure::Protocol);
                }
                if let Some(active) = self.active.get(&serial) {
                    if active.id != id || active.ticket.is_some() {
                        return Err(Failure::Protocol);
                    }
                    active.attempt.cancel();
                }
            }
            FromHost::ReserveAuth {
                id,
                ticket,
                key,
                binding,
                ..
            } => {
                let granted = self.scope.reserve(
                    Reserve {
                        id,
                        ticket,
                        key,
                        binding,
                    },
                    &self.gens,
                )?;
                return Ok(Some(ToHost::AuthReserved {
                    v: Version::V1,
                    id,
                    ticket,
                    granted,
                }));
            }
            FromHost::ReleaseAuth { id, ticket, .. } => {
                self.scope.release(id, ticket)?;
            }
            _ => return Err(Failure::Protocol),
        }
        Ok(None)
    }

    fn enqueue(&mut self, channel: Weak<rpc::Channel>, save: Save) -> Result<(), Status> {
        let (id, ticket, late) = (save.id, save.ticket, save.kind == Kind::Late);
        let permit = self.scope.permit(&save, &self.gens)?;
        if let Err(status) = self.submit(channel, save, permit) {
            self.scope.complete(id, ticket, late, status);
            return Err(status);
        }
        Ok(())
    }

    fn submit(
        &mut self,
        channel: Weak<rpc::Channel>,
        save: Save,
        permit: Permit,
    ) -> Result<(), Status> {
        let root = self.root.as_ref().ok_or(Status::Changed)?;
        if self.active.len() >= rpc::MAX_CALLS {
            return Err(Status::Busy);
        }
        let attempt = Arc::new(Attempt::default());
        let work = Active {
            id: save.id,
            ticket: save.ticket,
            index: save.index,
            late: save.kind == Kind::Late,
            attempt: attempt.clone(),
        };
        let serial = save.serial;
        let job = Job::admit(root, self.gens.clone(), save, permit, attempt)?;
        self.active.insert(serial, work);
        tokio::spawn(async move {
            let outcome = job.run().await;
            if let Some(channel) = channel.upgrade() {
                channel.saved(serial, outcome);
            }
        });
        Ok(())
    }

    pub(super) fn complete(&mut self, serial: Id, result: ResultOfSave) -> Option<ToHost> {
        let work = self.active.remove(&serial)?;
        self.scope.complete(
            work.id,
            work.ticket,
            work.late,
            result.as_ref().err().copied().unwrap_or(Status::Ok),
        );
        Some(receipt(work.id, serial, result))
    }
}

fn receipt(id: Id, serial: Id, result: ResultOfSave) -> ToHost {
    let (status, previous, version) = match result {
        Ok(saved) => (Status::Ok, saved.previous, saved.version),
        Err(status) => (status, None, None),
    };
    ToHost::AuthResult {
        v: Version::V1,
        id,
        serial,
        status,
        previous,
        version,
    }
}
