use super::*;
use crate::budget::Period;
use std::{collections::HashSet, time::Duration};

pub const MIN_TTL: Duration = Duration::from_secs(60);
pub const MAX_TTL: Duration = Duration::from_secs(30 * 86400);
const GRACE: Duration = Duration::from_secs(3600);

#[derive(Default)]
pub struct Issue {
    pub name: String,
    pub ttl: Duration,
    pub models: Vec<String>,
    pub accounts: Accounts,
    pub tokens: i64,
    pub cost: f64,
}

impl KeyStore {
    /// None means a trusted owner. A remote caller must supply the identity
    /// returned by check. Revalidate it under the write lock, including rotation.
    pub fn issue(
        &self,
        by: Option<&Identity>,
        input: Issue,
        now: Timestamp,
    ) -> Result<Credential, Error> {
        if !(MIN_TTL..=MAX_TTL).contains(&input.ttl) {
            return Err(Error::Invalid("lifetime"));
        }
        let mut expires = now
            .checked_add(input.ttl)
            .map_err(|_| Error::Invalid("expiry"))?;
        let label = if input.name.trim().is_empty() {
            crate::clock::TimeZone::system()
                .to_datetime(now)
                .strftime("Issued %Y-%m-%d %H:%M")
                .to_string()
        } else {
            input.name
        };
        let mut r = Record::new(&label, NewKey::Generated)?;
        r.key.models = scope::clean(&input.models)?;
        r.key.accounts = input.accounts.0;
        self.insert(|records| {
            prune(records, now);
            if let Some(who) = by {
                let issuer = issuer(records, who, now)?;
                let bound = scope::held(issuer);
                if !r.key.models.iter().all(|m| scope::allowed(&bound, m))
                    || !r.key.accounts.iter().all(|a| {
                        a.split_once('/')
                            .is_some_and(|(p, id)| scope::account(&issuer.accounts, p, id))
                    })
                {
                    return Err(Error::Forbidden);
                }
                r.key.issuer.clone_from(&issuer.id);
                if let Some(end) = issuer.expires {
                    expires = expires.min(end);
                }
            }
            r.key.expires = Some(expires);
            if input.tokens != 0 || input.cost != 0.0 {
                let elapsed = expires.as_nanosecond() - now.as_nanosecond();
                let hours = 1 + (elapsed - 1) / 3_600_000_000_000;
                let cap = Limit {
                    period: Period::Hours,
                    hours: hours as u16,
                    tokens: input.tokens,
                    cost: input.cost,
                    ..Limit::default()
                };
                r.key
                    .limits
                    .set(0, cap, now)
                    .map_err(|_| Error::Invalid("lifetime limit"))?;
            }
            let result = r.credential();
            records.push(r);
            Ok(result)
        })
    }

    pub fn issued_by(&self, by: Option<&Identity>, now: Timestamp) -> Result<Vec<Key>, Error> {
        let records = self.read()?;
        let owner = match by {
            Some(who) => issuer(&records, who, now)?.id.as_str(),
            None => "",
        };
        Ok(records
            .iter()
            .filter(|r| r.key.expires.is_some() && r.key.issuer == owner)
            .map(Record::listed)
            .collect())
    }

    pub fn revoke_issued(
        &self,
        id: &str,
        by: Option<&Identity>,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.change(None, |records| {
            let owner = by.map(|who| issuer(records, who, now)).transpose()?;
            let index = records
                .iter()
                .position(|r| {
                    r.key.id == id
                        && r.key.expires.is_some()
                        && owner.is_none_or(|p| p.id == r.key.issuer)
                })
                .ok_or(Error::NotFound)?;
            records.remove(index);
            Ok(())
        })
    }

    pub fn prune(&self, now: Timestamp) -> Result<usize, Error> {
        self.change(None, |records| Ok(prune(records, now)))
    }
}

fn issuer<'a>(records: &'a [Record], who: &Identity, now: Timestamp) -> Result<&'a Key, Error> {
    let r = records
        .iter()
        .find(|r| r.key.id == who.key_id)
        .ok_or(Error::Forbidden)?;
    if !r.key.active(now)
        || !r.key.issues
        || r.key.browser
        || r.key.read_only
        || who.read_only
        || who.browser
        || !r.key.issuer.is_empty()
        || !identity::current(r, who)
    {
        return Err(Error::Forbidden);
    }
    Ok(&r.key)
}

fn prune(records: &mut Vec<Record>, now: Timestamp) -> usize {
    let before = records.len();
    let ids: HashSet<_> = records.iter().map(|r| r.key.id.clone()).collect();
    records.retain(|r| {
        let k = &r.key;
        (k.issuer.is_empty() || ids.contains(&k.issuer))
            && k.expires.is_none_or(|end| {
                now.as_nanosecond() - end.as_nanosecond() < GRACE.as_nanos() as i128
            })
    });
    before - records.len()
}
