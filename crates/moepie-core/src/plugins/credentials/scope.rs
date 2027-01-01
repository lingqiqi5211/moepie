//! Grants are derived from the original request on this exact pipe pair.
//! A completed call can only finish one conditional rotation. It cannot reserve
//! an exchange or consume a normal RPC slot again.
use super::*;
use std::collections::VecDeque;

const RECENT_LIMIT: usize = 4096;

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/auth_scope.rs"]
mod tests;

// Only the owner selected by the Bun loader may finish a late save.
fn replaces_owner(current: &str, next: &str, preferred: Option<&str>) -> bool {
    const COMMUNITY: &str = "@magpie-community/";
    if preferred == Some(next) {
        return true;
    }
    if preferred == Some(current) {
        return false;
    }
    !current.starts_with(COMMUNITY)
        || next.starts_with(COMMUNITY)
        || crate::plugins::store::local(next)
}

fn provider(key: &str) -> Option<&str> {
    let mut parts = key.split('#');
    let name = parts.next()?;
    if name.is_empty()
        || key.len() > 260
        || key.chars().any(char::is_control)
        || parts.next() == Some("")
        || parts.next().is_some()
    {
        return None;
    }
    Some(name)
}

#[derive(Clone)]
struct Seat {
    provider: String,
    key: String,
    binding: String,
}

impl Seat {
    fn new(provider: &str, key: &str, binding: &str) -> Self {
        Self {
            provider: provider.into(),
            key: key.into(),
            binding: binding.into(),
        }
    }

    fn matches(&self, key: &str, binding: Option<&str>) -> bool {
        provider(key) == Some(&self.provider)
            && self.key == key
            && binding.unwrap_or_default() == self.binding
    }

    fn prepare(mut self, account: &str) -> Result<Self, Failure> {
        if provider(account) != Some(&self.provider)
            || (!self.key.is_empty() && self.key != account)
            || self.key.is_empty() != self.binding.is_empty()
        {
            return Err(Failure::Protocol);
        }
        self.key = account.into();
        Ok(self)
    }
}

enum Call {
    Authorize(Seat),
    Prepare(Seat),
    Login(Seat, Option<WriteGuard>),
    Logout(Seat, Option<WriteGuard>),
    Listing(Option<rpc::Proxies>, BTreeMap<String, u64>),
    Selected {
        seat: Seat,
        stream: bool,
        seat_gen: u64,
    },
    Saving(Kind, String),
    Saved(Kind, String),
}

enum LateStage {
    Fresh,
    First,
    Retry,
    Second,
}

struct Recent {
    id: Id,
    seat: Seat,
    seat_gen: u64,
    end: Instant,
    stage: LateStage,
}

struct Reservation {
    id: Id,
    key: String,
    binding: Option<String>,
    seat_gen: u64,
    end: Instant,
    state: Stage,
}

enum Stage {
    Fresh,
    FirstRenewal { before: u64 },
    Retry { before: u64 },
    Consumed,
}

#[derive(Default)]
pub(super) struct Scope {
    init: BTreeMap<(Id, usize), Instant>,
    providers: BTreeMap<String, usize>,
    recent: VecDeque<Recent>,
    calls: BTreeMap<Id, (Call, Instant)>,
    challenges: BTreeMap<String, (Seat, Instant)>,
    prepared: BTreeMap<String, (Seat, Instant)>,
    reserved: BTreeMap<Id, Reservation>,
    latest_ticket: u32,
    retired: bool,
}

impl Scope {
    pub(super) fn initializing(&mut self, id: Id, index: usize, until: Option<Instant>) {
        if let Some(end) = until {
            self.init.insert((id, index), end);
        } else {
            self.init.remove(&(id, index));
        }
    }

    pub(super) fn initialized(
        &mut self,
        plugins: &[super::super::Outcome],
        prefer: &BTreeMap<String, String>,
    ) {
        self.init.clear();
        self.providers.clear();
        // Resolve duplicate declarations with the same rule as Loader.select.
        for (index, plugin) in plugins.iter().enumerate().filter(|(_, p)| p.ok) {
            for name in &plugin.provides {
                if self.providers.get(name).is_none_or(|&current| {
                    replaces_owner(
                        &plugins[current].spec,
                        &plugin.spec,
                        prefer.get(name).map(String::as_str),
                    )
                }) {
                    self.providers.insert(name.clone(), index);
                }
            }
        }
    }

