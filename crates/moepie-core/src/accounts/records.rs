//! Preserve untouched records and nested values byte-for-byte, including numbers
//! outside the range of a JSON float. Only registered agents get stable IDs.
use super::*;
use serde::{Deserialize, Serialize};
use serde_json::value::to_raw_value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
};

type Fields = BTreeMap<String, Box<RawValue>>;

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Legacy {
    #[serde(deserialize_with = "nullable")]
    id: String,
    #[serde(deserialize_with = "nullable")]
    agent: String,
    #[serde(deserialize_with = "nullable")]
    user: String,
    #[serde(deserialize_with = "nullable")]
    order: i64,
    #[serde(deserialize_with = "nullable")]
    plan: String,
    #[serde(deserialize_with = "timestamp")]
    seen: Option<Timestamp>,
    #[serde(deserialize_with = "nullable")]
    on: bool,
    #[serde(deserialize_with = "nullable")]
    paused: bool,
    #[serde(deserialize_with = "nullable")]
    off_until: String,
    #[serde(deserialize_with = "nullable")]
    lapsed: String,
    #[serde(deserialize_with = "nullable")]
    hidden: String,
    // Validate legacy types even when only the adapter interprets them.
    #[serde(deserialize_with = "nullable")]
    access_sku: String,
    #[serde(deserialize_with = "nullable")]
    home: String,
    #[serde(deserialize_with = "nullable")]
    first: bool,
    #[serde(deserialize_with = "nullable")]
    project: String,
    #[serde(deserialize_with = "nullable")]
    agy_unified: String,
    #[serde(deserialize_with = "timestamp")]
    renewed: Option<Timestamp>,
    #[serde(deserialize_with = "nullable")]
    access_only: bool,
    #[serde(deserialize_with = "nullable")]
    refused: String,
    #[serde(deserialize_with = "nullable")]
    held: bool,
}

// Go's encoding/json leaves scalar fields at their zero value for null.
fn nullable<'de, T: Deserialize<'de> + Default, D: serde::Deserializer<'de>>(
    input: D,
) -> Result<T, D::Error> {
    Option::<T>::deserialize(input).map(Option::unwrap_or_default)
}

fn timestamp<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Option<Timestamp>, D::Error> {
    Option::<String>::deserialize(input)?
        .map(|s| {
            s.parse()
                .map_err(|_| serde::de::Error::custom("invalid time"))
        })
        .transpose()
}

pub(super) struct Row {
    pub(super) alias: Option<codex::legacy::Alias>,
    data: Legacy,
    raw: Box<RawValue>,
}

fn decode<T: serde::de::DeserializeOwned>(raw: &RawValue) -> Result<T, Error> {
    serde_json::from_str(raw.get()).map_err(|_| Error::InvalidData)
}

fn put(map: &mut Fields, key: &str, value: impl Serialize) -> Result<(), Error> {
    map.insert(
        key.into(),
        to_raw_value(&value).map_err(|_| Error::InvalidData)?,
    );
    Ok(())
}

impl Row {
    fn parse(raw: Box<RawValue>) -> Result<Self, Error> {
        let data = match raw.get().as_bytes().first() {
            Some(b'{') => decode(&raw)?,
            _ if raw.get() == "null" => Legacy::default(),
            _ => return Err(Error::InvalidData),
        };
        Ok(Self {
            data,
            raw,
            alias: None,
        })
    }

    pub(super) fn agent(&self) -> &str {
        &self.data.agent
    }

    pub(super) fn user(&self) -> &str {
        self.alias.as_ref().map_or(&self.data.user, |a| &a.user)
    }
    pub(super) fn id(&self) -> String {
        if let Some(alias) = &self.alias {
            return alias.id.clone();
        }
        if !self.data.id.is_empty() {
            return self.data.id.clone();
        }
        self.name_id()
    }
    pub(super) fn name_id(&self) -> String {
        let d = &self.data;
        let digest = Sha256::digest(format!(
            "magpie login\n{}\n{}",
            d.agent,
            normalized(&d.user)
        ));
        format!(
            "{:016x}",
            u64::from_be_bytes(digest[..8].try_into().unwrap())
        )
    }

