use super::*;
use std::{collections::BTreeMap, num::NonZeroU64};

#[cfg(test)]
#[path = "../../../../../tests/unit-rust/src/private/plugin_sign_in.rs"]
mod tests;

const SIGN_IN_SLOTS: usize = 4096;
const RETRY_WINDOW: Duration = Duration::from_secs(3);

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignInProof {
    binding: String,
    pub(in crate::plugins) seat: String,
    order: NonZeroU64,
    pub(in crate::plugins) version: AuthVersion,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::plugins) struct AuthVersion {
    pub modified: String,
    pub size: u64,
    pub created: Option<String>,
    pub inode: Option<String>,
}

#[derive(Clone)]
pub struct SignInNotice {
    pub provider: String,
    pub account: String,
    pub said: SignIn,
    pub(in crate::plugins) proof: SignInProof,
}

impl SignInNotice {
    pub fn binding(&self) -> &str {
        &self.proof.binding
    }
}

/// An admitted retry detached from its original session and binding.
pub struct MovedLapse {
    pub(in crate::plugins) provider: String,
    pub(in crate::plugins) account: String,
    pub(in crate::plugins) seat: String,
    pub(in crate::plugins) spec: String,
    pub(in crate::plugins) said: SignIn,
    pub(in crate::plugins) version: AuthVersion,
    until: Instant,
}

impl MovedLapse {
    pub fn expired(&self) -> bool {
        Instant::now() >= self.until
    }
}

#[derive(Default)]
struct Slot {
    order: Option<NonZeroU64>,
    binding: Option<String>,
    pending: Option<SignInNotice>,
    retry: Option<Retry>,
}

struct Retry {
    after: Instant,
    until: Instant,
}

#[derive(Default)]
pub(in crate::plugins) struct Notices {
    slots: BTreeMap<(String, String), Slot>,
    moving: bool,
}

impl Notices {
    fn slot(&mut self, provider: &str, account: &str) -> Option<&mut Slot> {
        let key = (provider.into(), account.into());
        if self.moving || (self.slots.len() >= SIGN_IN_SLOTS && !self.slots.contains_key(&key)) {
            return None;
        }
        Some(self.slots.entry(key).or_default())
    }

    pub fn bind(&mut self, provider: &str, account: &str, binding: &str) {
        if let Some(slot) = self.slot(provider, account) {
            slot.binding = Some(binding.into());
            if slot
                .pending
                .as_ref()
                .is_some_and(|n| n.proof.binding != binding)
            {
                slot.pending = None;
            }
        }
    }

    pub(in crate::plugins) fn superseded(&self, provider: &str, account: &Account) -> bool {
        self.slots
            .get(&(provider.to_owned(), account.key.clone()))
            .and_then(|slot| slot.binding.as_deref())
            .is_some_and(|current| current != account.binding)
    }

    pub fn note(&mut self, notice: SignInNotice) -> bool {
        let Some(slot) = self.slot(&notice.provider, &notice.account) else {
            return false;
        };
        if slot.order.is_some_and(|order| order >= notice.proof.order)
            || slot
                .binding
                .as_ref()
                .is_some_and(|binding| binding != &notice.proof.binding)
        {
            return false;
        }
        slot.order = Some(notice.proof.order);
        slot.pending = Some(notice);
        slot.retry = None;
        true
    }

    fn retry(&mut self, notice: &SignInNotice, binding: &str, now: Instant) {
        if !self.current(notice, binding) {
            return;
        }
        let key = (notice.provider.clone(), notice.account.clone());
        let Some(slot) = self.slots.get_mut(&key) else {
            return;
        };
        let after = now + Duration::from_millis(50);
        let until = slot
            .retry
            .as_ref()
            .map_or(now + RETRY_WINDOW, |retry| retry.until);
        if after < until {
            slot.retry = Some(Retry { after, until });
            slot.pending = Some(notice.clone());
        }
    }

    pub fn take(&mut self, matches: impl FnMut(&SignInNotice) -> bool) -> Vec<SignInNotice> {
        self.take_at(matches, Instant::now())
    }

    fn take_at(
        &mut self,
        mut matches: impl FnMut(&SignInNotice) -> bool,
        now: Instant,
    ) -> Vec<SignInNotice> {
        self.slots
            .values_mut()
            .filter_map(|slot| {
                if let Some(retry) = &slot.retry {
                    if now >= retry.until {
                        slot.pending = None;
                    } else if now < retry.after {
                        return None;
                    }
                }
                slot.pending.take_if(|notice| matches(notice))
            })
            .collect()
    }

