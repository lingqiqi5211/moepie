//! Project immutable facts only. No IO or credential copies in pinned frames.
use super::*;
use crate::{accounts::Lapse, logins::Workspace};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(PartialEq, Eq)]
struct Seat {
    seat: String,
    user: String,
    plan: String,
    primary: bool,
    gone: bool,
    mark: String,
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
    fn capture(input: &Capture) -> Self {
        let mut view = Self::default();
        for (i, entry) in input.entries.iter().enumerate() {
            view.unknown |= !entry.writable();
            let auth = match entry.auth() {
                Ok(Some(a)) => a,
                Ok(None) => continue,
                Err(_) => {
                    view.unknown = true;
                    continue;
                }
            };
            let mark = auth.hash();
            if view.seats.iter().any(|s| s.seat == auth.seat)
                || i != 0 && input.removed.get(&entry.path) == Some(&mark)
            {
                continue;
            }
            let gone = input.gone.get(&entry.path) == Some(&mark);
            view.seats.push(Seat {
                seat: auth.seat,
                user: auth.user,
                plan: auth.plan,
                primary: i == 0,
                gone,
                mark,
            });
        }
        view
    }
}
impl Codex {
    pub fn discover(&self, root: &Path, now: Timestamp) -> Option<Arc<View>> {
        Self::allowed(root).ok()?;
        let mut view = match self.capture(root, now, false) {
            Ok(data) => View::capture(&data),
            Err(_) => View {
                unknown: true,
                ..View::default()
            },
        };
        let disk = super::super::disk::Disk::new(root, Arc::new(crate::clock::SystemClock));
        if let Ok(file) = disk.load() {
            view.bookmarks = file
                .rows
                .0
                .iter()
                .filter(|r| r.agent() == ID && r.visible())
                .filter_map(|r| r.saved(ID).ok())
                .any(|r| Record::read(&r).and_then(|r| r.auth()).is_ok());
        }
        Some(Arc::new(view))
    }
}
pub(super) fn local_id(seat: &str) -> String {
    let digest = Sha256::digest(format!("codex seat\n{seat}"));
    format!(
        "{:016x}",
        u64::from_be_bytes(digest[..8].try_into().unwrap())
    )
}
fn named<'a>(seat: String, user: &'a str, hidden: bool) -> Workspace<'a> {
    Workspace { seat, user, hidden }
}
pub(super) fn name(rows: &[SavedLogin], seat: &str, user: &str) -> Result<String, Error> {
    let taken = rows
        .iter()
        .map(|r| Ok(named(saved_seat(r)?, &r.login.user, r.hidden)))
        .collect::<Result<Vec<_>, Error>>()?;
    naming(&taken, seat, user)
}
impl Source for View {
    fn agent(&self) -> &str {
        ID
    }
    fn provider(&self) -> &str {
        ID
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
        let mut added: Vec<(&Seat, String)> = Vec::new();
        for local in &self.seats {
            if !known.insert(local.seat.clone()) {
                continue;
            }
            let base = name(saved, &local.seat, &local.user).map_err(|_| AccountError::Conflict)?;
            let mut taken = saved
                .iter()
                .map(|r| named(String::new(), &r.login.user, r.hidden))
                .collect::<Vec<_>>();
            taken.extend(added.iter().map(|(s, u)| named(s.seat.clone(), u, false)));
            let user = naming(&taken, &local.seat, &base).map_err(|_| AccountError::Conflict)?;
            added.push((local, user.clone()));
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