    pub(super) fn saved(&self, provider: &str) -> Result<SavedLogin, Error> {
        let d = &self.data;
        let until =
            (!d.off_until.is_empty()).then(|| d.off_until.parse().unwrap_or(Timestamp::MIN));
        let login = Login {
            key: AccountKey {
                provider: provider.into(),
                id: self.id(),
            },
            agent: d.agent.clone(),
            user: self.user().to_owned(),
            plan: d.plan.clone(),
            seen: d.seen,
            active: false,
            first: false,
            own: false,
            switchable: false,
            returns: false,
            on: d.on,
            paused: d.paused,
            off_until: until,
            lapsed: if d.lapsed.is_empty() {
                None
            } else {
                Some(Lapse::new("Sign in again")?)
            },
            expires: None,
            listed: None,
        };
        Ok(SavedLogin {
            login,
            record: self.raw.clone(),
            hidden: !self.visible(),
            generation: None,
        })
    }

    pub(super) fn signed_in(&mut self) -> Result<(), Error> {
        self.patch(|fields| {
            for key in ["lapsed", "refused", "hidden"] {
                fields.remove(key);
            }
            Ok(())
        })
    }

    pub(super) fn renew(
        &mut self,
        (auth, plan): (&RawValue, Option<&str>),
        home: Option<&Path>,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.patch(|fields| {
            put(fields, "auth", auth)?;
            if let Some(plan) = plan.filter(|p| !p.is_empty()) {
                put(fields, "plan", plan)?;
            }
            if let Some(home) = home {
                put(fields, "home", home)?;
            }
            put(fields, "renewed", now.to_string())?;
            fields.remove("lapsed");
            Ok(())
        })
    }

    pub(super) fn renew_antigravity(
        &mut self,
        next: &antigravity::Renewed,
        now: Timestamp,
    ) -> Result<(), Error> {
        self.patch(|fields| {
            put(fields, "agyUnified", &next.sidecar)?;
            if let Some(auth) = &next.auth {
                put(fields, "auth", auth)?;
                if !next.plan.is_empty() {
                    put(fields, "plan", &next.plan)?;
                }
                fields.remove("lapsed");
            }
            put(fields, "renewed", now.to_string())
        })
    }

    pub(super) fn stored_on(&self) -> bool {
        self.data.on
    }

    pub(super) fn visible(&self) -> bool {
        self.data.hidden.is_empty()
    }

    pub(super) fn set_google_project(&mut self, project: &str) -> Result<(), Error> {
        self.patch(|fields| {
            if !project.is_empty() {
                return put(fields, "project", project);
            }
            fields.remove("project");
            if let Some(raw) = fields.get("auth").filter(|raw| raw.get() != "null") {
                let mut auth: Fields = decode(raw)?;
                if auth.remove("project").is_some() {
                    put(fields, "auth", &auth)?;
                }
            }
            Ok(())
        })
    }

    fn patch(&mut self, edit: impl FnOnce(&mut Fields) -> Result<(), Error>) -> Result<(), Error> {
        let mut fields = decode(&self.raw)?;
        edit(&mut fields)?;
        let mut next = Self::parse(to_raw_value(&fields).map_err(|_| Error::InvalidData)?)?;
        next.alias = self.alias.take();
        *self = next;
        Ok(())
    }

    pub(super) fn rank(&mut self, rank: usize) -> Result<(), Error> {
        self.patch(|fields| put(fields, "order", rank))
    }

    pub(super) fn state(&mut self, state: LoginState) -> Result<(), Error> {
        self.patch(|fields| set_state(fields, state))
    }

    fn prepare(&mut self, now: Timestamp) -> Result<(), Error> {
        let d = &self.data;
        let due =
            !d.off_until.is_empty() && !d.off_until.parse::<Timestamp>().is_ok_and(|at| at > now);
        if !due && (!d.id.is_empty() || self.alias.is_some()) {
            return Ok(());
        }
        let id = self.alias.is_none().then(|| self.id());
        let on = d.on || !d.paused;
        self.patch(|fields| {
            if let Some(id) = id {
                put(fields, "id", id)?;
            }
            if due {
                set_state(
                    fields,
                    LoginState {
                        on,
                        paused: false,
                        off_until: None,
                    },
                )?;
            }
            Ok(())
        })
    }
}

