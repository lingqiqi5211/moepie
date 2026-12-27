use super::*;
use crate::{
    access::{Key, Record},
    budget::{Limit, Limits},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Legacy {
    id: String,
    name: String,
    secret: String,
    off: bool,
    lan: bool,
    browser: bool,
    read_only: bool,
    issues: bool,
    quotas: bool,
    issuer: String,
    expires: Option<String>,
    models: Option<Vec<String>>,
    accounts: Option<Vec<String>>,
    limit: Option<Limit>,
    more_limits: Option<Vec<Limit>>,
    #[serde(rename = "masked")]
    _masked: Option<String>,
}

impl Legacy {
    fn record(self, links: &Links, sharing_id: &str) -> Option<Record> {
        let expires = match self.expires.as_deref() {
            None | Some("0001-01-01T00:00:00Z") => None,
            Some(text) => Some(text.parse().ok()?),
        };
        let caps: Vec<_> = self
            .limit
            .into_iter()
            .chain(self.more_limits.unwrap_or_default())
            .collect();
        let limits = Limits::new(caps.iter().copied()).ok()?;
        // The store rounds costs. Never round a positive cap up or down to zero.
        if caps
            .iter()
            .filter(|c| c.tokens > 0 || c.cost > 0.)
            .map(|c| c.cost)
            .ne(limits.as_slice().iter().map(|c| c.cost))
        {
            return None;
        }
        let mut accounts = self.accounts.unwrap_or_default();
        for account in &mut accounts {
            let (provider, id) = account.split_once('/')?;
            if let Some(new_id) = links
                .get(&provider.to_lowercase())
                .and_then(|map| map.get(&id.to_lowercase()))
            {
                *account = format!("{provider}/{new_id}");
            }
        }
        let key = Key {
            lan: !self.read_only && (self.lan || self.id == sharing_id),
            id: self.id,
            name: if self.name.trim().is_empty() {
                "Imported".into()
            } else {
                self.name.trim().into()
            },
            off: self.off,
            browser: self.browser,
            read_only: self.read_only,
            issues: self.issues && !self.read_only,
            quotas: self.quotas,
            issuer: self.issuer,
            expires,
            models: self.models.unwrap_or_default(),
            accounts,
            limits,
            masked: String::new(),
        };
        let record = Record {
            key,
            secret: self.secret,
        };
        KeyStore::valid_import(&record).then_some(record)
    }
}

// Count conflicts before selecting any credentials. Keeping even the first
// active could grant a child's permissions to another issuer with the same ID.
#[derive(Default)]
struct Seen {
    ids: HashSet<String>,
    repeated: HashSet<String>,
    secrets: HashSet<String>,
    conflicts: HashSet<String>,
    sharing: usize,
    marked: bool,
}
struct Item<'a> {
    raw: &'a RawValue,
    secrets: Vec<String>,
    record: Option<Record>,
}
// A JSON object map would collapse repeated fields. Go can keep the first
// string if a later occurrence is null. Read each field independently so an
// invalid number in another field cannot hide a credential either.
struct Fields;
impl<'de> serde::de::Visitor<'de> for Fields {
    type Value = Vec<(String, serde_json::Value)>;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a caller record")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(
        self,
        mut map: A,
    ) -> std::result::Result<Self::Value, A::Error> {
        let mut fields = vec![];
        while let Some((name, raw)) = map.next_entry::<String, &RawValue>()? {
            fields.push((name, serde_json::from_str(raw.get()).unwrap_or_default()));
        }
        Ok(fields)
    }
}
impl Seen {
    fn read<'a>(&mut self, raw: &'a RawValue, links: &Links, sharing_id: &str) -> Item<'a> {
        use serde::Deserializer;
        let fields = serde_json::Deserializer::from_str(raw.get())
            .deserialize_map(Fields)
            .unwrap_or_default();
        // The old Go reader also accepted case variants. Even when the
        // strict decoder rejects a record, reserve every possible identity
        // and credential so none can silently turn into a local placeholder.
        let mut secrets = Vec::new();
        let mut sharing = false;
        for (name, v) in fields {
            if name.eq_ignore_ascii_case("lan") {
                sharing |= v == true;
            }
            let Some(text) = v.as_str() else { continue };
            if name.eq_ignore_ascii_case("id") {
                sharing |= !sharing_id.is_empty() && text == sharing_id;
                if !self.ids.insert(text.into()) {
                    self.repeated.insert(text.into());
                }
            } else if name.eq_ignore_ascii_case("secret") {
                secrets.push(text.to_owned());
                if !self.secrets.insert(text.into()) {
                    self.conflicts.insert(text.into());
                }
            }
        }
        let record = serde_json::from_str::<Legacy>(raw.get())
            .ok()
            .and_then(|key| key.record(links, sharing_id));
        // A stripped read-only marker still rules out the settings mirror,
        // but cannot compete with a key that can actually serve the LAN.
        self.marked |= sharing;
        self.sharing += usize::from(sharing && !record.as_ref().is_some_and(|r| r.key.read_only));
        Item {
            raw,
            record,
            secrets,
        }
    }
    fn unique(&self, record: &Record) -> bool {
        !self.repeated.contains(&record.key.id)
            && !self.conflicts.contains(&record.secret)
            && (!record.key.lan || self.sharing == 1)
    }
    fn deny(&mut self, index: usize, secret: String) -> Option<Record> {
        // Keep custom keys known so they cannot become keyless local requests.
        let mut id = format!("disabled-{index}");
        while !self.ids.insert(id.clone()) {
            id.push('-');
        }
        Legacy {
            id,
            secret,
            off: true,
            name: "Invalid import".into(),
            expires: None,
            ..Default::default()
        }
        .record(&Links::new(), "")
    }
}

