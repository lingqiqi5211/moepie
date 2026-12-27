use super::*;
use ring::hmac;
use std::collections::{HashMap, HashSet};

// Use ring's constant-time verification of fixed-size tags, even for custom
// values. The public domain separator is not a storage encryption key.
fn comparator() -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, b"gateway key comparison v1")
}

pub(super) fn find<'a>(records: &'a [Record], secret: &str) -> Option<&'a Record> {
    let key = comparator();
    let expected = hmac::sign(&key, secret.as_bytes());
    let mut found = None;
    for r in records {
        if hmac::verify(&key, r.secret.as_bytes(), expected.as_ref()).is_ok() {
            found = Some(r);
        }
    }
    found
}

pub(super) fn current(record: &Record, who: &Identity) -> bool {
    hmac::verify(&comparator(), record.secret.as_bytes(), who.digest.as_ref()).is_ok()
}

/// Short-lived negative filter for the remote failure bucket. Never grants
/// access. A hit or a change always needs a new check against the live file.
pub struct KeyHints {
    owner: Arc<AtomicU64>,
    revision: u64,
    tags: HashSet<[u8; 32]>,
}
impl KeyHints {
    fn new(store: &KeyStore, revision: u64, records: &[Record], now: Timestamp) -> Option<Self> {
        // Bound memory independently of the number of issued credentials.
        // If the store outgrows this optimization, still check every key.
        if records.len() > 65536 {
            return None;
        }
        // The store guarantees unique IDs. Index active roots once so a
        // large issued set does not rescan the file for each child.
        let issuers: HashMap<_, _> = records
            .iter()
            .map(|r| &r.key)
            .filter(|k| k.issuer.is_empty() && k.active(now))
            .map(|k| (k.id.as_str(), k))
            .collect();
        let key = comparator();
        let tags = records
            .iter()
            .filter(|r| {
                let k = &r.key;
                k.active(now)
                    && (k.issuer.is_empty()
                        || issuers.get(k.issuer.as_str()).is_some_and(|issuer| {
                            let parent = scope::held(issuer);
                            parent.is_empty()
                                || shared_models(&scope::held(k), &parent).next().is_some()
                        }))
            })
            .map(|r| fingerprint(&key, &r.secret))
            .collect();
        Some(Self {
            owner: store.edits.clone(),
            revision,
            tags,
        })
    }
    pub fn excludes(&self, store: &KeyStore, keys: &[String]) -> bool {
        self.might_match(store, keys) == Some(false)
    }
    /// None means the filter no longer describes this store revision.
    pub fn might_match(&self, store: &KeyStore, keys: &[String]) -> Option<bool> {
        if !Arc::ptr_eq(&self.owner, &store.edits)
            || self.revision != self.owner.load(Ordering::Acquire)
        {
            return None;
        }
        let key = comparator();
        Some(
            keys.iter()
                .any(|s| self.tags.contains(&fingerprint(&key, s))),
        )
    }
}
fn fingerprint(key: &hmac::Key, secret: &str) -> [u8; 32] {
    hmac::sign(key, secret.as_bytes())
        .as_ref()
        .try_into()
        .expect("SHA256 tag")
}

impl KeyStore {
    /// Resolve every credential slot from one revision. Only a genuinely
    /// absent store behaves like an empty store for local placeholders.
    pub fn check_request(
        &self,
        keys: &[String],
        now: Timestamp,
        collect_hints: bool,
    ) -> (Result<Option<Identity>, Denied>, Option<KeyHints>) {
        let revision = self.edits.load(Ordering::Acquire);
        let records = match self.read() {
            Ok(records) => records,
            Err(Error::Missing) => vec![],
            Err(_) => return (Err(Denied::Unreadable), None),
        };
        let mut denied = None;
        for secret in keys {
            if let Some(record) = find(&records, secret) {
                match identity(record, &records, now) {
                    Ok(who) => return (Ok(Some(who)), None),
                    Err(e) => denied = Some(e),
                }
            } else if secret.starts_with(MANAGED) {
                denied = Some(Denied::Unknown);
            }
        }
        let hints = if collect_hints {
            KeyHints::new(self, revision, &records, now)
        } else {
            None
        };
        (denied.map_or(Ok(None), Err), hints)
    }

    /// Unknown, refused and unreadable are distinct so an unavailable file or
    /// a known revoked credential never turns into a keyless local request.
    pub fn check(&self, secret: &str, now: Timestamp) -> Result<Identity, Denied> {
        let records = self.read().map_err(|_| Denied::Unreadable)?;
        let record = find(&records, secret).ok_or(Denied::Unknown)?;
        identity(record, &records, now)
    }

    pub fn named(&self, secret: &str) -> Result<bool, Error> {
        Ok(secret.starts_with(MANAGED)
            || (!secret.is_empty() && find(&self.read()?, secret).is_some()))
    }

    /// Checks connection liveness only. Use `refresh` to authorize a new turn.
    pub fn still_valid(&self, who: &Identity, now: Timestamp) -> bool {
        self.refresh(who, now).is_ok()
    }