    pub(super) fn begin(&mut self, id: Id, request: &ToHost, end: Instant, gens: &SeatGens) {
        // register() closes admission before retirement. An already registered
        // fetch can still be serializing its opening frame when reload wins.
        if self.retired
            && !matches!(
                request,
                ToHost::Fetch { .. }
                    | ToHost::Usage { .. }
                    | ToHost::Checkin { .. }
                    | ToHost::Providers { .. }
            )
        {
            return;
        }
        let call = match request {
            ToHost::Authorize { params: p, .. } => {
                Call::Authorize(Seat::new(&p.provider, &p.account, &p.binding))
            }
            ToHost::ApiKey { params: p, .. } => {
                Call::Prepare(Seat::new(&p.provider, &p.account, &p.binding))
            }
            ToHost::Callback { handle, .. } => {
                let Some((seat, until)) = self.challenges.remove(handle) else {
                    return;
                };
                if Instant::now() >= until {
                    return;
                }
                Call::Prepare(seat)
            }
            ToHost::CommitLogin { handle, guard, .. } => {
                let Some((seat, until)) = self.prepared.remove(handle) else {
                    return;
                };
                if Instant::now() >= until {
                    return;
                }
                Call::Login(seat, guard.clone())
            }
            ToHost::CancelLogin { handle, .. } => {
                self.challenges.remove(handle);
                self.prepared.remove(handle);
                return;
            }
            ToHost::SignOut {
                params: p, guard, ..
            } => Call::Logout(
                Seat::new(&p.provider, &p.account, &p.binding),
                guard.clone(),
            ),
            ToHost::Usage { params: p, .. }
            | ToHost::Checkin { params: p, .. }
            | ToHost::LegacyCheckin { params: p, .. } => Call::Selected {
                seat: Seat::new(&p.provider, &p.account, &p.binding),
                stream: false,
                seat_gen: gens.get(&p.account),
            },
            ToHost::Fetch { params: p, .. } => Call::Selected {
                seat: Seat::new(&p.provider, &p.account, &p.binding),
                stream: true,
                seat_gen: gens.get(&p.account),
            },
            ToHost::Providers {
                bindings,
                inventory: false,
                ..
            } => Call::Listing(bindings.clone(), gens.snapshot()),
            _ => return,
        };
        self.calls.insert(id, (call, end));
    }

    pub(super) fn reply(&mut self, id: Id, reply: &FromHost) -> Result<(), Failure> {
        if self.retired {
            return Ok(());
        }
        let (handle, account) = match reply {
            FromHost::Challenge { handle, .. } => (handle, None),
            FromHost::Prepared {
                handle, account, ..
            } => (handle, Some(account)),
            FromHost::Saved { account, .. } => {
                return match self.calls.get(&id) {
                    Some((Call::Saved(Kind::Login, key), _)) if key == account => Ok(()),
                    _ => Err(Failure::Protocol),
                };
            }
            FromHost::Ack { .. } if self.calls.contains_key(&id) => {
                return match self.calls.get(&id) {
                    Some((Call::Saved(Kind::Logout, _), _)) => Ok(()),
                    _ => Err(Failure::Protocol),
                };
            }
            _ => return Ok(()),
        };
        let now = Instant::now();
        self.prepared.retain(|_, (_, until)| *until > now);
        self.challenges.retain(|_, (_, until)| *until > now);
        if handle.is_empty()
            || handle.len() > 160
            || self.prepared.contains_key(handle)
            || self.challenges.contains_key(handle)
            || self.prepared.len() + self.challenges.len() >= rpc::MAX_CALLS
        {
            return Err(Failure::Protocol);
        }
        let expires = now + Duration::from_secs(900);
        match (self.calls.remove(&id), account) {
            (Some((Call::Authorize(seat), _)), None) => {
                self.challenges.insert(handle.clone(), (seat, expires));
            }
            (Some((Call::Prepare(seat), _)), Some(key)) => {
                self.prepared
                    .insert(handle.clone(), (seat.prepare(key)?, expires));
            }
            _ => return Err(Failure::Protocol),
        }
        Ok(())
    }

    pub(super) fn has_recent(&self) -> bool {
        !self.recent.is_empty()
    }

