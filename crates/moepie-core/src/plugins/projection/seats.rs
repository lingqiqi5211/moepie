use super::*;
use crate::accounts::{Error, Login, SavedLogin};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

pub(super) struct Seats {
    pub index: usize,
    id: String,
    agent: String,
    publication: Arc<Published>,
    labels: Vec<String>,
    positions: OnceLock<HashMap<String, usize>>,
}

fn identity(agent: &str, slot: &str) -> String {
    let digest = Sha256::digest(format!("magpie plugin slot\n{agent}\n{slot}"));
    format!(
        "{:016x}",
        u64::from_be_bytes(digest[..8].try_into().unwrap())
    )
}

fn label(slot: &rpc::Account) -> String {
    if slot.account_id.trim().is_empty() || slot.account_id.contains(char::is_control) {
        return if slot.kind == "api" {
            "API key"
        } else {
            "Signed in"
        }
        .into();
    }
    slot.account_id.trim().to_owned()
}

fn labels(slots: &[rpc::Account]) -> Vec<String> {
    let mut labels: Vec<_> = slots.iter().map(label).collect();
    let mut names = HashMap::new();
    for label in &labels {
        *names.entry(label.to_lowercase()).or_insert(0usize) += 1;
    }
    for (slot, label) in slots.iter().zip(&mut labels) {
        if names[&label.to_lowercase()] > 1
            && let Some((_, suffix)) = slot.key.split_once('#')
        {
            label.push_str(&format!(" ({suffix})"));
        }
    }
    labels
}

impl Seats {
    pub fn new(id: &str, index: usize, publication: Arc<Published>) -> Self {
        let provider = &publication.providers[index];
        Self {
            id: id.into(),
            agent: format!("plugin:{}", provider.id),
            index,
            labels: labels(&provider.accounts),
            publication,
            positions: OnceLock::new(),
        }
    }
    pub fn valid(&self) -> bool {
        self.positions.get().is_some()
    }
    pub fn position(&self, id: &str) -> Option<usize> {
        self.positions.get()?.get(id).copied()
    }

    pub(super) fn by_email(&self, user: &str) -> Option<(usize, &rpc::Account)> {
        let email = user.trim();
        if !email.contains('@') || email.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return None;
        }
        // Count matches before checking eligibility. A hidden or disabled seat
        // with the same email still makes it unsafe to choose another seat.
        let mut matches = self.publication.providers[self.index]
            .accounts
            .iter()
            .enumerate()
            .filter(|(_, slot)| slot.account_id.trim().eq_ignore_ascii_case(email));
        let (index, slot) = matches.next()?;
        if matches.next().is_some()
            || slot.public
            || slot.binding.is_empty()
            || slot.account_id.contains(char::is_control)
        {
            return None;
        }
        Some((index, slot))
    }

    /// A sign-in can clear a saved lapse before the model hooks have returned.
    /// Keep the pin and preferences, but do not route the old binding again.
    pub(super) fn suspend_replaced(&self, rows: &mut [accounts::Account]) {
        let raw = &self.publication.providers[self.index];
        let Some((host, _)) = self.publication.serving(&raw.id) else {
            return;
        };
        let Some((channel, _)) = &host.rpc else {
            return;
        };
        let notices = channel.notices.lock().unwrap_or_else(|e| e.into_inner());
        for row in rows {
            if let Some(index) = self.position(&row.login.key.id)
                && notices.superseded(&raw.id, &raw.accounts[index])
            {
                row.login.on = false;
                row.login.listed = Some(Vec::new());
            }
        }
    }

    pub fn display(&self, login: &Login) -> Option<String> {
        let index = self.position(&login.key.id)?;
        let slot = &self.publication.providers[self.index].accounts[index];
        (!slot.seat.is_empty()).then(|| self.labels[index].clone())
    }

    pub(super) fn login(&self, index: usize) -> Login {
        let slot = &self.publication.providers[self.index].accounts[index];
        let (id, user) = if slot.seat.is_empty() {
            (identity(&self.agent, &slot.key), self.labels[index].clone())
        } else {
            (slot.seat.clone(), format!("seat-{}", slot.seat))
        };
        Login {
            key: AccountKey {
                provider: self.id.clone(),
                id,
            },
            agent: self.agent.clone(),
            user,
            plan: String::new(),
            seen: None,
            active: false,
            first: false,
            on: true,
            paused: false,
            off_until: None,
            own: false,
            switchable: false,
            returns: false,
            lapsed: None,
            expires: None,
            listed: slot.models.clone(),
        }
    }
}

