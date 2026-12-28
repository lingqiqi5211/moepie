use super::{
    AccountKey, Claude, Error, Hold, SavedLogin,
    identity::{self, identity, record, version},
    location::Snapshot,
    locks::{self, Gate, Locks},
    runs::older,
};
use serde_json::Value;

pub struct Activation {
    host: Claude,
    original: Snapshot,
    other_saved: bool,
}

impl Claude {
    pub async fn prepare_activation(&self) -> Result<Activation, Error> {
        let other_saved = self.rows()?.iter().any(|r| !r.hidden);
        let original = self.home.snapshot().await?;
        original.current()?;
        Ok(Activation {
            host: self.clone(),
            original,
            other_saved,
        })
    }

    pub async fn switch(&self, key: &AccountKey) -> Result<(), Error> {
        let row = self.visible(key)?;
        let home_gate = locks::gate(&self.home.dir).await?;
        let before = self.home.snapshot().await?.current()?;
        self.handover(row, Expected::Owner(before), &home_gate)
            .await
    }

    // Never sign Claude Code out. Pick in saved order within each tier, then
    // bind the switch to the owner observed before the removal began.
    pub(super) async fn switch_before_removal(
        &self,
        owner: &str,
        home_gate: &Gate,
    ) -> Result<Option<String>, Error> {
        let current = self.home.snapshot().await?.current()?;
        home_gate.check()?;
        if current.as_ref().map(identity).transpose()?.as_deref() != Some(owner) {
            return Ok(None);
        }
        let mut candidates = Vec::new();
        for row in self.rows()?.into_iter().filter(|r| !r.hidden) {
            let data = record(&row)?;
            if data["auth"].get("setupToken").is_some() || data["held"] == true {
                continue;
            }
            let Ok(id) = identity(&data) else { continue };
            if id == owner {
                continue;
            }
            let priority = if identity::lapsed(&data) {
                2
            } else if row.login.on && !row.login.paused {
                0
            } else {
                1
            };
            candidates.push((priority, id, row));
        }
        let (_, id, next) = candidates
            .into_iter()
            .min_by_key(|(priority, _, _)| *priority)
            .ok_or(Error::Unavailable)?;
        self.handover(next, Expected::Owner(current), home_gate)
            .await?;
        Ok(Some(id))
    }

    async fn handover(
        &self,
        row: SavedLogin,
        expected: Expected,
        home_gate: &Gate,
    ) -> Result<(), Error> {
        let data = record(&row)?;
        if data["auth"].get("setupToken").is_some() {
            return Err(Error::Unavailable);
        }
        let dir = self.directory(&row)?;
        let gate = locks::gate(&dir.dir).await?;
        let _ = self.handed_over.send(row.login.key.clone());
        gate.drain().await?;
        home_gate.drain().await?;
        let fresh = self.visible(&row.login.key)?;
        if fresh.login.user != row.login.user || identity(&record(&fresh)?)? != identity(&data)? {
            return Err(Error::Conflict);
        }
        let staged = dir.snapshot().await?;
        gate.check()?;
        let fresh = if matches!(expected, Expected::Exact(_)) {
            fresh
        } else {
            self.sync_snapshot(&fresh, staged.clone(), false)?.0
        };
        let target = record(&fresh)?;
        let owner = identity(&target)?;
        if identity::lapsed(&target) {
            return Err(Error::Unavailable);
        }
        home_gate.check()?;
        let locks = Locks::acquire(&self.home.dir, &self.home.profile, self.clock.clone()).await?;
        let snapshot = self.home.snapshot().await?;
        home_gate.check()?;
        gate.check()?;
        locks.check()?;
        let current = snapshot.current()?;
        expected.verify(&snapshot, current.as_ref())?;
        let kept = self.save_outgoing(&expected, current, &target, home_gate, &locks)?;
        if kept {
            drop(locks);
            self.sync_proxy(Some((&owner, &fresh.login.user)), home_gate)
                .await;
            return Ok(());
        }
        let latest = record(&self.visible(&row.login.key)?)?;
        if version(&latest["auth"])? != version(&target["auth"])?
            || identity(&latest)? != identity(&target)?
            || identity::lapsed(&latest)
        {
            return Err(Error::Conflict);
        }
        self.home
            .install(&snapshot, &latest, (&locks, home_gate))
            .await?;
        home_gate.check()?;
        let noted = self.note_home(Some((&row.login.key, &version(&latest["auth"])?)), false);
        drop(locks);
        self.invalidate(&row.login.key);
        self.sync_proxy(Some((&owner, &fresh.login.user)), home_gate)
            .await;
        let cleared = async {
            home_gate.check()?;
            if dir.snapshot().await? != staged {
                return Err(Error::Conflict);
            }
            home_gate.check()?;
            dir.clear_admitted(&gate).await
        }
        .await;
        noted.and(cleared)
    }

    fn save_outgoing(
        &self,
        expected: &Expected,
        current: Option<Value>,
        target: &Value,
        gate: &Gate,
        locks: &Locks,
    ) -> Result<bool, Error> {
        gate.check()?;
        locks.check()?;
        if let Some(old) = current {
            let same = identity(&old)? == identity(target)?;
            if !same || matches!(expected, Expected::Owner(_)) {
                let keep_current = same && !older(&old["auth"], &target["auth"]);
                let hold = if keep_current {
                    Hold::Current
                } else {
                    Hold::Release
                };
                let rows = self.rows()?;
                gate.check()?;
                locks.check()?;
                self.keep(&rows, old, hold)?;
                return Ok(keep_current);
            }
        }
        self.note_home(None, false)?;
        Ok(false)
    }
}

enum Expected {
    Exact(Snapshot),
    Owner(Option<Value>),
}

impl Expected {
    fn verify(&self, snapshot: &Snapshot, current: Option<&Value>) -> Result<(), Error> {
        match self {
            Self::Exact(old) if old == snapshot => Ok(()),
            Self::Owner(old)
                if old.as_ref().map(identity).transpose()?
                    == current.map(identity).transpose()? =>
            {
                Ok(())
            }
            _ => Err(Error::Conflict),
        }
    }
}

impl Activation {
    pub async fn activate(self, key: &AccountKey) -> Result<(), Error> {
        let row = self.host.visible(key)?;
        let target = record(&row)?;
        let current = self.original.current()?;
        if target["auth"].get("setupToken").is_some()
            || match current {
                None => self.other_saved,
                Some(ref data) => identity(data)? != identity(&target)?,
            }
        {
            return Ok(());
        }
        let home_gate = locks::gate(&self.host.home.dir).await?;
        self.host
            .handover(row, Expected::Exact(self.original), &home_gate)
            .await
    }
}