    pub(super) fn discard(&mut self, id: Id) {
        let Some((Call::Selected { seat, seat_gen, .. }, _)) = self.calls.remove(&id) else {
            return;
        };
        if self.retired
            || seat.binding.is_empty()
            || seat.binding.len() > 128
            || !seat.matches(&seat.key, Some(&seat.binding))
        {
            return;
        }
        let now = Instant::now();
        while self.recent.len() >= RECENT_LIMIT
            || self.recent.front().is_some_and(|entry| entry.end <= now)
        {
            self.recent.pop_front();
        }
        self.recent.push_back(Recent {
            id,
            seat,
            seat_gen,
            end: now + super::super::RENEWAL_TIMEOUT,
            stage: LateStage::Fresh,
        });
    }

    fn late(&mut self, save: &Save, owner: &str, gens: &SeatGens) -> Result<Permit, Status> {
        let change = &save.change;
        if self.retired
            || save.ticket.is_some()
            || change.body.is_none()
            || change.observed.is_none()
            || change.reconnect
            || !change.markers.is_empty()
            || change.expected.len() != 1
            || change.expected[&change.key].is_none()
            || save.index.is_none()
            || self.providers.get(owner) != save.index.as_ref()
        {
            return Err(Status::Changed);
        }
        let pos = self
            .recent
            .iter()
            .position(|entry| entry.id == save.id)
            .ok_or(Status::Cancelled)?;
        if Instant::now() >= self.recent[pos].end
            || gens.get(&change.key) != self.recent[pos].seat_gen
            || !self.recent[pos]
                .seat
                .matches(&change.key, save.binding.as_deref())
        {
            self.recent.remove(pos);
            return Err(Status::Changed);
        }
        let entry = &mut self.recent[pos];
        entry.stage = match entry.stage {
            LateStage::Fresh => LateStage::First,
            LateStage::Retry => LateStage::Second,
            LateStage::First | LateStage::Second => return Err(Status::Changed),
        };
        Ok(Permit {
            end: entry.end,
            guard: None,
            seat_gen: Some(entry.seat_gen),
        })
    }

    pub(super) fn retire(&mut self) {
        self.retired = true;
        self.recent.clear();
        self.prepared.clear();
        self.challenges.clear();
        self.init.clear();
        // Admitted calls drain on their original session. They may first need
        // a refresh after reload. discard() removes each grant at completion.
        self.calls
            .retain(|_, (call, _)| matches!(call, Call::Selected { .. } | Call::Listing(_, _)));
    }

    pub(super) fn reserve(&mut self, req: Reserve, gens: &SeatGens) -> Result<bool, Failure> {
        let Reserve {
            id,
            ticket,
            key,
            binding,
        } = req;
        if ticket.get() <= self.latest_ticket || self.reserved.len() >= rpc::MAX_CALLS {
            return Err(Failure::Protocol);
        }
        self.latest_ticket = ticket.get();
        // A cancellation may win while this frame is in flight. Tell Bun
        // before it lets the vendor invalidate the stored refresh token.
        let Some((call, end)) = self.calls.get(&id) else {
            return Ok(false);
        };
        let owner = provider(&key).ok_or(Failure::Protocol)?;
        let (allowed, streaming, seat_gen) = match call {
            Call::Selected {
                seat,
                stream,
                seat_gen,
            } => (
                !seat.binding.is_empty() && seat.matches(&key, binding.as_deref()),
                *stream,
                *seat_gen,
            ),
            Call::Listing(Some(map), snapshot) => (
                map.get(owner)
                    .and_then(|seats| seats.get(&key))
                    .is_some_and(|b| Some(b) == binding.as_ref()),
                false,
                snapshot.get(&key).copied().unwrap_or(0),
            ),
            Call::Listing(None, snapshot) => (
                binding.is_none(),
                false,
                snapshot.get(&key).copied().unwrap_or(0),
            ),
            _ => (false, false, 0),
        };
        if !allowed || !self.providers.contains_key(owner) {
            return Err(Failure::Protocol);
        }
        if !streaming && Instant::now() >= *end {
            return Ok(false);
        }
        if gens.get(&key) != seat_gen {
            return Ok(false);
        }
        let limit = if streaming {
            Instant::now() + super::super::RENEWAL_TIMEOUT
        } else {
            *end + super::super::RENEWAL_TIMEOUT
        };
        self.reserved.insert(
            ticket,
            Reservation {
                id,
                key,
                binding,
                seat_gen,
                end: limit,
                state: Stage::Fresh,
            },
        );
        Ok(true)
    }