fn replace_raw(original: &[u8], old: &RawValue, new: &RawValue) -> Result<Vec<u8>, Error> {
    let data = original.strip_prefix(b"\xef\xbb\xbf").unwrap_or(original);
    let rows: Vec<&RawValue> = serde_json::from_slice(data).map_err(|_| Error::InvalidData)?;
    let raw = rows
        .into_iter()
        .find(|row| row.get() == old.get())
        .ok_or(Error::Conflict)?;
    // Borrowed RawValues locate the exact array element, even if the same
    // JSON also appears inside an unrelated opaque field.
    let start = raw.get().as_ptr() as usize - original.as_ptr() as usize;
    let mut bytes = original[..start].to_vec();
    bytes.extend_from_slice(new.get().as_bytes());
    bytes.extend_from_slice(&original[start + raw.get().len()..]);
    Ok(bytes)
}

fn append_raw(original: Option<&[u8]>, new: &RawValue, empty: bool) -> Result<Vec<u8>, Error> {
    if let Some(old) = original
        && let Some(end) = old.iter().rposition(|b| !b.is_ascii_whitespace())
        && old[end] == b']'
    {
        let mut bytes = old[..end].to_vec();
        if !empty {
            bytes.push(b',');
        }
        bytes.extend_from_slice(b"\n  ");
        bytes.extend_from_slice(new.get().as_bytes());
        bytes.push(b'\n');
        bytes.extend_from_slice(&old[end..]);
        return Ok(bytes);
    }
    let mut bytes = serde_json::to_vec_pretty(&[new]).map_err(|_| Error::InvalidData)?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn set_state(fields: &mut Fields, state: LoginState) -> Result<(), Error> {
    put(fields, "on", state.on)?;
    put(fields, "paused", state.paused)?;
    fields.remove("offUntil");
    if let Some(at) = state.off_until {
        put(fields, "offUntil", at.to_string())?;
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Records(pub Vec<Row>);

pub(super) fn source_rows(rows: &Records, source: &dyn Source) -> Result<Vec<SavedLogin>, Error> {
    rows.0
        .iter()
        .filter(|row| row.agent() == source.agent())
        .map(|row| row.saved(source.provider()))
        .collect()
}

pub(super) fn valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && !value.contains(['/', '@', '#'])
        && !value.contains(char::is_whitespace)
        && !value.contains(char::is_control)
}

pub(super) fn project(
    rows: &Records,
    source: &dyn Source,
    now: Timestamp,
) -> Result<Vec<Login>, Error> {
    if !valid_identifier(source.provider()) {
        return Err(Error::InvalidData);
    }
    let saved = source_rows(rows, source)?;
    let logins = source.logins(&saved, now)?;
    let mut ids = HashSet::new();
    for login in &logins {
        if login.key.provider != source.provider()
            || login.agent != source.agent()
            || !valid_identifier(&login.key.id)
            || login.user.trim().is_empty()
            || !ids.insert(login.key.id.to_lowercase())
        {
            return Err(Error::InvalidData);
        }
    }
    Ok(logins)
}

#[derive(Clone, Copy)]
pub(crate) struct PluginLapse<'a> {
    pub agent: &'a str,
    pub home: &'a str,
    pub id: &'a str,
    pub user: &'a str,
    pub nonce: bool,
    pub expired: bool,
}

impl PluginLapse<'_> {
    fn matches(&self, row: &Row) -> bool {
        row.data.agent == self.agent
            && row.data.home == self.home
            && (!self.nonce || row.data.id == self.id)
    }
}