#[derive(serde::Deserialize)]
struct SavedSeat {
    home: Option<String>,
    id: Option<String>,
    first: Option<bool>,
}

impl Source for Seats {
    fn provider(&self) -> &str {
        &self.id
    }
    fn agent(&self) -> &str {
        &self.agent
    }
    fn logins(&self, saved: &[SavedLogin], _: Timestamp) -> Result<Vec<Login>, Error> {
        // A malformed pool leaves positions unset and is marked unavailable
        // by the projection. A1 can still publish all other pools.
        Ok(self.project(saved).unwrap_or_default())
    }
}

impl Seats {
    pub fn public(
        &self,
        p: &ProviderSettings,
        now: Timestamp,
    ) -> Result<Vec<accounts::Account>, Error> {
        let row = &self.publication.providers[self.index];
        let [slot] = row.accounts.as_slice() else {
            return Ok(Vec::new());
        };
        if !slot.public
            || slot.kind != "api"
            || slot.key != row.id
            || slot.binding.is_empty()
            || !slot.seat.is_empty()
            || row.methods.is_empty()
            || !row.methods.iter().all(|m| m.kind == "api" && m.keyless)
        {
            return Ok(Vec::new());
        }
        let mut login = self.login(0);
        login.active = true;
        login.key.id = identity(&self.agent, "#public");
        self.positions
            .set(HashMap::from([(login.key.id.clone(), 0)]))
            .map_err(|_| Error::InvalidData)?;
        accounts::public_plugin_accounts(p, &[login], now)
    }

    fn project(&self, saved: &[SavedLogin]) -> Result<Vec<Login>, Error> {
        let p = &self.publication.providers[self.index];
        let mut keys = HashMap::new();
        for (index, slot) in p.accounts.iter().enumerate() {
            if slot.public
                || (!slot.seat.is_empty()
                    && (slot.seat.len() != 32
                        || !slot
                            .seat
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())))
                || slot.key.split('#').next() != Some(p.id.as_str())
                || keys.insert(&slot.key, index).is_some()
            {
                return Err(Error::InvalidData);
            }
        }
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        let mut positions = HashMap::new();
        let mut first = None;
        for saved in saved {
            let record: SavedSeat =
                serde_json::from_str(saved.record.get()).map_err(|_| Error::InvalidData)?;
            let Some(index) = record
                .home
                .as_ref()
                .and_then(|home| keys.get(home))
                .copied()
            else {
                continue;
            };
            let slot = &p.accounts[index];
            // A1 selects records by the raw agent. A reused home can only
            // carry its saved settings forward for the same nonce seat.
            if !slot.seat.is_empty() && record.id.as_deref() != Some(slot.seat.as_str()) {
                continue;
            }
            if !seen.insert(index) {
                return Err(Error::InvalidData);
            }
            if saved.hidden {
                continue;
            }
            let mut login = saved.login.clone();
            login.listed.clone_from(&slot.models);
            if record.first == Some(true) {
                first = Some(rows.len());
            }
            positions.insert(login.key.id.clone(), index);
            rows.push(login);
        }
        if let Some(first) = first {
            rows[..=first].rotate_right(1);
        }
        for index in 0..p.accounts.len() {
            if seen.contains(&index) {
                continue;
            }
            let login = self.login(index);
            positions.insert(login.key.id.clone(), index);
            rows.push(login);
        }
        let mut ids = HashSet::new();
        if positions.len() != rows.len()
            || rows.iter().any(|l| {
                l.key.id.is_empty()
                    || l.key.id.contains(['/', '@', '#'])
                    || l.key.id.contains(char::is_whitespace)
                    || l.key.id.contains(char::is_control)
                    || !ids.insert(l.key.id.to_lowercase())
                    || l.user.trim().is_empty()
            })
        {
            return Err(Error::InvalidData);
        }
        self.positions
            .set(positions)
            .map_err(|_| Error::InvalidData)?;
        Ok(rows)
    }
}