    pub(super) fn release(&mut self, id: Id, ticket: Id) -> Result<(), Failure> {
        if ticket.get() > self.latest_ticket
            || self.reserved.remove(&ticket).is_some_and(|r| r.id != id)
        {
            return Err(Failure::Protocol);
        }
        Ok(())
    }

    pub(super) fn permit(&mut self, save: &Save, gens: &SeatGens) -> Result<Permit, Status> {
        let change = &save.change;
        let owner = provider(&change.key).ok_or(Status::Changed)?;
        if !change.expected.contains_key(&change.key)
            || change
                .expected
                .keys()
                .any(|key| provider(key) != Some(owner))
            || save
                .binding
                .as_ref()
                .is_some_and(|b| b.is_empty() || b.len() > 128 || b.chars().any(char::is_control))
        {
            return Err(Status::Changed);
        }
        if save.kind == Kind::Late {
            return self.late(save, owner, gens);
        }
        if change.observed.is_some() {
            return Err(Status::Changed);
        }
        if let Some(index) = save.index {
            if save.ticket.is_some() || save.binding.is_some() || save.kind != Kind::Set {
                return Err(Status::Changed);
            }
            let end = *self.init.get(&(save.id, index)).ok_or(Status::Cancelled)?;
            return Ok(Permit {
                end,
                guard: None,
                seat_gen: None,
            });
        }
        if let Some(ticket) = save.ticket {
            let r = self.reserved.get_mut(&ticket).ok_or(Status::Changed)?;
            if r.id != save.id
                || r.key != change.key
                || r.binding != save.binding
                || change.expected.len() != 1
                || (save.kind != Kind::Set && !change.markers.contains_key(&r.key))
                || gens.get(&change.key) != r.seat_gen
            {
                return Err(Status::Changed);
            }
            // Only the first renewal can earn a retry. Keep the original
            // admission deadline even if the second reply is also Busy.
            r.state = match (&r.state, save.kind) {
                (Stage::Fresh, Kind::Renew) => Stage::FirstRenewal {
                    before: save.before,
                },
                (Stage::Fresh, Kind::Check | Kind::Set) => Stage::Consumed,
                (Stage::Retry { before }, Kind::Renew) if save.before <= *before => Stage::Consumed,
                _ => return Err(Status::Changed),
            };
            return Ok(Permit {
                end: r.end,
                guard: None,
                seat_gen: Some(r.seat_gen),
            });
        }
        let (call, end) = self.calls.get_mut(&save.id).ok_or(Status::Cancelled)?;
        let (seat, guard) = match (&*call, save.kind) {
            (Call::Login(seat, guard), Kind::Login) | (Call::Logout(seat, guard), Kind::Logout) => {
                (seat, guard)
            }
            _ => return Err(Status::Changed),
        };
        if !self.providers.contains_key(owner)
            || !seat.matches(&change.key, save.binding.as_deref())
        {
            return Err(Status::Changed);
        }
        if save.kind == Kind::Login
            && (change.reconnect != change.expected[&change.key].is_some()
                || change
                    .expected
                    .iter()
                    .any(|(key, prior)| prior.is_some() && !change.markers.contains_key(key)))
        {
            return Err(Status::Changed);
        }
        let guard = guard.clone();
        *call = Call::Saving(save.kind, change.key.clone());
        Ok(Permit {
            end: *end,
            guard,
            seat_gen: None,
        })
    }

    pub(super) fn complete(&mut self, id: Id, ticket: Option<Id>, late: bool, status: Status) {
        if late {
            if let Some(pos) = self.recent.iter().position(|entry| entry.id == id) {
                let retry = !self.retired
                    && matches!(status, Status::Busy | Status::Changed)
                    && matches!(self.recent[pos].stage, LateStage::First)
                    && Instant::now() < self.recent[pos].end;
                if retry {
                    self.recent[pos].stage = LateStage::Retry;
                } else {
                    self.recent.remove(pos);
                }
            }
        } else if let Some(ticket) = ticket {
            if let Some(r) = self.reserved.get_mut(&ticket) {
                r.state = match r.state {
                    Stage::FirstRenewal { before } if status == Status::Busy => {
                        Stage::Retry { before }
                    }
                    _ => Stage::Consumed,
                };
            }
        } else if status == Status::Ok
            && let Some((call, _)) = self.calls.get_mut(&id)
            && let Call::Saving(kind, key) = call
        {
            *call = Call::Saved(*kind, std::mem::take(key));
        }
    }
}