impl Records {
    pub(super) fn plugin_lapse(
        &mut self,
        original: Option<&[u8]>,
        target: PluginLapse<'_>,
    ) -> Result<Option<Vec<u8>>, Error> {
        let mut matches = self
            .0
            .iter()
            .enumerate()
            .filter(|(_, row)| target.matches(row));
        if let Some((index, row)) = matches.next() {
            let id = row.id();
            if matches.next().is_some()
                || !valid_identifier(&id)
                || row.data.user.trim().is_empty()
                || self.index(target.agent, &id)? != index
            {
                return Err(Error::Conflict);
            }
            let row = &mut self.0[index];
            if target.expired != row.data.lapsed.is_empty() {
                return Ok(None);
            }
            let old = row.raw.clone();
            row.patch(|fields| {
                if target.expired {
                    put(fields, "lapsed", "Sign in again")?;
                } else {
                    fields.remove("lapsed");
                }
                Ok(())
            })?;
            return replace_raw(original.ok_or(Error::Conflict)?, &old, &row.raw).map(Some);
        }
        if !target.expired {
            return Ok(None);
        }
        // A conflicting ID in a different home cannot become a second pin.
        if !valid_identifier(target.id)
            || target.user.trim().is_empty()
            || self
                .0
                .iter()
                .any(|r| r.agent() == target.agent && r.id().eq_ignore_ascii_case(target.id))
        {
            return Err(Error::Conflict);
        }
        let row = to_raw_value(&serde_json::json!({
            "agent": target.agent, "home": target.home, "id": target.id,
            "user": target.user, "on": true, "lapsed": "Sign in again",
        }))
        .map_err(|_| Error::InvalidData)?;
        append_raw(original, &row, self.0.is_empty()).map(Some)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let raw: Option<Vec<Box<RawValue>>> =
            serde_json::from_slice(bytes).map_err(|_| Error::InvalidData)?;
        let mut rows = raw
            .unwrap_or_default()
            .into_iter()
            .map(Row::parse)
            .collect::<Result<Vec<_>, _>>()?;
        codex::legacy::distinguish(&mut rows);
        sort(&mut rows);
        Ok(Self(rows))
    }

    pub(super) fn remove(&mut self, index: usize) -> Result<(), Error> {
        let Some(old) = self.0.remove(index).alias else {
            return Ok(());
        };
        let mut group = self
            .0
            .iter_mut()
            .filter(|row| row.alias.as_ref().is_some_and(|a| a.group == old.group));
        if let Some(last) = group.next()
            && group.next().is_none()
        {
            let alias = last.alias.take().ok_or(Error::Conflict)?;
            last.patch(|fields| {
                put(fields, "id", alias.id)?;
                put(fields, "user", alias.user)
            })?;
        }
        Ok(())
    }

    pub(super) fn encode_targeted(&mut self, original: Option<&[u8]>) -> Result<Vec<u8>, Error> {
        // Raw values are opaque even for registered agents. A targeted sign-in
        // may assign an ID to its new row, never wake or migrate a sibling.
        let original = original.unwrap_or(b"[]");
        let data = original.strip_prefix(b"\xef\xbb\xbf").unwrap_or(original);
        let before: Option<Vec<&RawValue>> =
            serde_json::from_slice(data).map_err(|_| Error::InvalidData)?;
        let unchanged: HashSet<_> = before.into_iter().flatten().map(RawValue::get).collect();
        for row in &mut self.0 {
            if row.alias.is_none() && row.data.id.is_empty() && !unchanged.contains(row.raw.get()) {
                let id = row.id();
                row.patch(|fields| put(fields, "id", id))?;
            }
        }
        self.render()
    }

    pub fn encode(
        &mut self,
        sources: &[Arc<dyn Source>],
        now: Timestamp,
    ) -> Result<Vec<u8>, Error> {
        for row in &mut self.0 {
            if sources.iter().any(|s| s.agent() == row.agent()) {
                row.prepare(now)?;
            }
        }
        self.render()
    }