    pub fn refresh(&self, who: &Identity, now: Timestamp) -> Result<Identity, Denied> {
        let records = self.read().map_err(|_| Denied::Unreadable)?;
        let record = records
            .iter()
            .find(|r| r.key.id == who.key_id)
            .ok_or(Denied::Unknown)?;
        if !current(record, who) {
            return Err(Denied::Unknown);
        }
        let mut fresh = identity(record, &records, now)?;
        fresh.read_only |= who.read_only;
        fresh.browser |= who.browser;
        if fresh.read_only || fresh.browser {
            fresh.issues = false;
            fresh.default = false;
        }
        Ok(fresh)
    }

    pub fn on(&self, id: &str, now: Timestamp) -> bool {
        self.read().is_ok_and(|records| {
            records
                .iter()
                .any(|r| r.key.id == id && identity(r, &records, now).is_ok())
        })
    }

    pub fn sharing(&self, enabled: bool, now: Timestamp) -> Result<Option<Credential>, Error> {
        if !enabled {
            return Ok(None);
        }
        let records = self.read()?;
        Ok(records
            .iter()
            .find(|r| r.key.lan && identity(r, &records, now).is_ok())
            .map(Record::credential))
    }
}

impl Key {
    pub(super) fn active(&self, now: Timestamp) -> bool {
        !self.off && self.expires.is_none_or(|t| now < t)
    }
}

impl Identity {
    pub fn limited(&self) -> bool {
        !self.limits.as_slice().is_empty()
            || self
                .issuer
                .as_ref()
                .is_some_and(|p| !p.limits.as_slice().is_empty())
    }
}

fn shared_models<'a>(
    child: &'a [String],
    parent: &'a [String],
) -> impl Iterator<Item = &'a String> {
    child
        .iter()
        .filter(move |m| scope::allowed(parent, m))
        .chain(parent.iter().filter(move |m| scope::allowed(child, m)))
}

fn identity(record: &Record, records: &[Record], now: Timestamp) -> Result<Identity, Denied> {
    let k = &record.key;
    if k.off {
        return Err(Denied::Refused("gateway key disabled".into()));
    }
    if let Some(end) = k.expires.filter(|end| now >= *end) {
        return Err(Denied::Refused(format!("gateway key expired at {end}")));
    }
    let mut who = Identity {
        key_id: k.id.clone(),
        key_name: k.name.clone(),
        limits: k.limits.clone(),
        models: scope::held(k),
        accounts: k.accounts.clone(),
        blocked_providers: vec![],
        expires: k.expires,
        issues: k.issues && k.issuer.is_empty() && !k.browser && !k.read_only,
        quotas: k.quotas,
        browser: k.browser,
        read_only: k.read_only,
        default: k.lan && !k.read_only,
        issuer: None,
        digest: hmac::sign(&comparator(), record.secret.as_bytes()),
    };
    if k.issuer.is_empty() {
        return Ok(who);
    }
    // Turning off permission to issue more keys does not revoke existing ones.
    let p = records
        .iter()
        .map(|r| &r.key)
        .find(|p| p.id == k.issuer && p.issuer.is_empty() && p.active(now))
        .ok_or_else(|| Denied::Refused("issuer unavailable".into()))?;
    let parent = scope::held(p);
    if !parent.is_empty() {
        let mut seen = HashSet::new();
        who.models = shared_models(&who.models, &parent)
            .filter(|m| seen.insert(m.to_lowercase()))
            .cloned()
            .collect();
        if who.models.is_empty() {
            return Err(Denied::Refused(
                "issuer permits none of these models".into(),
            ));
        }
    }
    fold_accounts(&mut who, &p.accounts);
    who.browser |= p.browser;
    who.read_only |= p.read_only;
    who.quotas &= p.quotas;
    who.expires = who.expires.into_iter().chain(p.expires).min();
    who.issuer = Some(Issuer {
        key_id: p.id.clone(),
        key_name: p.name.clone(),
        limits: p.limits.clone(),
    });
    Ok(who)
}

// For each provider independently: absent means any account, while present
// on both sides with no common ID means no account, including anonymous.
fn fold_accounts(who: &mut Identity, parent: &[String]) {
    if parent.is_empty() {
        return;
    }
    let provider = |s: &String| s.split_once('/').unwrap_or_default().0.to_lowercase();
    let child_providers: HashSet<_> = who.accounts.iter().map(provider).collect();
    let parent_providers: HashSet<_> = parent.iter().map(provider).collect();
    let allowed: HashSet<_> = parent.iter().map(|a| a.to_lowercase()).collect();
    who.accounts.retain(|a| {
        !parent_providers.contains(&provider(a)) || allowed.contains(&a.to_lowercase())
    });
    let remaining: HashSet<_> = who.accounts.iter().map(provider).collect();
    who.blocked_providers = child_providers
        .intersection(&parent_providers)
        .filter(|p| !remaining.contains(*p))
        .cloned()
        .collect();
    who.blocked_providers.sort();
    who.accounts.extend(
        parent
            .iter()
            .filter(|a| !child_providers.contains(&provider(a)))
            .cloned(),
    );
}