    fn take_for_move<'a>(
        &mut self,
        now: Instant,
        mut owner: impl FnMut(&SignInNotice, Option<&str>) -> Option<&'a str>,
    ) -> Vec<MovedLapse> {
        // Close the sign-in queue at the same boundary as the extraction.
        // Old streams can still drain, but cannot supersede a detached retry.
        self.moving = true;
        self.slots
            .values_mut()
            .filter_map(|slot| {
                let notice = slot.pending.take()?;
                // A notice can arrive after the worker's last drain. Its first
                // delivery now belongs to the replacement, with the same limit.
                let until = slot
                    .retry
                    .as_ref()
                    .map_or(now + RETRY_WINDOW, |retry| retry.until);
                if now >= until {
                    return None;
                }
                let spec = owner(&notice, slot.binding.as_deref())?.to_owned();
                Some(MovedLapse {
                    provider: notice.provider,
                    account: notice.account,
                    seat: notice.proof.seat,
                    spec,
                    said: notice.said,
                    version: notice.proof.version,
                    until,
                })
            })
            .collect()
    }

    fn carry_for_move<'a>(
        &mut self,
        pending: &mut Vec<MovedLapse>,
        now: Instant,
        mut listed_binding: Option<impl FnMut(&MovedLapse) -> Option<&'a str>>,
        owner: impl FnMut(&SignInNotice, Option<&str>) -> Option<&'a str>,
    ) {
        pending.retain(|moved| {
            if now >= moved.until {
                return false;
            }
            let binding = match &mut listed_binding {
                Some(find) => match find(moved) {
                    Some(binding) => Some(binding),
                    None => return false,
                },
                // An unpublished session can only vouch for an untouched slot.
                None => None,
            };
            self.accepts_carried(&moved.provider, &moved.account, binding)
        });
        let fresh = self.take_for_move(now, owner);
        // The current session supersedes old evidence for the same slot.
        // Reserve room for its retries before keeping earlier evidence.
        pending.truncate(SIGN_IN_SLOTS - fresh.len());
        pending.extend(fresh);
    }

    fn accepts_moved(&self, provider: &str, account: &Account) -> bool {
        self.accepts_carried(provider, &account.key, Some(&account.binding))
    }

    fn accepts_carried(&self, provider: &str, account: &str, binding: Option<&str>) -> bool {
        !self.moving
            && self
                .slots
                .get(&(provider.to_owned(), account.to_owned()))
                .map_or_else(
                    // A full table may have refused an observation for this key.
                    || self.slots.len() < SIGN_IN_SLOTS,
                    |slot| {
                        slot.order.is_none()
                            && slot
                                .binding
                                .as_deref()
                                .is_none_or(|bound| Some(bound) == binding)
                    },
                )
    }

    pub fn current(&self, notice: &SignInNotice, binding: &str) -> bool {
        !self.moving
            && self
                .slots
                .get(&(notice.provider.clone(), notice.account.clone()))
                .is_some_and(|slot| {
                    slot.order == Some(notice.proof.order)
                        && slot.binding.as_deref().unwrap_or(binding) == notice.proof.binding
                })
    }
}

impl Channel {
    pub(in crate::plugins) fn sign_in_event(
        &self,
        notice: SignInNotice,
        binding: &str,
    ) -> std::result::Result<(), Failure> {
        if notice.binding() != binding
            || binding.is_empty()
            || notice.account.split('#').next() != Some(&notice.provider)
        {
            return Err(Failure::Protocol);
        }
        self.sign_in(notice);
        Ok(())
    }

    fn sign_in(&self, notice: SignInNotice) {
        if self.retired() || notice.said == SignIn::Kept {
            return;
        }
        let change = Change {
            provider: notice.provider.clone(),
            account: notice.account.clone(),
            binding: notice.proof.binding.clone(),
            said: Some(notice.said),
        };
        if self
            .notices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note(notice)
            && let Some(sender) = self.changes.get()
        {
            let _ = sender.send(change);
        }
    }
}

impl Snapshot {
    pub(in crate::plugins) fn take_sign_in(
        &self,
        matches: impl FnMut(&SignInNotice) -> bool,
    ) -> Vec<SignInNotice> {
        self.rpc.as_ref().map_or_else(Vec::new, |(channel, _)| {
            channel
                .notices
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(matches)
        })
    }

    pub(in crate::plugins) fn carry_lapses<'a>(
        &self,
        pending: &mut Vec<MovedLapse>,
        listed_binding: Option<impl FnMut(&MovedLapse) -> Option<&'a str>>,
        owner: impl FnMut(&SignInNotice, Option<&str>) -> Option<&'a str>,
    ) -> bool {
        let Some((channel, _)) = &self.rpc else {
            return false;
        };
        let mut notices = channel.notices.lock().unwrap_or_else(|e| e.into_inner());
        if channel.retired() || notices.moving {
            return false;
        }
        // Resolve carried evidence and freeze the queue under the same guard.
        notices.carry_for_move(pending, Instant::now(), listed_binding, owner);
        !channel.retired()
    }

    pub(in crate::plugins) fn accepts_moved_sign_in(
        &self,
        provider: &str,
        account: &Account,
    ) -> bool {
        self.rpc.as_ref().is_some_and(|(channel, _)| {
            !channel.retired()
                && channel
                    .notices
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .accepts_moved(provider, account)
        })
    }

    pub(in crate::plugins) fn retry_sign_in(&self, notice: &SignInNotice, binding: &str) {
        if let Some((channel, _)) = self.rpc.as_ref()
            && !channel.retired()
        {
            channel
                .notices
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .retry(notice, binding, Instant::now());
        }
    }

    pub(in crate::plugins) fn sign_in_current(&self, notice: &SignInNotice, binding: &str) -> bool {
        self.rpc.as_ref().is_some_and(|(channel, _)| {
            !channel.retired()
                && channel
                    .notices
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .current(notice, binding)
        })
    }

    pub fn note_sign_in(
        &self,
        provider: String,
        account: String,
        said: SignIn,
        proof: SignInProof,
    ) {
        let Some((channel, _)) = self.rpc.as_ref() else {
            return;
        };
        if proof.binding.is_empty() || account.split('#').next() != Some(&provider) {
            return;
        }
        channel.sign_in(SignInNotice {
            provider,
            account,
            said,
            proof,
        });
    }
}
