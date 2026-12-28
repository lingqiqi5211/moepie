//! Project immutable facts only. No IO or credential copies in pinned frames.
use super::*;
use crate::{
    accounts::Lapse,
    logins::{Observed, Workspace},
};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

#[derive(Clone, PartialEq, Eq)]
pub struct Observation {
    pub observed: Observed,
    pub access_only: bool,
}

#[derive(PartialEq, Eq)]
struct Seat {
    seat: String,
    user: String,
    plan: String,
    primary: bool,
    gone: bool,
    mark: String,
    observed: Observed,
}
#[derive(Default, PartialEq, Eq)]
pub struct View {
    seats: Vec<Seat>,
    unknown: bool,
    bookmarks: bool,
}
impl View {
    pub fn present(&self) -> bool {
        self.bookmarks || !self.seats.is_empty()
    }
    pub(super) fn capture(input: &Capture) -> Self {
        let mut view = Self::default();
        for (i, entry) in input.entries.iter().enumerate() {
            view.unknown |= !entry.writable();
            let auth = match entry.auth() {
                Ok(Some(a)) => a,
                Ok(None) => {
                    view.unknown |= i == 0 && entry.bytes.is_some();
                    continue;
                }
                Err(_) => {
                    view.unknown = true;
                    continue;
                }
            };
            let mark = auth.hash();
            if view.seats.iter().any(|s| s.seat == auth.seat) || input.was_removed(i, &mark) {
                continue;
            }
            let gone = input.gone.get(&entry.path) == Some(&mark);
            let Ok(observed) = auth.observed() else {
                view.unknown = true;
                continue;
            };
            view.seats.push(Seat {
                seat: auth.seat,
                user: auth.user,
                plan: auth.plan,
                primary: i == 0,
                gone,
                mark,
                observed,
            });
        }
        view
    }
}
impl Codex {
    pub fn discover(&self, root: &Path, now: Timestamp) -> Option<Arc<View>> {
        Self::allowed(root).ok()?;
        let bookmarks = storage::Bookmarks::load(root);
        let mut view = match self.capture_homes(root, &bookmarks, now, false) {
            Ok(data) => View::capture(&data),
            Err(_) => View {
                unknown: true,
                ..View::default()
            },
        };
        view.bookmarks = bookmarks.present;
        Some(Arc::new(view))
    }
}
pub(crate) fn local_id(seat: &str) -> String {
    let digest = Sha256::digest(format!("codex seat\n{seat}"));
    format!(
        "{:016x}",
        u64::from_be_bytes(digest[..8].try_into().unwrap())
    )
}
fn named<'a>(seat: String, user: &'a str, hidden: bool) -> Workspace<'a> {
    Workspace { seat, user, hidden }
}
impl View {
    pub(crate) fn can_add_from(&self, target: &SavedLogin, seat: &str) -> bool {
        !target.hidden
            && Record::read(target)
                .and_then(|record| record.auth())
                .is_ok()
            && !self.seats.iter().any(|local| local.seat == seat)
    }

    // Reserve unsaved seats in primary-first directory order, the same order
    // used by discovery. The next explicit login can arrive in any order.
    fn names(&self, saved: &[SavedLogin]) -> Result<Vec<(&Seat, String)>, Error> {
        let mut names: Vec<(&Seat, String)> = Vec::new();
        let existing = saved
            .iter()
            .map(|r| Ok(named(saved_seat(r)?, &r.login.user, r.hidden)))
            .collect::<Result<Vec<_>, Error>>()?;
        for local in &self.seats {
            if existing.iter().any(|r| r.seat == local.seat) {
                continue;
            }
            let mut taken = existing
                .iter()
                .map(|r| named(r.seat.clone(), r.user, r.hidden))
                .collect::<Vec<_>>();
            taken.extend(names.iter().map(|(s, u)| named(s.seat.clone(), u, false)));
            let user = naming(&taken, &local.seat, &local.user)?;
            names.push((local, user));
        }
        Ok(names)
    }
    pub(crate) fn name(
        &self,
        saved: &[SavedLogin],
        seat: &str,
        user: &str,
    ) -> Result<String, Error> {
        let added = self.names(saved)?;
        let mut taken = saved
            .iter()
            .map(|r| Ok(named(saved_seat(r)?, &r.login.user, r.hidden)))
            .collect::<Result<Vec<_>, Error>>()?;
        taken.extend(added.iter().map(|(s, u)| named(s.seat.clone(), u, false)));
        naming(&taken, seat, user)
    }
}
impl Source for View {
    fn agent(&self) -> &str {
        ID
    }
    fn provider(&self) -> &str {
        ID
    }
    fn codex_credentials(&self, saved: &[SavedLogin]) -> HashMap<AccountKey, Observation> {
        let mut credentials = HashMap::new();
        for local in &self.seats {
            let key = AccountKey {
                provider: ID.into(),
                id: local_id(&local.seat),
            };
            credentials.insert(
                key,
                Observation {
                    observed: local.observed.clone(),
                    access_only: false,
                },
            );
        }
        for row in saved.iter().filter(|row| !row.hidden) {
            let Ok(record) = Record::read(row) else {
                continue;
            };
            let Ok(auth) = record.auth() else { continue };
            let observed = match self.seats.iter().find(|seat| seat.seat == auth.seat) {
                Some(local) => local.observed.clone(),
                None => match auth.observed() {
                    Ok(observed) => observed,
                    Err(_) => continue,
                },
            };
            credentials.insert(
                row.login.key.clone(),
                Observation {
                    observed,
                    access_only: record.access_only.unwrap_or(false),
                },
            );
        }
        credentials
    }
    fn logins(&self, saved: &[SavedLogin], now: Timestamp) -> Result<Vec<Login>, AccountError> {
        let mut rows = Vec::new();
        let mut known = HashSet::new();
        for row in saved {
            let data = Record::read(row).map_err(|_| AccountError::InvalidData)?;
            let Ok(auth) = data.auth() else { continue };
            if !known.insert(auth.seat.clone()) || row.hidden {
                continue;
            }
            let local = self.seats.iter().find(|s| s.seat == auth.seat);
            let mut login = row.login.clone();
            let only = data.access_only.unwrap_or(false);
            login.active = local.is_some_and(|s| s.primary);
            login.own = local.is_some();
            login.switchable = !self.unknown
                && local.is_none()
                && !only
                && auth.refresh().is_some()
                && login.lapsed.is_none()
                && !data.held.unwrap_or(false);
            if only {
                login.expires = auth.expires;
            }
            if local.is_some_and(|s| s.gone)
                || only && auth.expires.is_some_and(|at| at <= now)
                || data.refused.is_some_and(|r| !r.is_empty())
            {
                login.lapsed = Some(Lapse::new("Sign in again")?);
            }
            rows.push(login);
        }
        for (local, user) in self.names(saved).map_err(|_| AccountError::Conflict)? {
            rows.push(Login {
                key: AccountKey {
                    provider: ID.into(),
                    id: local_id(&local.seat),
                },
                agent: ID.into(),
                user,
                plan: local.plan.clone(),
                seen: None,
                active: local.primary,
                first: false,
                on: !local.primary,
                paused: false,
                off_until: None,
                own: true,
                switchable: false,
                returns: false,
                lapsed: local
                    .gone
                    .then(|| Lapse::new("Sign in again"))
                    .transpose()?,
                expires: None,
                listed: None,
            });
        }
        Ok(rows)
    }
}