    fn render(&mut self) -> Result<Vec<u8>, Error> {
        sort(&mut self.0);
        let mut bytes =
            serde_json::to_vec_pretty(&self.0.iter().map(|r| &r.raw).collect::<Vec<_>>())
                .map_err(|_| Error::InvalidData)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    /// The in-memory rows are sorted. Locate the original top-level value in
    /// the locked bytes instead, preserving even the order of duplicate IDs.
    /// `checked` already established that the original record is unique.
    pub fn encode_rotation(
        &self,
        original: &[u8],
        agent: &str,
        old: &SavedLogin,
    ) -> Result<Vec<u8>, Error> {
        let i = self.index(agent, &old.login.key.id)?;
        replace_raw(original, &old.record, &self.0[i].raw)
    }

    pub fn index(&self, agent: &str, id: &str) -> Result<usize, Error> {
        let mut matches = self
            .0
            .iter()
            .enumerate()
            .filter(|(_, r)| r.agent() == agent && r.id() == id);
        let (i, _) = matches.next().ok_or(Error::NotFound)?;
        if matches.next().is_some() {
            return Err(Error::Conflict);
        }
        Ok(i)
    }

    pub fn checked(&self, source: &dyn Source, old: &SavedLogin) -> Result<usize, Error> {
        let key = &old.login.key;
        let i = self
            .index(source.agent(), &key.id)
            .map_err(|_| Error::Conflict)?;
        if source.provider() != key.provider || self.0[i].raw.get() != old.record.get() {
            return Err(Error::Conflict);
        }
        Ok(i)
    }

    pub fn replace(
        &mut self,
        source: &dyn Source,
        batch: &[Replacement<'_>],
    ) -> Result<Vec<AccountKey>, Error> {
        if batch.is_empty() {
            return Err(Error::InvalidSetting);
        }
        let mut changes = Vec::new();
        let mut ids = HashSet::new();
        let mut inserted = HashSet::new();
        for item in batch {
            let index = item
                .previous
                .map(|old| self.checked(source, old))
                .transpose()?;
            let alias = index.and_then(|i| self.0[i].alias.clone());
            let row = replacement(source, item, alias)?;
            let id = row.id().to_lowercase();
            if index.is_none() && !inserted.insert(normalized(&row.data.user)) {
                return Err(Error::Conflict);
            }
            if !ids.insert(id.clone())
                || index.is_none()
                    && self.0.iter().any(|r| {
                        r.agent() == source.agent()
                            && (r.id().to_lowercase() == id
                                || normalized(r.user()) == normalized(&row.data.user))
                    })
            {
                return Err(Error::Conflict);
            }
            changes.push((index, row));
        }
        let mut keys = Vec::new();
        for (index, row) in changes {
            keys.push(AccountKey {
                provider: source.provider().into(),
                id: row.id(),
            });
            match index {
                Some(i) => self.0[i] = row,
                None => self.0.push(row),
            }
        }
        Ok(keys)
    }
}

fn replacement(
    source: &dyn Source,
    item: &Replacement<'_>,
    alias: Option<codex::legacy::Alias>,
) -> Result<Row, Error> {
    let mut fields: Fields = match item.previous {
        Some(old) => decode(&old.record)?,
        None => BTreeMap::new(),
    };
    for (key, value) in decode::<Fields>(item.record)? {
        if item.previous.is_some() && matches!(key.as_str(), "on" | "paused" | "offUntil" | "order")
        {
            continue;
        }
        if let Some(a) = &alias
            && matches!(key.as_str(), "id" | "user")
        {
            let expected = if key == "id" { &a.id } else { &a.user };
            if decode::<String>(&value)? != *expected {
                return Err(Error::Conflict);
            }
            continue;
        }
        fields.insert(key, value);
    }
    if let Some(old) = item.previous.filter(|_| alias.is_none()) {
        let id = &old.login.key.id;
        if let Some(value) = fields.get("id") {
            let supplied = decode::<Option<String>>(value)?.unwrap_or_default();
            if !supplied.is_empty() && supplied != *id {
                return Err(Error::Conflict);
            }
        }
        put(&mut fields, "id", id)?;
    }
    if let Some(state) = item.state {
        set_state(&mut fields, state)?;
    }
    let mut row = Row::parse(to_raw_value(&fields).map_err(|_| Error::InvalidData)?)?;
    row.alias = alias;
    if row.agent() != source.agent() || row.data.user.trim().is_empty() {
        return Err(Error::Conflict);
    }
    Ok(row)
}

fn sort(rows: &mut [Row]) {
    rows.sort_by_cached_key(|r| {
        let d = &r.data;
        (
            d.agent.clone(),
            d.order == 0,
            d.order,
            d.user.to_lowercase(),
        )
    });
}