fn sharing(old: &Settings, seen: &Seen) -> Option<Record> {
    let secret = old.lan_key.as_str();
    if seen.marked
        || !old.lan_key_id.is_empty()
        || !old.gateway.lan
        || secret.is_empty()
        || secret.starts_with("sk-magpie-revoked-")
    {
        return None;
    }
    let digest = format!("{:x}", Sha256::digest(secret.as_bytes()));
    let id = format!("lan-{}", &digest[..24]);
    if seen.ids.contains(&id) || seen.secrets.contains(secret) {
        return None;
    }
    Legacy {
        id,
        secret: secret.into(),
        name: "Magpie".into(),
        lan: true,
        ..Default::default()
    }
    .record(&Links::new(), "")
}

pub(super) fn convert(
    source: &Path,
    old: &Settings,
    links: &Links,
    out: &mut Output,
) -> Result<()> {
    let raw: Option<Vec<Box<RawValue>>> =
        provider::read(source, "caller-keys.json", &mut out.notes)?;
    let id = &old.lan_key_id;
    let mut seen = Seen::default();
    let items: Vec<_> = raw
        .iter()
        .flatten()
        .map(|v| seen.read(v, links, id))
        .collect();
    // Go unmarshals null into an empty Key without an error. Any other
    // undecodable row makes the legacy store ineligible for LAN fallback.
    let fallback = if items
        .iter()
        .all(|item| item.record.is_some() || item.raw.get() == "null")
    {
        sharing(old, &seen)
    } else {
        None
    };
    let mut records = vec![];
    for (i, item) in items.into_iter().enumerate() {
        if let Some(record) = item.record.filter(|r| seen.unique(r)) {
            records.push(record);
        } else {
            out.isolate(
                "caller",
                i,
                item.raw,
                "ambiguous key, invalid or unknown restriction",
            );
            if item.secrets.is_empty() {
                out.notes.push(format!(
                    "caller #{i}: cannot store disabled key (missing or non-string secret)."
                ));
            }
            for secret in item.secrets {
                if !seen.secrets.remove(&secret) {
                    continue; // Already reserved by another occurrence.
                }
                if let Some(disabled) = seen.deny(i, secret) {
                    records.push(disabled);
                } else {
                    out.notes.push(format!("caller #{i}: cannot store disabled key (empty secret or bytes outside printable non-space ASCII)."));
                }
            }
        }
    }
    records.extend(fallback);
    rules::convert(source, &records, out)?;
    out.notes.push(format!(
        "Gateway keys: {} records. Caller and issuer usage IDs retained for valid keys.",
        records.len()
    ));
    out.files.insert(
        access::FILE_NAME.into(),
        KeyStore::import_bytes(records).map_err(|_| Error::Config("caller-keys.json"))?,
    );
    Ok(())
}
